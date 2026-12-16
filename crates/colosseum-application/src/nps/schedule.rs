//! The order of a read's searches: each build searches each position once
//! a pass, in pairs of one build of each arm that alternate strictly, the
//! pairing rotating with the pass and the position.

use std::collections::BTreeMap;

use colosseum_core::NamedRng;

use super::{
    NpsError, NpsExperimentDesign, NpsExperimentParticipant, NpsScheduleEntry, NpsStatePolicy,
};

/// The schedule's algorithm; a read records it, and a resume under another
/// is refused, so a run's cycles never come from two algorithms.
pub const NPS_SCHEDULE_VERSION: &str = "nps-rotation-v1";

pub(super) fn default_version() -> String {
    NPS_SCHEDULE_VERSION.to_owned()
}

/// The arms in name order and each arm's participant indices.
pub(super) fn arms(
    participants: &[NpsExperimentParticipant],
) -> Result<Vec<(String, Vec<usize>)>, NpsError> {
    let mut arms = BTreeMap::<String, Vec<usize>>::new();
    for (index, participant) in participants.iter().enumerate() {
        arms.entry(participant.arm.clone()).or_default().push(index);
    }
    if arms.len() != 2 {
        return Err(NpsError::InvalidArms);
    }
    Ok(arms.into_iter().collect())
}

pub(super) fn validate(
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
) -> Result<(), NpsError> {
    arms(participants)?;
    if design.positions.is_empty() {
        return Err(NpsError::EmptyExperiment);
    }
    if design.nodes == 0 {
        return Err(NpsError::ZeroNodes);
    }
    if design.deadline_ms == 0 {
        return Err(NpsError::ZeroDeadline);
    }
    if design.cold_init_depth.is_some() && design.state_policy != NpsStatePolicy::Cold {
        return Err(NpsError::ColdInitOutsideCold);
    }
    if design.schedule != NPS_SCHEDULE_VERSION {
        return Err(NpsError::ScheduleVersion {
            found: design.schedule.clone(),
            expected: NPS_SCHEDULE_VERSION.to_owned(),
        });
    }
    Ok(())
}

