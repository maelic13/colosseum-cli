//! The `status` command: the recorded state of any run, read without changing
//! it.

use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::composition::shared::{MachineOutput, print_json};
use crate::composition::stats::standing_lines;
use crate::journal::{self, JOURNAL_FILE, LoadMode};
use crate::{RunDirectory, RunRecord, progress};

pub(crate) fn run_status(run_directory: &Path, machine: bool) -> ExitCode {
    let record = match RunRecord::read(run_directory) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("status failed: {error}");
            return ExitCode::FAILURE;
        }
    };
    let durable = durable_status(run_directory);
    // Rated again from the journal, so every participant is listed.
    let standings = (record.command == "tournament")
        .then(|| crate::run_analysis::analyse_directory(run_directory, None))
        .flatten()
        .and_then(Result::ok)
        .and_then(|analysis| analysis.tournament)
        .filter(|tournament| tournament.standings_unavailable.is_none())
        .map(|tournament| tournament.standings);
    // Computed from the journal, as the read's last session did.
    let nps = (record.command == "nps").then(|| crate::nps_driver::read_status(run_directory));
    if machine {
        print_json(&MachineOutput::RunStatus {
            run_directory,
            record,
            durable: durable.map(|durable| durable.to_json()),
            standings,
            nps: nps.map(|read| match read {
                Ok(read) => serde_json::to_value(read).expect("an nps read is serializable"),
                Err(error) => json!({ "refused": error }),
            }),
        });
    } else {
        println!("command: {}", record.command);
        println!("status: {:?}", record.status);
        println!("config: {}", record.config_sha256);
        println!(
            "committed units: {}",
            record.official_sample.committed_units
        );
        println!("scored games: {}", record.official_sample.scored_games);
        println!("anomalies: {}", record.anomalies.len());
        if let Some(durable) = &durable {
            durable.print();
        }
        // The last published block, verbatim; one stored with non-ASCII symbols
        // is printed in ASCII.
        match (&nps, &record.progress) {
            (Some(Ok(read)), _) => {
                for line in crate::nps_driver::summary_lines(read) {
                    println!("{line}");
                }
            }
            (Some(Err(error)), _) => println!("nps read: refused: {error}"),
            (None, Some(block)) => print!("{}", progress::ascii(&block.render())),
            (None, None) => println!("progress: {}", first_block_due(&record)),
        }
        if let Some(standings) = &standings {
            println!("standings, ratings with 95% intervals:");
            for line in standing_lines(standings) {
                println!("{line}");
            }
        }
        if let Some(report) = record
            .host_load
            .clone()
            .and_then(|value| serde_json::from_value(value).ok())
        {
            for line in crate::host_load::status_lines(&report) {
                println!("{line}");
            }
        }
    }
    ExitCode::SUCCESS
}

/// What the run directory holds: the newest valid checkpoint's aggregates and
/// the journal verified against it. Nothing is repaired; a journal that does
/// not match its checkpoint is reported as the error a resume would give.
pub(crate) struct DurableStatus {
    checkpoint: Option<Value>,
    journal: Result<JournalStatus, String>,
}

struct JournalStatus {
    games: usize,
    covered: usize,
    torn_bytes: u64,
    games_without_moves: u64,
}

impl DurableStatus {
    fn to_json(&self) -> Value {
        json!({
            "checkpoint": self.checkpoint,
            "journal": match &self.journal {
                Ok(journal) => json!({
                    "games": journal.games,
                    "covered_by_checkpoint": journal.covered,
                    "after_checkpoint": journal.games - journal.covered,
                    "torn_bytes": journal.torn_bytes,
                    "games_without_moves": journal.games_without_moves,
                }),
                Err(error) => json!({ "refused": error }),
            },
        })
    }

