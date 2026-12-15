//! The `spsa` command, its `plan` and `status` actions and its artifacts.

mod args;
mod arms;
mod history;
mod horizon;
mod inspect;
mod output;
mod plan;
mod read;
mod report;
mod run_command;
mod seed;
mod status;
mod trajectory;

pub(crate) use args::*;
pub(crate) use arms::*;
pub(crate) use history::*;
pub(crate) use horizon::*;
pub(crate) use inspect::*;
pub(crate) use output::*;
pub(crate) use plan::*;
pub(crate) use read::*;
pub(crate) use report::*;
pub(crate) use run_command::*;
pub(crate) use seed::*;
pub(crate) use status::*;
pub(crate) use trajectory::*;

#[cfg(test)]
mod abandon_tests;

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use colosseum_application::{
        DEFAULT_SPSA_ITERATIONS, SpsaRunSettings, SpsaTimingInput, plan_spsa,
    };
    use colosseum_application::{SpsaIterationTransition, SpsaTuningState, VerifiedSpsaSchedule};
    use colosseum_core::{SpsaEndSpec, SpsaScheduleArtifact};
    use serde_json::Value;

    use crate::composition::durable::RunAggregate;
    use crate::match_runner::MatchFaultCounts;
    use crate::{RunStatus, spsa_driver};

    fn summary(iteration: u32, centers: &[f64]) -> spsa_driver::SpsaIterationSummary {
        spsa_driver::SpsaIterationSummary {
            iteration,
            centers_after: centers.to_vec(),
            score: colosseum_application::SpsaMiniMatchScore {
                plus_wins: 1,
                plus_losses: 1,
                draws: 0,
                difference: 0,
            },
            faults: MatchFaultCounts::default(),
            games: spsa_driver::SpsaJournalGames {
                first: iteration * 2 + 1,
                last: iteration * 2 + 2,
            },
        }
    }

    /// Not part of the suite: the clamp counts a finished tune adds to its
    /// result's audit and prints at its end, computed by the end-of-run code
    /// from a recorded tune named by `COLOSSEUM_RECORDED_TUNE`.
    #[test]
    #[ignore = "reads a recorded tune named by COLOSSEUM_RECORDED_TUNE"]
    fn the_end_of_run_clamp_counts_of_a_recorded_tune() {
        let root = PathBuf::from(
            std::env::var_os("COLOSSEUM_RECORDED_TUNE")
                .expect("COLOSSEUM_RECORDED_TUNE names a tune's run directory"),
        );
        let inspected = inspect_spsa_run(&root, "recorded tune").expect("a readable tune");
        let completed = &inspected.replay.completed_iterations;
        let counts = spsa_clamp_counts(
            &inspected.workflow.schedule,
            &inspected.workflow.bound_tune.initial_centers(),
            completed,
        )
        .unwrap();
        for warning in spsa_clamp_warnings(
            &inspected.workflow.schedule,
            counts.last().unwrap(),
            completed.len() as u32,
        ) {
            print_spsa_tune_warning(&warning);
            println!("{}", serde_json::to_string(&warning).unwrap());
        }
    }

    #[test]
    fn history_rows_start_at_the_initial_centres_and_always_keep_the_latest_iteration() {
        let completed = (0..5)
            .map(|index| summary(index, &[16.0 + f64::from(index), 1.5]))
            .collect::<Vec<_>>();
        let every = |n| {
            spsa_history_rows(&[16.0, 1.0], &completed, n)
                .iter()
                .map(|row| row.iteration)
                .collect::<Vec<_>>()
        };
        assert_eq!(every(1), [0, 1, 2, 3, 4, 5]);
        assert_eq!(every(2), [0, 2, 4, 5]);
        assert_eq!(every(10), [0, 5]);
        let rows = spsa_history_rows(&[16.0, 1.0], &completed, 2);
        assert_eq!(rows[0].centers, [16.0, 1.0]);
        // Row N is the centres after N iterations: the summary of iteration N-1.
        assert_eq!(rows[1].centers, completed[1].centers_after);
        assert_eq!(rows[3].centers, completed[4].centers_after);
        assert_eq!(spsa_history_rows(&[16.0], &[], 3).len(), 1);
    }

    #[test]
    fn history_csv_names_the_knobs_and_quotes_only_what_needs_it() {
        let report = SpsaHistoryReport {
            run_status: RunStatus::Running,
            completed_iterations: 1,
            planned_iterations: 10,
            overlap: 0,
            knobs: vec!["Hash".into(), "Eval, king".into()],
            rows: spsa_history_rows(&[16.0, -3.0], &[summary(0, &[17.25, -2.5])], 1),
        };
        assert_eq!(
            spsa_history_csv(&report),
            "iteration,Hash,\"Eval, king\"\n0,16,-3\n1,17.25,-2.5\n"
        );
        let table = spsa_history_table(&report);
        assert_eq!(
            table.lines().collect::<Vec<_>>(),
            [
                "iteration    Hash  Eval, king",
                "        0  16.000      -3.000",
                "        1  17.250      -2.500",
            ]
        );
    }

    /// The aggregate of a one-knob tune after `completed` iterations, standing
    /// on the centres of its first.
    fn aggregate(completed: u64) -> SpsaAggregate {
        let artifact = SpsaScheduleArtifact::derive(
            5_000,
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
        let schedule = VerifiedSpsaSchedule::verify_written(&artifact, artifact.clone()).unwrap();
        let settings = SpsaRunSettings::new(5_000, 2).unwrap();
        let mut state = SpsaTuningState::resume(schedule, settings, vec![16.0], &[]).unwrap();
        let prepared = state.prepare_next().unwrap().unwrap();
        let score = colosseum_application::SpsaMiniMatchScore {
            plus_wins: 1,
            plus_losses: 0,
            draws: 1,
            difference: 1,
        };
        let SpsaIterationTransition::Committed(update) =
            state.commit_iteration(prepared, 1, Some(score), 0).unwrap()
        else {
            panic!("a scored iteration commits");
        };
        SpsaAggregate {
            completed,
            last: Some(spsa_driver::SpsaCommittedIteration {
                iteration: update.iteration,
                centers_before: update.centers_before,
                prepared: update.prepared,
                score: update.score,
                centers_after: update.centers_after,
                faults: MatchFaultCounts::default(),
                games: spsa_driver::SpsaJournalGames { first: 1, last: 2 },
            }),
            faults: MatchFaultCounts::default(),
            invalid: None,
        }
    }

    /// The observer's running fault totals are the sum of its iterations', the
    /// invalid one's included, whatever the fault class.
    #[tokio::test]
    async fn the_observer_totals_every_fault_class_of_its_iterations() {
        use crate::match_runner::{MatchGame, MatchSide, OpeningAssignment};
        use crate::spsa_driver::SpsaObserver;
        use colosseum_application::CompletePair;
        use colosseum_engine::{EngineFaultKind, GameFault, GameSide};

        let engine = |side, kind| GameFault::Engine {
            side,
            kind,
            message: "stub".into(),
        };
        let infrastructure = || GameFault::Infrastructure {
            operation: "artifact".into(),
            message: "disk full".into(),
        };
        // Engine A is White in every game.
        let pair = |pair_id: u32, faults: [GameFault; 2]| {
            let [first, second] = faults;
            let game = |number: u32, fault: GameFault| MatchGame {
                number,
                white: MatchSide::A,
                result: colosseum_core::GameResult::Draw,
                scorable: true,
                termination: colosseum_core::Termination::MaxMoves,
                clock_accounting: colosseum_engine::ClockAccountingReport {
                    model: "test".into(),
                    version: 1,
                    white_margin_ms: 0,
                    black_margin_ms: 0,
                    monotonic_resolution_ns: 1,
                    white_charged_elapsed: None,
                    black_charged_elapsed: None,
                    white_round_trip: None,
                    black_round_trip: None,
                    phases: None,
                },
                opening: OpeningAssignment {
                    book_index: None,
                    label: "startpos".into(),
                },
                fault: Some(fault),
                error: None,
                pgn: "[Event \"stub\"]\n\n*\n\n".into(),
                slot: None,
            };
            CompletePair {
                pair_id,
                first: game(pair_id * 2 - 1, first),
                second: game(pair_id * 2, second),
            }
        };
        let committed_pairs = [
            pair(
                1,
                [
                    engine(GameSide::White, EngineFaultKind::Timeout),
                    engine(GameSide::Black, EngineFaultKind::Crash),
                ],
            ),
            pair(
                2,
                [
                    infrastructure(),
                    engine(GameSide::Black, EngineFaultKind::Timeout),
                ],
            ),
        ];
        let invalid_pairs = [pair(
            3,
            [
                engine(GameSide::White, EngineFaultKind::Crash),
                infrastructure(),
            ],
        )];
        let counted = |pairs: &[CompletePair<MatchGame>]| {
            let mut counts = MatchFaultCounts::default();
            for game in pairs.iter().flat_map(|pair| [&pair.first, &pair.second]) {
                crate::match_runner::record_fault(&mut counts, game.white, game.fault.as_ref());
            }
            counts
        };

        let root = tempfile::tempdir().unwrap();
        let config = crate::resolve_config(
            crate::built_in_defaults(),
            None,
            serde_json::json!({"command": "spsa"}),
            &[],
            root.path(),
            &[],
        )
        .unwrap();
        let directory = std::sync::Arc::new(
            crate::RunDirectory::open_explicit(&root.path().join("run"), &config, false)
                .unwrap()
                .directory,
        );
        let recorder = crate::RunRecorder::begin(&directory, "spsa").unwrap();
        let writer =
            crate::run_writer::RunWriter::start(directory, crate::journal::JournalResume::fresh())
                .await
                .unwrap();
        let settings = SpsaRunSettings::new(5_000, 4).unwrap();
        let output = DurableSpsaOutput::new(writer.clone(), &[], None, recorder, settings).unwrap();

        let committed = aggregate(1).last.unwrap();
        let invalid = spsa_driver::SpsaInvalidIteration {
            iteration: 1,
            centers_before: committed.centers_after.clone(),
            prepared: committed.prepared.clone(),
            faults: counted(&invalid_pairs),
            reason: "stub".into(),
            games: spsa_driver::SpsaJournalGames { first: 5, last: 6 },
        };
        output
            .iteration_committed(&committed, &committed_pairs)
            .unwrap();
        output.iteration_invalid(&invalid, &invalid_pairs).unwrap();
        writer.barrier().await.unwrap();

        let mut expected = counted(&committed_pairs);
        expected.absorb(counted(&invalid_pairs));
        assert_eq!(expected.infrastructure, 2);
        let (_, _, totals) = output.snapshot();
        assert_eq!(totals, expected);
    }

    /// A checkpoint is what every commit of a tune writes, so its cost must
    /// not grow with the tune: it names the iteration it reached and the
    /// centres it stands on, never the iterations behind it.
    #[test]
    fn a_checkpoint_is_as_small_at_the_last_iteration_as_at_the_first() {
        let first = serde_json::to_string(&aggregate(1).checkpoint()).unwrap();
        let last = serde_json::to_string(&aggregate(5_000).checkpoint()).unwrap();
        let keys = |text: &str| {
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&first), keys(&last));
        // Only the iteration count's digits differ.
        assert_eq!(last.len() - first.len(), "5000".len() - "1".len(), "{last}");
    }

    /// A budget in games derives the iteration count, and one the mini-match
    /// does not divide is refused with the nearest budgets it does.
    #[test]
    fn a_game_budget_sets_the_horizon_and_is_refused_when_it_does_not_divide() {
        assert_eq!(spsa_iterations(None, Some(168_000), 42), Ok(4_000));
        assert_eq!(spsa_iterations(None, Some(168_000), 32), Ok(5_250));
        assert_eq!(spsa_iterations(Some(10), None, 42), Ok(10));
        assert_eq!(spsa_iterations(None, None, 42), Ok(DEFAULT_SPSA_ITERATIONS));

        let refused = spsa_iterations(None, Some(160_000), 42).unwrap_err();
        assert!(
            refused.contains("--total-games 160000 is not a multiple of 42 games per iteration")
                && refused.contains("159978 (3809 iterations) or 160020 (3810 iterations)"),
            "{refused}"
        );
        let below_one = spsa_iterations(None, Some(10), 42).unwrap_err();
        assert!(below_one.contains("42 (1 iteration)"), "{below_one}");
    }

    /// The plan takes the same budget and reports hours from the wave model:
    /// 4,000 iterations of three full waves of 14 games are 12,000 waves of
    /// 8..10 seconds.
    #[test]
    fn a_plan_reports_its_wall_time_in_hours_from_the_wave_model() {
        let tune = colosseum_application::SpsaTune {
            parameters: vec![colosseum_application::SpsaTuneParameter {
                name: "Hash".into(),
                initial: 16,
                min: 1,
                max: 1024,
                c_end: 1.0,
            }],
        };
        let iterations = spsa_iterations(None, Some(168_000), 42).unwrap();
        let report = plan_spsa(
            &tune,
            SpsaRunSettings::new(iterations, 42).unwrap(),
            0.002,
            14,
            Some(SpsaTimingInput::Range {
                lower_seconds_per_game: 8.0,
                upper_seconds_per_game: 10.0,
            }),
            &[],
        )
        .unwrap();
        let line = wall_time_line(&report);
        assert!(
            line.starts_with("estimated wall time: 26.7..33.3 hours")
                && line.contains("12000 waves of up to 14 games"),
            "{line}"
        );
    }
}