/// One pass of the read: a warm-up pass or measured cycle `cycle`, from its
/// own stream of the master seed, so any cycle is the same in every run of
/// the same read, however many cycles came before it.
///
/// Positions come in a shuffled order, or in the file's under `session`,
/// where each process carries its table from one position to the next. At
/// position `p` of cycle `c`, build `i` of the smaller arm (arm A when they
/// are equal) pairs with build `(i + c + p) mod n` of the larger, whose `n`
/// builds each search once; the larger arm's surplus builds search
/// unpaired. The pairs and the unpaired searches come in a shuffled order,
/// every pair in the same arm order, which alternates from position to
/// position by the stream.
pub fn nps_pass_schedule(
    participants: &[NpsExperimentParticipant],
    design: &NpsExperimentDesign,
    warmup: bool,
    cycle: u32,
) -> Result<Vec<NpsScheduleEntry>, NpsError> {
    validate(participants, design)?;
    let arms = arms(participants)?;
    let stream = format!(
        "{NPS_SCHEDULE_VERSION}/{}-{cycle}",
        if warmup { "warmup" } else { "cycle" }
    );
    let mut rng = NamedRng::new(design.seed, &stream).expect("an ASCII stream name");
    let mut positions = (0..design.positions.len()).collect::<Vec<_>>();
    if design.state_policy != NpsStatePolicy::Session {
        rng.shuffle(&mut positions);
    }
    let (small, large) = if arms[0].1.len() <= arms[1].1.len() {
        (&arms[0].1, &arms[1].1)
    } else {
        (&arms[1].1, &arms[0].1)
    };
    let first_arm = &arms[0].0;
    let mut output = Vec::new();
    for position_index in positions {
        let rotation = cycle as usize + position_index;
        // A unit is a pair (two participants) or one unpaired search.
        let mut units = (0..large.len())
            .map(|i| {
                let larger = large[(i + rotation) % large.len()];
                small
                    .get(i)
                    .map_or(vec![larger], |&smaller| vec![smaller, larger])
            })
            .collect::<Vec<_>>();
        rng.shuffle(&mut units);
        let first_arm_first = rng.rademacher() > 0;
        let mut pair = 0_u32;
        for mut unit in units {
            let paired = unit.len() == 2;
            if paired {
                // Every pair of the position in one arm order.
                let leads = participants[unit[0]].arm == *first_arm;
                if leads != first_arm_first {
                    unit.swap(0, 1);
                }
            }
            for participant_index in unit {
                let participant = &participants[participant_index];
                output.push(NpsScheduleEntry {
                    warmup,
                    cycle,
                    order: u32::try_from(output.len()).unwrap_or(u32::MAX),
                    position_index,
                    participant_index,
                    arm: participant.arm.clone(),
                    build: participant.build.clone(),
                    pair: paired.then_some(pair),
                });
            }
            if paired {
                pair += 1;
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::super::summary::tests::{design, participants};
    use super::*;

    fn searches_per_build_position(schedule: &[NpsScheduleEntry]) -> BTreeMap<(usize, usize), u32> {
        let mut counts = BTreeMap::new();
        for entry in schedule {
            *counts
                .entry((entry.participant_index, entry.position_index))
                .or_default() += 1;
        }
        counts
    }

    /// Each build searches each position once a cycle, the pairs of a
    /// position alternate strictly, and the same cycle is the same schedule
    /// whatever came before it.
    #[test]
    fn each_build_searches_each_position_once_a_cycle_in_alternating_pairs() {
        let participants = participants(&[("A", 4), ("B", 4)]);
        let design = design(3);
        for cycle in 0..4 {
            let schedule = nps_pass_schedule(&participants, &design, false, cycle).unwrap();
            assert_eq!(schedule.len(), 8 * 3);
            let counts = searches_per_build_position(&schedule);
            assert_eq!(counts.len(), 8 * 3);
            assert!(counts.values().all(|&count| count == 1));
            for position in 0..3 {
                let arms = schedule
                    .iter()
                    .filter(|entry| entry.position_index == position)
                    .map(|entry| entry.arm.as_str())
                    .collect::<Vec<_>>();
                assert!(arms.windows(2).all(|pair| pair[0] != pair[1]), "{arms:?}");
            }
            assert!(schedule.iter().all(|entry| entry.pair.is_some()));
            assert_eq!(
                schedule,
                nps_pass_schedule(&participants, &design, false, cycle).unwrap()
            );
        }
        // Warm-up passes have their own streams: a warm-up count changes no
        // measured cycle.
        assert_ne!(
            nps_pass_schedule(&participants, &design, true, 0).unwrap(),
            nps_pass_schedule(&participants, &design, false, 0).unwrap()
        );
    }

    /// The rotation pairs every A build with every B build across cycles.
    #[test]
    fn the_pairing_rotates_with_the_cycle_and_the_position() {
        let participants = participants(&[("A", 3), ("B", 3)]);
        let design = design(1);
        let mut partners = std::collections::BTreeSet::new();
        for cycle in 0..3 {
            let schedule = nps_pass_schedule(&participants, &design, false, cycle).unwrap();
            for pair in 0..3 {
                let members = schedule
                    .iter()
                    .filter(|entry| entry.pair == Some(pair))
                    .map(|entry| entry.participant_index)
                    .collect::<Vec<_>>();
                let (a, b) = (members.iter().min().unwrap(), members.iter().max().unwrap());
                partners.insert((*a, *b));
            }
        }
        assert_eq!(partners.len(), 9);
    }

    /// With unequal pools every build still searches every position once;
    /// the larger arm's surplus search is unpaired, and which build that is
    /// rotates.
    #[test]
    fn an_unequal_pool_leaves_a_rotating_build_unpaired() {
        let participants = participants(&[("A", 3), ("B", 4)]);
        let design = design(4);
        let mut unpaired = std::collections::BTreeSet::new();
        for cycle in 0..4 {
            let schedule = nps_pass_schedule(&participants, &design, false, cycle).unwrap();
            assert_eq!(schedule.len(), 7 * 4);
            assert!(
                searches_per_build_position(&schedule)
                    .values()
                    .all(|&count| count == 1)
            );
            for position in 0..4 {
                let singles = schedule
                    .iter()
                    .filter(|entry| entry.position_index == position && entry.pair.is_none())
                    .collect::<Vec<_>>();
                assert_eq!(singles.len(), 1);
                assert_eq!(singles[0].arm, "B");
                unpaired.insert(singles[0].participant_index);
            }
        }
        assert_eq!(
            unpaired.len(),
            4,
            "every B build is the unpaired one in turn"
        );
    }

    #[test]
    fn a_session_read_keeps_the_files_order() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let mut design = design(5);
        design.state_policy = NpsStatePolicy::Session;
        let schedule = nps_pass_schedule(&participants, &design, false, 2).unwrap();
        let positions = schedule
            .iter()
            .map(|entry| entry.position_index)
            .collect::<Vec<_>>();
        assert_eq!(positions, vec![0, 0, 1, 1, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn a_cold_init_outside_cold_and_another_schedule_are_refused() {
        let participants = participants(&[("A", 1), ("B", 1)]);
        let mut warm = design(1);
        warm.cold_init_depth = Some(1);
        assert_eq!(
            nps_pass_schedule(&participants, &warm, false, 0),
            Err(NpsError::ColdInitOutsideCold)
        );
        let mut later = design(1);
        later.schedule = "nps-rotation-v2".into();
        assert!(matches!(
            nps_pass_schedule(&participants, &later, false, 0),
            Err(NpsError::ScheduleVersion { .. })
        ));
    }
}