    fn print(&self) {
        match &self.journal {
            Ok(journal) => {
                println!(
                    "journal: {} committed, {} after the last checkpoint",
                    progress::plural(journal.games as u64, "game"),
                    journal.games - journal.covered
                );
                if journal.torn_bytes > 0 || journal.games_without_moves > 0 {
                    println!(
                        "journal tail: {} unfinished bytes and {} without moves; a resume plays them again",
                        journal.torn_bytes,
                        progress::plural(journal.games_without_moves, "game")
                    );
                }
            }
            Err(error) => println!("journal: refused: {error}"),
        }
    }
}

/// `None` for a run that keeps no game journal.
fn durable_status(root: &Path) -> Option<DurableStatus> {
    if !root.join(JOURNAL_FILE).exists() {
        return None;
    }
    let has_checkpoint =
        root.join("checkpoint.json").exists() || root.join("checkpoint.previous.json").exists();
    let checkpoint = if has_checkpoint {
        RunDirectory::read_checkpoint_snapshot::<Value>(root)
            .map_err(|error| error.to_string())
            .map(Some)
    } else {
        Ok(None)
    };
    let journal = checkpoint.clone().and_then(|payload| {
        let anchor = match payload.as_ref().and_then(|payload| payload.get("journal")) {
            Some(anchor) => Some(serde_json::from_value(anchor.clone()).map_err(|error| {
                format!("the checkpoint's journal position is unreadable: {error}")
            })?),
            None if payload.is_some() => {
                return Err("the checkpoint names no journal position".to_owned());
            }
            None => None,
        };
        let loaded = journal::load_journal(root, anchor.as_ref(), LoadMode::ReadOnly)
            .map_err(|error| error.to_string())?;
        Ok(JournalStatus {
            games: loaded.records.len(),
            covered: loaded.covered,
            torn_bytes: loaded.discarded.torn_bytes,
            games_without_moves: loaded.discarded.games_without_moves,
        })
    });
    Some(DurableStatus {
        checkpoint: checkpoint.ok().flatten().map(|mut payload| {
            // `JournalStatus` already reports the journal position.
            if let Some(object) = payload.as_object_mut() {
                object.remove("journal");
            }
            payload
        }),
        journal,
    })
}

/// When a run without a progress block prints its first, from the schedule it
/// recorded.
pub(crate) fn first_block_due(record: &RunRecord) -> String {
    let progress = &record.workflow["progress"];
    let (Some(every), Some(unit), Some(min_secs)) = (
        progress["every"].as_u64(),
        progress["unit"].as_str(),
        progress["min_secs"].as_u64(),
    ) else {
        return "none published yet".to_owned();
    };
    format!(
        "none published yet; the first block is due once {every} {unit} have been committed in this invocation ({} committed in total so far), and no sooner than {min_secs} s after it started",
        record.official_sample.committed_units
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::{Value, json};

    use crate::{OfficialSample, RunRecord, RunStatus};

    fn record(workflow: Value, committed_units: u64) -> RunRecord {
        RunRecord {
            schema_version: 1,
            stats_version: colosseum_core::STATS_VERSION,
            product_version: "test".into(),
            product_revision: None,
            product_dirty: None,
            command: "match".into(),
            config_sha256: String::new(),
            status: RunStatus::Running,
            started_unix_ms: 0,
            updated_unix_ms: 0,
            official_sample: OfficialSample {
                committed_units,
                ..OfficialSample::default()
            },
            progress: None,
            results: None,
            host_load: None,
            host: crate::run_record::HostSummary::current(),
            workflow,
            anomalies: Vec::new(),
        }
    }

    #[test]
    fn status_before_the_first_block_says_when_it_is_due() {
        let scheduled = record(
            json!({"progress": {"every": 20, "unit": "games", "min_secs": 5}}),
            3,
        );
        assert_eq!(
            first_block_due(&scheduled),
            "none published yet; the first block is due once 20 games have been committed in this invocation (3 committed in total so far), and no sooner than 5 s after it started"
        );
        // No recorded schedule, so no due time.
        let unscheduled = record(json!({"applicability": "not-yet-populated"}), 0);
        assert_eq!(first_block_due(&unscheduled), "none published yet");
    }
}
