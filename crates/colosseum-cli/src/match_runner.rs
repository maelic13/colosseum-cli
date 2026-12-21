//! Fixed-length matches, and what every driver shares: the slot pool, kept
//! engines, one game or colour-reversed pair on a slot, the execution plan,
//! openings and the fault policy.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use colosseum_application::{CompletePair, CpuAllocation, EngineLaunchSpec};
use colosseum_core::{
    AdjudicationConfig, EngineId, GameId, GameResult, OpeningBook, OpeningFormat, OpeningOrder,
    Termination, TimeControl, is_hash_option, is_thread_option,
};
use colosseum_engine::{
    AffinityCapability, AffinitySupportLevel, AllowedCpuSet, ClockAccountingReport, CoreClass,
    CoreTypes, CpuCharacteristics, CpuPlacementPolicy, CpuTopology, EngineCpuPlacement,
    EngineFaultKind, EngineGameSpec, GameFault, GamePairIdentity, GameSide, GameSlotCpuAllocation,
    GameSpec, KeptEngine, LiveGameState, MoveCounterSources, OpeningList, ResolvedOpening,
    SlotAllocation, UnknownCoreTypes, affinity_capability, allocate_game_slots,
    detect_allowed_cpu_set, detect_core_types, detect_cpu_characteristics, detect_cpu_topology,
    load_openings_named, plan_cpu_placement, run_game, run_game_keeping,
};
use colosseum_uci::SpawnOptions;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cancellation::Cancellation;
use crate::host_load::HostLoadRun;
use crate::journal::GameRecord;
use crate::run_analysis::EnginePondering;
use colosseum_engine::host_load::LoadShare;

mod execution;
mod faults;
mod fixed;
mod game;
mod openings;
mod slots;
mod time_control;

