//! A tune's run directory read back: its workflow, schedule and journal replayed.

use std::path::Path;
use std::process::ExitCode;

use colosseum_application::{SpsaBoundTune, SpsaRunSettings};
use colosseum_core::SpsaScheduleArtifact;
use serde::Deserialize;
use serde_json::Value;

use crate::composition::durable::{iterations_from_journal, read_anchor};
use crate::stats_replay::INVALID_SAMPLE;
use crate::{RunRecord, read_and_verify_spsa_schedule, spsa_driver};

#[derive(Debug, Deserialize)]
pub(crate) struct StoredSpsaWorkflow {
    pub(crate) settings: SpsaRunSettings,
    /// Absent means the default final-centre estimator.
    #[serde(default)]
    pub(crate) final_window_percent: Option<u32>,
    pub(crate) bound_tune: SpsaBoundTune,
    pub(crate) engine_sha256: String,
    pub(crate) schedule: SpsaScheduleArtifact,
    /// The stop the latest invocation asked for, in committed iterations.
    #[serde(default)]
    pub(crate) stop_after_iteration: Option<u32>,
}

/// A tune read back from its run directory for inspection.
pub(crate) struct InspectedSpsaRun {
    pub(crate) record: RunRecord,
    pub(crate) workflow: StoredSpsaWorkflow,
    pub(crate) replay: spsa_driver::SpsaReplay,
    pub(crate) has_invalid: bool,
}

/// Read a tune's record, workflow and verified schedule, and rebuild its
/// iterations from the journal as a resume would, without changing a byte of
/// a run that may still be going. `label` names the command in each message.
pub(crate) fn inspect_spsa_run(
    run_directory: &Path,
    label: &str,
) -> Result<InspectedSpsaRun, ExitCode> {
    let record = RunRecord::read(run_directory).map_err(|error| {
        eprintln!("{label} failed: {error}");
        ExitCode::FAILURE
    })?;
    if record.command != "spsa"
        || record.workflow.get("kind").and_then(Value::as_str) != Some("spsa")
    {
        eprintln!(
            "{label} failed: {} is a {:?} run, not an SPSA tune",
            run_directory.display(),
            record.command
        );
        return Err(ExitCode::from(2));
    }
    let workflow =
        serde_json::from_value::<StoredSpsaWorkflow>(record.workflow.clone()).map_err(|error| {
            eprintln!("{label} failed: invalid stored workflow: {error}");
            ExitCode::FAILURE
        })?;
    let verified_schedule = read_and_verify_spsa_schedule(run_directory, &workflow.schedule)
        .map_err(|error| {
            eprintln!("{label} failed: {error}");
            ExitCode::FAILURE
        })?;
    let records = read_anchor(run_directory)
        .and_then(|anchor| {
            crate::journal::load_journal(
                run_directory,
                anchor.as_ref(),
                crate::journal::LoadMode::ReadOnly,
            )
            .map_err(|error| error.to_string())
        })
        .map_err(|error| {
            eprintln!("{label} failed: {error}");
            ExitCode::FAILURE
        })?
        .records;
    let has_invalid = records.iter().any(|record| record.sample == INVALID_SAMPLE);
    let replay = replay_journal(
        verified_schedule,
        workflow.settings,
        workflow.bound_tune.initial_centers(),
        records,
    )
    .map_err(|error| {
        eprintln!("{label} failed: the journal does not replay: {error}");
        ExitCode::FAILURE
    })?;
    Ok(InspectedSpsaRun {
        record,
        workflow,
        replay,
        has_invalid,
    })
}

