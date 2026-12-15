//! What a running tune writes: its iterations' games, checkpoints, run record and tuned options.

use crate::composition::CANCELLED_EXIT_CODE;
use crate::composition::durable::{DurableOutput, RunAggregate, log_stop};
use crate::composition::shared::{paired_game_entry, show_progress, with_header_tags};
use crate::composition::spsa::{SpsaReport, spsa_official_sample};
use crate::match_runner::{MatchFaultCounts, record_fault};
use crate::progress::{ProgressBlock, ProgressUnit};
use crate::run_writer::RunWriter;
use crate::stats_replay::{INVALID_SAMPLE, OFFICIAL_SAMPLE};
use crate::{RunRecorder, RunStatus, match_runner, spsa_driver};
use std::collections::BTreeMap;
use std::sync::Mutex;

use colosseum_application::{CompletePair, SpsaRunSettings};
use serde::Serialize;
use serde_json::{Value, json};

/// What a tune writes while it runs: each finished iteration's games as
/// journal lines and appended PGN games, and a checkpoint of the iteration it
/// reached and the centres it stands on. It keeps only the last iteration,
/// for the progress block, and the fault count.
pub(crate) struct DurableSpsaOutput {
    output: DurableOutput<SpsaAggregate>,
    pub(crate) recorder: Mutex<Option<RunRecorder>>,
    pub(crate) settings: SpsaRunSettings,
}

pub(super) struct SpsaAggregate {
    pub(super) completed: u64,
    pub(super) last: Option<spsa_driver::SpsaCommittedIteration>,
    pub(super) faults: MatchFaultCounts,
    pub(super) invalid: Option<u32>,
}