pub(crate) use execution::*;
pub(crate) use faults::*;
pub(crate) use fixed::*;
pub(crate) use game::*;
pub(crate) use openings::*;
pub(crate) use slots::*;
pub(crate) use time_control::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// Units finish in arbitrary order here, as games of different lengths do.
    #[test]
    fn a_slot_is_held_by_one_unit_at_a_time_and_none_waits_while_one_is_free() {
        let mut pool = SlotPool::new(4);
        let mut live: Vec<(u32, usize)> = Vec::new();
        let finishing_order = [2, 0, 3, 1, 1, 0, 2, 0, 1, 0];
        let mut next_unit = 1;
        for finishing in finishing_order {
            while let Some(slot) = pool.take() {
                assert!(
                    live.iter().all(|(_, held)| *held != slot),
                    "slot {slot} handed to unit {next_unit} while held: {live:?}"
                );
                live.push((next_unit, slot));
                next_unit += 1;
            }
            // The pool is empty exactly when every slot is held.
            assert_eq!(live.len(), 4);
            assert_eq!(pool.held(), 4);
            let (_, slot) = live.remove(finishing % live.len());
            pool.give_back(slot);
            assert_eq!(pool.held(), 3);
        }
        // The freed slot is the next one handed out; choosing by unit number
        // would pick another.
        let (_, slot) = live.remove(0);
        pool.give_back(slot);
        assert_eq!(pool.take(), Some(slot));
    }

    #[test]
    fn a_sequential_allowance_is_the_larger_of_three_and_half_a_percent_of_games_played() {
        let faults = |engine: u32, time: u32| MatchFaultCounts {
            engine_a: engine,
            time_losses_a: time,
            ..MatchFaultCounts::default()
        };
        let policy = FaultPolicy::sequential(None, None);
        assert_eq!(policy.engine_limit(0), 3);
        assert_eq!(policy.engine_limit(799), 3);
        assert_eq!(policy.engine_limit(1_000), 5);
        assert_eq!(policy.engine_limit(20_000), 100);
        assert_eq!(policy.time_limit(20_000), 100);
        assert!(!policy.exceeded(faults(3, 3), 4));
        assert!(policy.exceeded(faults(4, 4), 4));
        assert!(!policy.exceeded(faults(5, 5), 1_000));
        assert!(policy.exceeded(faults(6, 0), 1_100));

        let strict = FaultPolicy::sequential(Some(0), None);
        assert!(strict.rate.is_none());
        assert!(strict.exceeded(faults(1, 1), 20_000));
        let time_strict = FaultPolicy::sequential(None, Some(0));
        assert_eq!(time_strict.engine_limit(20_000), 100);
        assert_eq!(time_strict.time_limit(20_000), 0);
        assert!(time_strict.exceeded(faults(1, 1), 20_000));
        assert!(!time_strict.exceeded(faults(1, 0), 20_000));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "given back while free")]
    fn giving_back_a_free_slot_is_a_bug_caught_in_debug_builds() {
        let mut pool = SlotPool::new(2);
        pool.give_back(1);
    }

    #[test]
    fn a_plan_whose_slots_differ_from_its_concurrency_is_refused() {
        let mut plan = plan_execution(
            &EngineLaunchSpec::path_only("a".into()),
            &EngineLaunchSpec::path_only("b".into()),
            3,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::Off,
            None,
        )
        .unwrap();
        assert_eq!(plan.slots.len(), 3);
        assert!(plan.slot_pool().is_ok());
        plan.slots.pop();
        let error = plan.slot_pool().unwrap_err();
        assert!(
            matches!(
                error,
                MatchError::SlotCountMismatch {
                    slots: 2,
                    concurrency: 3
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn scores_are_from_the_named_side_not_the_current_colour() {
        let mut report = FixedMatchReport {
            status: MatchStatus::Completed,
            games_requested: 2,
            games_attempted: 0,
            games_completed: 0,
            engine_a: MatchScore {
                name: "A".into(),
                wins: 0,
                losses: 0,
                draws: 0,
            },
            engine_b: MatchScore {
                name: "B".into(),
                wins: 0,
                losses: 0,
                draws: 0,
            },
            engine_a_time_control: ConfiguredTimeControl::default(),
            engine_b_time_control: ConfiguredTimeControl::default(),
            adjudication: AdjudicationConfig::default(),
            ponder: false,
            pondering: None,
            fault_policy: FaultPolicy::default(),
            faults: MatchFaultCounts::default(),
            execution: off_execution_plan(),
            master_seed: 1,
            master_seed_generated: false,
            openings: OpeningPolicyReport::Startpos {
                warning: "test".into(),
            },
            games: Vec::new(),
        };
        record_score(&mut report, MatchSide::A, GameResult::WhiteWin);
        record_score(&mut report, MatchSide::B, GameResult::WhiteWin);
        record_score(&mut report, MatchSide::A, GameResult::Draw);
        assert_eq!((report.engine_a.wins, report.engine_a.losses), (1, 1));
        assert_eq!((report.engine_b.wins, report.engine_b.losses), (1, 1));
        assert_eq!((report.engine_a.draws, report.engine_b.draws), (1, 1));
    }

    #[test]
    fn direct_cpu_requests_are_retained_for_one_game_slot() {
        let engine_a = EngineLaunchSpec {
            allocated_cpus: CpuAllocation::Enforced(vec![0.into()]),
            ..EngineLaunchSpec::path_only("engine".into())
        };
        let engine_b = EngineLaunchSpec {
            allocated_cpus: CpuAllocation::Enforced(vec![1.into()]),
            ..EngineLaunchSpec::path_only("engine".into())
        };
        let plan = plan_execution_on(
            || panic!("CPUs given by hand need no reading of the host"),
            &engine_a,
            &engine_b,
            1,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::Off,
            None,
        )
        .unwrap();
        assert_eq!(plan.slots[0].engine_a.allocation, engine_a.allocated_cpus);
        assert_eq!(plan.slots[0].engine_b.allocation, engine_b.allocated_cpus);
    }

    #[test]
    fn fault_counts_follow_named_engines_across_colour_reversal() {
        let fault = GameFault::Engine {
            side: GameSide::White,
            kind: EngineFaultKind::Timeout,
            message: "late".into(),
        };
        let mut counts = MatchFaultCounts::default();
        record_fault(&mut counts, MatchSide::B, Some(&fault));
        assert_eq!(counts.engine_b, 1);
        assert_eq!(counts.time_losses_b, 1);
        record_fault(
            &mut counts,
            MatchSide::A,
            Some(&GameFault::Infrastructure {
                operation: "artifact".into(),
                message: "disk full".into(),
            }),
        );
        assert_eq!(counts.infrastructure, 1);
        assert_eq!(counts.engine_a, 0);
    }

    fn off_execution_plan() -> MatchExecutionPlan {
        plan_execution(
            &EngineLaunchSpec::path_only("a".into()),
            &EngineLaunchSpec::path_only("b".into()),
            1,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::Off,
            None,
        )
        .unwrap()
    }

    /// `cores` physical cores without SMT, all allowed, with unknown class,
    /// node and cache.
    fn host(cores: u32) -> HostCpus {
        let topology = CpuTopology {
            source: colosseum_engine::TopologySource::LinuxThreadSiblingsList,
            physical_core_count: cores as usize,
            logical_cpu_count: cores as usize,
            sibling_mapping: colosseum_engine::SiblingMapping::Known {
                cores: (0..cores)
                    .map(|cpu| colosseum_engine::PhysicalCore {
                        logical_cpus: vec![cpu.into()],
                    })
                    .collect(),
            },
        };
        HostCpus {
            allowed: AllowedCpuSet::Known {
                source: colosseum_engine::AllowedCpuSource::LinuxSchedulerAffinity,
                cpus: (0..cores).map(Into::into).collect(),
            },
            characteristics: CpuCharacteristics::unknown(&topology).unwrap(),
            core_types: Err(UnknownCoreTypes::unknown("not reported")),
            topology,
        }
    }

    fn plan_on(
        cores: u32,
        concurrency: usize,
        allocation: SlotAllocation,
    ) -> Result<MatchExecutionPlan, MatchError> {
        plan_execution_on(
            || Ok(host(cores)),
            &EngineLaunchSpec::path_only("a".into()),
            &EngineLaunchSpec::path_only("b".into()),
            concurrency,
            allocation,
            CpuPlacementPolicy::Explicit {
                cpus: (0..cores).map(Into::into).collect(),
            },
            None,
        )
    }

    /// `auto` does not choose between the types of a hybrid host, and a system
    /// that cannot pin refuses every placement that would.
    #[test]
    fn auto_on_a_hybrid_host_and_placement_without_pinning_are_refused() {
        let mut hybrid = host(4);
        for (index, core) in hybrid.characteristics.cores.iter_mut().enumerate() {
            core.core_class = CoreClass::WindowsEfficiencyClass(u8::from(index < 2));
        }
        hybrid.core_types = colosseum_engine::core_types_from_classes(
            &hybrid.characteristics,
            colosseum_engine::CoreTypeSource::WindowsEfficiencyClass,
        );
        let engine = EngineLaunchSpec::path_only("engine".into());
        let refused = plan_execution_on(
            || Ok(hybrid.clone()),
            &engine,
            &engine,
            1,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::auto(0),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("efficiency class 1 0-1; efficiency class 0 2-3")
                && refused.contains("(0-3)"),
            "{refused}"
        );

        let unpinnable = AffinityCapability {
            level: AffinitySupportLevel::Unavailable,
            mechanism: None,
            constraints: Vec::new(),
            reason: Some("no such call".into()),
        };
        let refused = pinning_available(&unpinnable).unwrap_err().to_string();
        assert!(
            refused.contains("cannot pin a process to a CPU (no such call); use --placement off"),
            "{refused}"
        );
        assert!(pinning_available(&affinity_capability()).is_ok() || cfg!(target_os = "macos"));
    }

    #[test]
    fn a_pool_too_small_refuses_and_names_the_arithmetic_it_applied() {
        let shared = plan_on(2, 3, SlotAllocation::Shared { cores_per_game: 1 })
            .unwrap_err()
            .to_string();
        assert!(
            shared.contains("3 game slots need 3 physical cores (game-slots x cores-per-game)")
                && shared.contains("provides 2"),
            "{shared}"
        );

        let disjoint = plan_on(
            2,
            2,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            disjoint
                .contains("2 game slots need 4 physical cores (game-slots x 2 x cores-per-engine)")
                && disjoint.contains("provides 2"),
            "{disjoint}"
        );
    }

    #[test]
    fn a_shared_slot_pins_both_engines_to_the_same_core_set() {
        let plan = plan_on(2, 2, SlotAllocation::Shared { cores_per_game: 1 }).unwrap();
        assert_eq!(plan.slots.len(), 2);
        for slot in &plan.slots {
            assert_eq!(slot.engine_a.allocation, slot.engine_b.allocation);
            assert_eq!(slot.engine_a.physical_core_count, 1);
            assert!(matches!(
                slot.engine_a.allocation,
                CpuAllocation::Enforced(_)
            ));
        }
        assert_ne!(
            plan.slots[0].engine_a.allocation,
            plan.slots[1].engine_a.allocation
        );

        let plan = plan_on(
            2,
            1,
            SlotAllocation::PerEngine {
                cores_per_engine: 1,
            },
        )
        .unwrap();
        assert_ne!(
            plan.slots[0].engine_a.allocation,
            plan.slots[0].engine_b.allocation
        );
    }

    /// `cores` SMT cores; core `i` owns CPUs `i` and `i + cores`.
    fn smt_host(cores: u32) -> HostCpus {
        let topology = CpuTopology {
            source: colosseum_engine::TopologySource::LinuxThreadSiblingsList,
            physical_core_count: cores as usize,
            logical_cpu_count: cores as usize * 2,
            sibling_mapping: colosseum_engine::SiblingMapping::Known {
                cores: (0..cores)
                    .map(|cpu| colosseum_engine::PhysicalCore {
                        logical_cpus: vec![cpu.into(), (cpu + cores).into()],
                    })
                    .collect(),
            },
        };
        HostCpus {
            allowed: AllowedCpuSet::Known {
                source: colosseum_engine::AllowedCpuSource::LinuxSchedulerAffinity,
                cpus: (0..cores * 2).map(Into::into).collect(),
            },
            characteristics: CpuCharacteristics::unknown(&topology).unwrap(),
            core_types: Err(UnknownCoreTypes::unknown("not reported")),
            topology,
        }
    }

    fn with_threads(threads: &str) -> EngineLaunchSpec {
        let mut engine = EngineLaunchSpec::path_only("engine".into());
        engine.options.insert(
            "Threads".into(),
            colosseum_application::UciOptionValue::String(threads.into()),
        );
        engine
    }

    #[test]
    fn auto_placement_drops_siblings_when_either_engine_runs_several_threads() {
        let plan_for = |a: &EngineLaunchSpec, b: &EngineLaunchSpec| {
            plan_execution_on(
                || Ok(smt_host(16)),
                a,
                b,
                3,
                SlotAllocation::Shared { cores_per_game: 4 },
                CpuPlacementPolicy::default(),
                None,
            )
            .unwrap()
        };
        let one = with_threads("1");
        let four = with_threads("4");

        let threaded = plan_for(&one, &four);
        assert_eq!(
            threaded.placement_policy,
            CpuPlacementPolicy::default().for_multi_threaded_engines()
        );
        for slot in &threaded.slots {
            let CpuAllocation::Enforced(cpus) = &slot.engine_a.allocation else {
                panic!("auto placement pins every slot: {slot:?}");
            };
            assert_eq!(cpus.len(), 4, "{slot:?}");
            assert!(
                cpus.iter().all(|cpu| cpu.number < 16),
                "a sibling: {slot:?}"
            );
            assert_eq!(slot.engine_a.physical_core_count, 4);
        }
        let serialized = serde_json::to_value(&threaded).unwrap();
        assert_eq!(
            serialized["placement_policy"]["siblings"],
            "one-logical-cpu-per-core"
        );

        // Engine A alone is enough, and so is a thread count in a string.
        let spaced = with_threads(" 2 ");
        assert_eq!(
            plan_for(&spaced, &one).placement_policy,
            threaded.placement_policy
        );

        // One-thread engines, and engines with the option unset, keep both
        // siblings and the default policy.
        for (a, b) in [
            (&one, &one),
            (
                &EngineLaunchSpec::path_only("a".into()),
                &EngineLaunchSpec::path_only("b".into()),
            ),
        ] {
            let whole = plan_for(a, b);
            assert_eq!(whole.placement_policy, CpuPlacementPolicy::default());
            for slot in &whole.slots {
                let CpuAllocation::Enforced(cpus) = &slot.engine_a.allocation else {
                    panic!("auto placement pins every slot: {slot:?}");
                };
                assert_eq!(cpus.len(), 8, "{slot:?}");
            }
            let serialized = serde_json::to_value(&whole).unwrap();
            assert!(serialized["placement_policy"].get("siblings").is_none());
        }
    }

    #[test]
    fn an_explicit_list_is_kept_for_multi_threaded_engines() {
        let plan = plan_execution_on(
            || Ok(smt_host(4)),
            &with_threads("4"),
            &with_threads("4"),
            1,
            SlotAllocation::Shared { cores_per_game: 2 },
            CpuPlacementPolicy::Explicit {
                cpus: vec![1.into(), 5.into(), 2.into(), 6.into()],
            },
            None,
        )
        .unwrap();
        assert_eq!(
            plan.slots[0].engine_a.allocation,
            CpuAllocation::Enforced(vec![1.into(), 5.into(), 2.into(), 6.into()])
        );
    }

    /// Slots on a 32-core SMT host, hosting `engines`.
    fn hosting(
        allocation: SlotAllocation,
        policy: CpuPlacementPolicy,
        engines: &[&EngineLaunchSpec],
    ) -> MatchExecutionPlan {
        plan_execution_on(
            || Ok(smt_host(32)),
            engines[0],
            engines[1],
            2,
            allocation,
            placement_for_engines(policy, engines.iter().copied()),
            None,
        )
        .unwrap()
        .hosting(engines)
    }

    #[test]
    fn auto_placement_names_every_engine_with_more_threads_than_its_slot_has_cpus() {
        let shared = |cores_per_game| SlotAllocation::Shared { cores_per_game };
        let auto = CpuPlacementPolicy::default;
        let named = |name: &str, threads: &str| EngineLaunchSpec {
            label: Some(name.into()),
            ..with_threads(threads)
        };
        let one = named("one", "1");
        let two = named("two", "2");
        let four = named("four", "4");

        let plan = hosting(shared(1), auto(), &[&one, &two]);
        assert_eq!(
            plan.threads_over_cpus,
            [ThreadsOverCpus {
                engine: "two".into(),
                threads: 2,
                logical_cpus: 1,
            }]
        );
        // The configuration hash covers the plan, so the plan must not hold the
        // warning.
        assert!(
            serde_json::to_value(&plan)
                .unwrap()
                .get("threads_over_cpus")
                .is_none()
        );

        // A tournament's slots host every participant.
        let plan = hosting(shared(2), auto(), &[&one, &two, &four]);
        assert_eq!(
            plan.threads_over_cpus,
            [ThreadsOverCpus {
                engine: "four".into(),
                threads: 4,
                logical_cpus: 2,
            }]
        );

        // Disjoint slots are judged by each engine's own cores. The one engine
        // of a tune is on both sides and named once.
        let own = |cores_per_engine| SlotAllocation::PerEngine { cores_per_engine };
        let plan = hosting(own(2), auto(), &[&four, &four]);
        assert_eq!(plan.threads_over_cpus.len(), 1);
        assert_eq!(plan.threads_over_cpus[0].logical_cpus, 2);
        let plan = hosting(own(4), auto(), &[&four, &four]);
        assert!(plan.threads_over_cpus.is_empty());
    }

    #[test]
    fn threads_within_the_slot_placement_off_and_an_explicit_list_warn_of_nothing() {
        let shared = |cores_per_game| SlotAllocation::Shared { cores_per_game };
        let one = with_threads("1");
        let four = with_threads("4");
        let unset = EngineLaunchSpec::path_only("engine".into());
        let explicit = CpuPlacementPolicy::Explicit {
            cpus: (0..4).map(Into::into).collect(),
        };
        for (cores, policy, engine) in [
            (4, CpuPlacementPolicy::default(), &four),
            (6, CpuPlacementPolicy::default(), &four),
            (1, CpuPlacementPolicy::default(), &one),
            (1, CpuPlacementPolicy::default(), &unset),
            (1, CpuPlacementPolicy::Off, &four),
            (1, explicit, &four),
        ] {
            let plan = hosting(shared(cores), policy.clone(), &[engine, engine]);
            assert!(
                plan.threads_over_cpus.is_empty(),
                "{policy:?}, {cores} cores: {:?}",
                plan.threads_over_cpus
            );
        }
    }

    #[test]
    fn a_tournament_follows_any_participant_that_runs_several_threads() {
        let one = with_threads("1");
        let four = with_threads("4");
        assert_eq!(
            placement_for_engines(CpuPlacementPolicy::default(), [&one, &one, &four]),
            CpuPlacementPolicy::default().for_multi_threaded_engines()
        );
        assert_eq!(
            placement_for_engines(CpuPlacementPolicy::default(), [&one, &one]),
            CpuPlacementPolicy::default()
        );
    }

    #[test]
    fn placement_off_never_reads_the_host() {
        let plan = plan_execution_on(
            || panic!("placement off read the host's CPUs"),
            &EngineLaunchSpec::path_only("a".into()),
            &EngineLaunchSpec::path_only("b".into()),
            2,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::Off,
            None,
        )
        .unwrap();
        assert!(plan.slots.iter().all(|slot| {
            slot.engine_a.allocation == CpuAllocation::Unrestricted
                && slot.engine_b.allocation == CpuAllocation::Unrestricted
        }));
    }

    #[test]
    fn a_host_that_cannot_be_read_refuses_placement() {
        let error = plan_execution_on(
            || {
                Err(MatchError::Placement(
                    "logical CPU identities are unavailable for this topology".into(),
                ))
            },
            &EngineLaunchSpec::path_only("a".into()),
            &EngineLaunchSpec::path_only("b".into()),
            1,
            SlotAllocation::Shared { cores_per_game: 1 },
            CpuPlacementPolicy::default(),
            None,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("CPU placement could not be resolved"),
            "{error}"
        );
    }

    /// The settings are cloned for every launch, so a copied book would make
    /// each launch as slow as the book is large.
    #[test]
    fn cloned_launch_settings_share_the_opening_book() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("book.epd");
        std::fs::write(
            &path,
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -\n".repeat(4),
        )
        .unwrap();
        let openings = resolve_openings(Some(OpeningBook::new(path)), 0, 2, false, 7).unwrap();
        assert_eq!(openings.entries.len(), 4);
        let settings = PairGameSettings {
            engine_a: EngineLaunchSpec::path_only("a".into()),
            engine_b: EngineLaunchSpec::path_only("b".into()),
            engine_a_time_control: ConfiguredTimeControl::default(),
            engine_b_time_control: ConfiguredTimeControl::default(),
            adjudication: AdjudicationConfig::default(),
            ponder: false,
            openings,
            synthetic_games: false,
            engines: None,
            host_load: None,
        };
        let launched = settings.clone();
        assert!(Arc::ptr_eq(
            &settings.openings.entries,
            &launched.openings.entries
        ));
    }

    fn played(number: u32, fault: Option<GameFault>) -> MatchGame {
        MatchGame {
            number,
            white: MatchSide::A,
            result: GameResult::Draw,
            scorable: true,
            termination: Termination::MaxMoves,
            clock_accounting: ClockAccountingReport {
                model: "test".into(),
                version: 1,
                white_margin_ms: 0,
                black_margin_ms: 0,
                monotonic_resolution_ns: 1,
                white_charged_elapsed: None,
                black_charged_elapsed: None,
                white_round_trip: None,
                black_round_trip: None,
                white_ponder: None,
                black_ponder: None,
                phases: None,
            },
            opening: OpeningAssignment {
                book_index: None,
                label: "startpos".into(),
            },
            fault,
            error: None,
            pgn: String::new(),
            slot: None,
        }
    }

    #[test]
    fn a_stop_that_left_no_game_undone_is_a_completed_match() {
        let policy = FaultPolicy::sequential(None, None);
        let none = MatchFaultCounts::default();
        let games = [played(1, None), played(2, None)];
        // The interrupt arrived while the last game was being joined.
        assert_eq!(
            match_status(&games, none, policy, true, 2),
            MatchStatus::Completed
        );
        assert_eq!(
            match_status(&games[..1], none, policy, true, 2),
            MatchStatus::Cancelled
        );
        assert_eq!(
            match_status(&games[..1], none, policy, false, 2),
            MatchStatus::Completed
        );

        // An infrastructure failure outranks an exceeded allowance, and both
        // outrank the stop.
        let failed = [
            played(1, None),
            played(
                2,
                Some(GameFault::Infrastructure {
                    operation: "artifact".into(),
                    message: "disk full".into(),
                }),
            ),
        ];
        assert_eq!(
            match_status(&failed, none, policy, true, 4),
            MatchStatus::InfrastructureError
        );
        let strict = FaultPolicy::sequential(Some(0), None);
        let faulted = MatchFaultCounts {
            engine_a: 1,
            ..MatchFaultCounts::default()
        };
        assert_eq!(
            match_status(&games, faulted, strict, true, 4),
            MatchStatus::Invalid
        );
    }
}