/// Rebuild a tune's committed iterations from its journal records.
///
/// The records are taken by value and nothing of them is returned but the
/// summaries: a resumed tune cannot keep the games it replayed. Every game's
/// `center_updates` must be what the run's overlap gives its iteration, and
/// none at all in a synchronous tune; a journal that says otherwise was not
/// written by this configuration and is refused.
pub(super) fn replay_journal(
    schedule: colosseum_application::VerifiedSpsaSchedule,
    settings: SpsaRunSettings,
    initial_centers: Vec<f64>,
    records: Vec<crate::journal::GameRecord>,
) -> Result<spsa_driver::SpsaReplay, spsa_driver::SpsaDriverError> {
    for record in &records {
        let Some(iteration) = record.iteration else {
            continue;
        };
        let expected = (settings.overlap > 0).then(|| settings.center_updates(iteration));
        if record.center_updates != expected {
            return Err(spsa_driver::SpsaDriverError::CenterUpdatesMismatch {
                game: record.number,
                iteration,
                overlap: settings.overlap,
                recorded: record.center_updates,
                expected,
            });
        }
    }
    let iterations = iterations_from_journal(&records);
    drop(records);
    spsa_driver::replay_iterations(schedule, settings, initial_centers, iterations)
}

#[cfg(test)]
mod tests {
    use super::*;

    use colosseum_application::VerifiedSpsaSchedule;
    use colosseum_core::SpsaEndSpec;

    use crate::spsa_driver::SpsaDriverError;

    fn schedule() -> VerifiedSpsaSchedule {
        let artifact = SpsaScheduleArtifact::derive(
            6,
            0.01,
            7,
            &[SpsaEndSpec {
                name: "Hash".into(),
                min: 1,
                max: 1024,
                c_end: 1.0,
            }],
        )
        .unwrap();
        VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap()
    }

    /// Four iterations of two games, each game naming `center_updates(k)`.
    fn journal(center_updates: impl Fn(u32) -> Option<u32>) -> Vec<crate::journal::GameRecord> {
        (1..=8)
            .map(|number| {
                let iteration = (number - 1) / 2;
                crate::journal::GameRecord {
                    iteration: Some(iteration),
                    center_updates: center_updates(iteration),
                    ..crate::run_writer::tests::record(number)
                }
            })
            .collect()
    }

    /// Each game's `center_updates` must be the rule's `max(0, k − L)` in an
    /// overlapped tune and absent in a synchronous one; anything else is a
    /// journal some other configuration wrote, and is refused.
    #[test]
    fn a_journal_whose_center_updates_disagree_with_the_overlap_is_refused() {
        let overlapped = SpsaRunSettings::new(6, 2).unwrap().with_overlap(2);
        let replay = replay_journal(
            schedule(),
            overlapped,
            vec![16.0],
            journal(|k| Some(k.saturating_sub(2))),
        )
        .unwrap();
        assert_eq!(replay.completed_iterations.len(), 4);

        // One game claims the newest centre instead of the rule's.
        let mut wrong = journal(|k| Some(k.saturating_sub(2)));
        wrong[6].center_updates = Some(3);
        let error = replay_journal(schedule(), overlapped, vec![16.0], wrong).unwrap_err();
        assert!(
            matches!(
                error,
                SpsaDriverError::CenterUpdatesMismatch {
                    game: 7,
                    iteration: 3,
                    overlap: 2,
                    recorded: Some(3),
                    expected: Some(1),
                }
            ),
            "{error}"
        );
        assert!(error.to_string().contains("game 7"), "{error}");

        // An overlapped tune's games without the field, and a synchronous
        // tune's games with it, are refused alike.
        assert!(matches!(
            replay_journal(schedule(), overlapped, vec![16.0], journal(|_| None)),
            Err(SpsaDriverError::CenterUpdatesMismatch { game: 1, .. })
        ));
        let synchronous = SpsaRunSettings::new(6, 2).unwrap();
        assert!(matches!(
            replay_journal(
                schedule(),
                synchronous,
                vec![16.0],
                journal(|k| Some(k.saturating_sub(2)))
            ),
            Err(SpsaDriverError::CenterUpdatesMismatch {
                game: 1,
                overlap: 0,
                ..
            })
        ));
        assert_eq!(
            replay_journal(schedule(), synchronous, vec![16.0], journal(|_| None))
                .unwrap()
                .completed_iterations
                .len(),
            4
        );
    }
}
