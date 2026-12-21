//! The command-line program: commands, game drivers and run directories.

mod capabilities;
mod composition;
mod match_runner;
mod nps_driver;
mod run_file;
mod self_test;
mod sprt_runner;
mod spsa_driver;
mod suite_driver;
mod tournament_driver;
mod uci_stub;

mod build_info;
mod cancellation;
mod config;
mod config_diff;
mod digest;
mod engine_args;
mod host_load;
mod journal;
mod pgn_telemetry;
mod progress;
mod run_analysis;
mod run_directory;
mod run_record;
mod run_writer;
mod spsa_schedule;
mod spsa_tune;
mod stats_replay;
mod versioned_artifact;

pub use composition::{command_spec, run};
pub use config::{ResolvedConfig, built_in_defaults, resolve_config};
pub use run_directory::RunDirectory;
pub use run_record::{RunRecorder, RunStatus};

pub(crate) use cancellation::Cancellation;
pub(crate) use config::{ConfigError, ValueOrigin};
pub(crate) use engine_args::{EngineArgs, parse_cpu_list};
pub(crate) use run_record::{OfficialSample, RunRecord};
pub(crate) use spsa_schedule::{persist_and_verify_spsa_schedule, read_and_verify_spsa_schedule};
pub(crate) use spsa_tune::load_spsa_tune;
