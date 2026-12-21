//! Errors of the UCI layer.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum UciError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("engine handshake timed out")]
    HandshakeTimeout,

    #[error("timed out waiting for a move")]
    MoveTimeout,

    #[error("engine terminated unexpectedly")]
    Terminated,

    /// The same with the exit status, which tells an engine that failed from
    /// one that was killed.
    #[error("engine terminated unexpectedly ({0})")]
    TerminatedWithStatus(String),

    #[error("engine did not exit after quit before the shutdown deadline")]
    ShutdownTimeout,

    #[error("protocol error: {0}")]
    Protocol(String),
}