impl RunAggregate for SpsaAggregate {
    fn checkpoint(&self) -> Value {
        json!({
            "command": "spsa",
            "completed_iterations": self.completed,
            "centers": self.last.as_ref().map(|iteration| iteration.centers_after.clone()),
            "invalid_iteration": self.invalid,
            "faults": self.faults,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct SpsaRunFileFragment {
    pub(crate) engine: SpsaRunFileEngine,
}

#[derive(Serialize)]
pub(crate) struct SpsaRunFileEngine {
    pub(crate) options: BTreeMap<String, i64>,
}

impl DurableSpsaOutput {
    /// Start from the iterations a resume rebuilt from the journal.
    pub(crate) fn new(
        writer: RunWriter,
        completed: &[spsa_driver::SpsaIterationSummary],
        last: Option<spsa_driver::SpsaCommittedIteration>,
        mut recorder: RunRecorder,
        settings: SpsaRunSettings,
    ) -> Result<Self, String> {
        recorder
            .update_sample(spsa_official_sample(completed.len() as u64, settings))
            .map_err(|error| error.to_string())?;
        let aggregate = SpsaAggregate {
            completed: completed.len() as u64,
            last,
            faults: spsa_driver::tune_faults(completed, None),
            invalid: None,
        };
        Ok(Self {
            output: DurableOutput::new(writer, "SPSA", aggregate),
            recorder: Mutex::new(Some(recorder)),
            settings,
        })
    }

    /// Committed iterations this run holds.
    pub(crate) fn committed_iterations(&self) -> u64 {
        self.output.read(0, |state| state.completed)
    }

    /// The centre vector the tune currently stands on.
    pub(crate) fn current_centers(&self) -> Vec<f64> {
        self.output.read(Vec::new(), |state| {
            state
                .last
                .as_ref()
                .map(|iteration| iteration.centers_after.clone())
                .unwrap_or_default()
        })
    }

    /// Iterations, the last one, and the faults, for a progress block.
    pub(crate) fn snapshot(
        &self,
    ) -> (
        u64,
        Option<spsa_driver::SpsaCommittedIteration>,
        MatchFaultCounts,
    ) {
        self.output
            .read((0, None, MatchFaultCounts::default()), |state| {
                (state.completed, state.last.clone(), state.faults)
            })
    }

    /// Iterations whose games are in the fault count: the committed ones and
    /// an invalid one.
    pub(crate) fn iterations_played(&self) -> u64 {
        self.output.read(0, |state| {
            state.completed + u64::from(state.invalid.is_some())
        })
    }

    /// Publish a block through the run recorder this observer owns.
    pub(crate) fn publish_progress(&self, block: &ProgressBlock) {
        show_progress(block, &self.output.writer);
        let Ok(mut recorder) = self.recorder.lock() else {
            eprintln!("run record failed: SPSA run-record lock poisoned");
            return;
        };
        if let Some(recorder) = recorder.as_mut()
            && let Err(error) = recorder.update_progress(block.clone())
        {
            eprintln!("run record failed: {error}");
        }
    }

    fn commit_games(
        &self,
        iteration: u32,
        pairs: &[CompletePair<match_runner::MatchGame>],
        class: &'static str,
    ) -> Result<MatchFaultCounts, String> {
        let mut faults = MatchFaultCounts::default();
        let number = iteration.to_string();
        // A game of an overlapped tune names the centre its arms stood on,
        // `b(k)`; a synchronous tune's games are written as they always were.
        let center_updates =
            (self.settings.overlap > 0).then(|| self.settings.center_updates(iteration));
        let center_updates_tag = center_updates.map(|updates| updates.to_string());
        for pair in pairs {
            for game in [&pair.first, &pair.second] {
                let (mut record, sample) = paired_game_entry(game, class, Some(iteration));
                record.center_updates = center_updates;
                record_fault(&mut faults, game.white, game.fault.as_ref());
                let mut tags = vec![
                    ("ColosseumSample", sample),
                    ("ColosseumSpsaIteration", number.as_str()),
                ];
                if let Some(updates) = &center_updates_tag {
                    tags.push(("ColosseumSpsaCenterUpdates", updates.as_str()));
                }
                let moves = with_header_tags(game.pgn.trim_end(), &tags);
                self.output.append(record, moves)?;
            }
        }
        Ok(faults)
    }

    fn update_sample(&self, completed: u64) -> Result<(), String> {
        let mut recorder = self
            .recorder
            .lock()
            .map_err(|_| "SPSA run-record lock poisoned")?;
        recorder
            .as_mut()
            .ok_or("SPSA run recorder is already finished")?
            .update_sample(spsa_official_sample(completed, self.settings))
            .map_err(|error| error.to_string())
    }

    pub(crate) fn finish(&self, report: &SpsaReport) -> Result<(), String> {
        self.output.finish(
            |writer| {
                let root = writer.root();
                if let Some(result) = &report.tuned_result {
                    let json =
                        serde_json::to_vec_pretty(result).map_err(|error| error.to_string())?;
                    writer.replace(root.join("tuned-options.json"), json)?;
                    let mut setoptions = String::new();
                    let mut options = BTreeMap::new();
                    for parameter in &result.parameters {
                        setoptions.push_str(&format!(
                            "setoption name {} value {}\n",
                            parameter.name, parameter.tuned
                        ));
                        options.insert(parameter.name.clone(), parameter.tuned);
                    }
                    writer.replace(root.join("tuned-options.txt"), setoptions.into_bytes())?;
                    let fragment = toml::to_string_pretty(&SpsaRunFileFragment {
                        engine: SpsaRunFileEngine { options },
                    })
                    .map_err(|error| error.to_string())?;
                    writer.replace(root.join("tuned-options.toml"), fragment.into_bytes())?;
                }
                writer.replace(
                    root.join("result.json"),
                    serde_json::to_vec_pretty(report).map_err(|error| error.to_string())?,
                )
            },
            &json!({
                "event": "spsa-finished",
                "status": report.driver.status,
                "completed_iterations": report.driver.completed_iterations.len(),
                "invalid_iteration": report.driver.invalid_iteration.as_ref().map(|value| value.iteration),
            }),
        )?;
        let status = match report.driver.status {
            spsa_driver::SpsaStatus::Completed => RunStatus::Completed,
            spsa_driver::SpsaStatus::Cancelled => RunStatus::Cancelled,
            spsa_driver::SpsaStatus::Invalid => RunStatus::Invalid,
        };
        if status == RunStatus::Cancelled {
            log_stop(
                &self.output.writer,
                ProgressUnit::Iterations,
                report.driver.completed_iterations.len() as u64,
                CANCELLED_EXIT_CODE,
            );
        }
        let recorder = self
            .recorder
            .lock()
            .map_err(|_| "SPSA run-record lock poisoned")?
            .take()
            .ok_or("SPSA run recorder is already finished")?;
        recorder.finish(status).map_err(|error| error.to_string())
    }
}

impl spsa_driver::SpsaObserver for DurableSpsaOutput {
    fn iteration_committed(
        &self,
        iteration: &spsa_driver::SpsaCommittedIteration,
        pairs: &[CompletePair<match_runner::MatchGame>],
    ) -> Result<(), String> {
        let faults = self.commit_games(iteration.iteration, pairs, OFFICIAL_SAMPLE)?;
        let completed = self.output.advance(|state| {
            state.completed += 1;
            state.faults.absorb(faults);
            // The last iteration's summary: the block needs its score and
            // coefficients, not its games.
            state.last = Some(iteration.clone());
            (1, state.completed)
        })?;
        self.update_sample(completed)
    }

    fn iteration_invalid(
        &self,
        iteration: &spsa_driver::SpsaInvalidIteration,
        pairs: &[CompletePair<match_runner::MatchGame>],
    ) -> Result<(), String> {
        let faults = self.commit_games(iteration.iteration, pairs, INVALID_SAMPLE)?;
        // An invalidated iteration ends the tune: record it at once.
        let completed = self.output.advance_and_checkpoint(|state| {
            state.faults.absorb(faults);
            state.invalid = Some(iteration.iteration);
            state.completed
        })?;
        self.update_sample(completed)
    }
}
