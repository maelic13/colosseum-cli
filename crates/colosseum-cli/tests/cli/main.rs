//! Integration tests of the `colosseum-cli` binary against the repository's
//! fixture engines. One test binary with a module per behaviour, so the suite
//! links once. Logic that needs no process is unit-tested in `src/`.

/// The CLI under test, without the host-load reading at a run's start, which
/// takes three seconds. The tests of that reading set their own window.
pub(crate) fn cli_command() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    command.env("COLOSSEUM_IDLE_WINDOW", "0");
    command
}

mod architecture;
mod calibration;
mod chess960;
mod clock_increments;
mod command_line;
mod cpu_allocation;
mod end_of_run_results;
mod engine_check;
mod engine_options;
mod engine_processes;
mod engine_setup_faults;
mod game_phases;
mod golden;
mod graceful_stop;
mod host_load;
mod journal_recovery;
mod match_schedule;
mod move_counters;
mod moves_per_period;
mod node_budget;
mod nps;
mod pgn_annotations;
mod pgn_replay;
mod pondering;
mod progress;
mod resume_preview;
mod run_files;
mod search_timing;
mod slot_pool;
mod spsa;
mod spsa_overlap;
mod spsa_read;
mod status;
mod stop_boundaries;
mod threefold;
mod tournament;
mod unscorable_games;
