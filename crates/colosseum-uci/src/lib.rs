//! UCI protocol and engine process management. [`EngineProcess`] spawns an
//! engine, does the handshake, runs searches and shuts it down. [`UciPosition`]
//! and [`GoLimits`] build its commands, and [`parse`] reads its lines.

mod cpu_time;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod engine_guard;
pub mod error;
pub mod parse;
pub mod position;
pub mod process;
pub mod score;
pub mod session;
pub mod timing;

pub use cpu_time::{CpuTimeSource, ProcessSample, cpu_time_support};
pub use error::UciError;
pub use parse::{InfoLine, parse_bestmove, parse_info_line, parse_option_line};
pub use position::{GoLimits, UciPosition};
pub use process::{
    EngineProcess, HandshakeInfo, MAX_PROTOCOL_LINE_BYTES, MAX_STDERR_LINE_BYTES, SearchOutput,
    SpawnError, SpawnOptions, install_process_tree_guard, process_is_alive,
};
pub use score::Score;
pub use session::{
    AffinityUciSessionFactory, ProcessAffinityFn, SpawnObserver, UciSessionFactory, inspect_engine,
};
pub use timing::{RoundTripPhase, SearchTiming};
