use std::collections::BTreeMap;
use std::path::PathBuf;

use colosseum_core::{GameId, ParticipantId, RunId, UnitId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A logical processor. Windows numbers them within a processor group; Linux
/// and macOS use group zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LogicalCpuId {
    pub group: u16,
    pub number: u32,
}

impl From<u32> for LogicalCpuId {
    fn from(number: u32) -> Self {
        Self { group: 0, number }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum UciOptionValue {
    Check(bool),
    Spin(i64),
    Combo(String),
    String(String),
    Button,
}

impl UciOptionValue {
    #[must_use]
    pub fn command_value(&self) -> Option<String> {
        match self {
            Self::Check(value) => Some(value.to_string()),
            Self::Spin(value) => Some(value.to_string()),
            Self::Combo(value) | Self::String(value) => Some(value.clone()),
            Self::Button => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum UciOptionSchema {
    Check {
        name: String,
        default: bool,
    },
    Spin {
        name: String,
        default: i64,
        min: i64,
        max: i64,
    },
    Combo {
        name: String,
        default: String,
        values: Vec<String>,
    },
    Button {
        name: String,
    },
    String {
        name: String,
        default: String,
    },
}

impl UciOptionSchema {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Check { name, .. }
            | Self::Spin { name, .. }
            | Self::Combo { name, .. }
            | Self::Button { name }
            | Self::String { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "cpus", rename_all = "kebab-case")]
pub enum CpuAllocation {
    #[default]
    Unrestricted,
    Advisory(Vec<LogicalCpuId>),
    Enforced(Vec<LogicalCpuId>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineLaunchSpec {
    pub executable: PathBuf,
    #[serde(default)]
    pub arguments: Vec<String>,
    #[serde(default)]
    pub working_directory: Option<PathBuf>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, UciOptionValue>,
    #[serde(default)]
    pub allocated_cpus: CpuAllocation,
}

impl EngineLaunchSpec {
    #[must_use]
    pub fn path_only(executable: PathBuf) -> Self {
        Self {
            executable,
            arguments: Vec::new(),
            working_directory: None,
            environment: BTreeMap::new(),
            label: None,
            options: BTreeMap::new(),
            allocated_cpus: CpuAllocation::Unrestricted,
        }
    }

    /// The label, or else the executable's file stem.
    #[must_use]
    pub fn display_name(&self) -> String {
        self.label.clone().unwrap_or_else(|| {
            self.executable
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or("engine")
                .to_owned()
        })
    }
}

/// A participant of one run. Its id is unrelated to the engine's UCI name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeParticipant {
    pub id: ParticipantId,
    pub launch: EngineLaunchSpec,
}

/// What the UCI handshake reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EngineInspection {
    pub name: Option<String>,
    pub author: Option<String>,
    pub options: Vec<UciOptionSchema>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum SearchLimit {
    MoveTimeMs(u64),
    Nodes(u64),
    Depth(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub position: String,
    pub moves: Vec<String>,
    pub limit: SearchLimit,
    pub deadline_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchObservation {
    pub best_move: String,
    pub ponder: Option<String>,
    pub reported_nodes: Option<u64>,
    #[serde(default)]
    pub reported_depth: Option<u32>,
    pub reported_time_ms: Option<u64>,
    pub reported_nps: Option<u64>,
    pub harness_elapsed_ns: u64,
    pub diagnostics: Vec<String>,
    /// What the engine's process used over the search, where it can be read.
    #[serde(skip)]
    pub cpu_time: Option<ProcessCpuTime>,
}

/// CPU time of an engine's process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessCpuTime {
    pub total_ns: u64,
    /// The part spent on efficiency cores; `None` where the system does not
    /// tell.
    pub efficiency_ns: Option<u64>,
}

impl ProcessCpuTime {
    /// From an earlier reading to this one.
    #[must_use]
    pub fn since(self, earlier: Self) -> Self {
        Self {
            total_ns: self.total_ns.saturating_sub(earlier.total_ns),
            efficiency_ns: self
                .efficiency_ns
                .zip(earlier.efficiency_ns)
                .map(|(now, before)| now.saturating_sub(before)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionUnit {
    pub id: UnitId,
    pub game_id: Option<GameId>,
    pub sequence: u64,
    pub payload: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitOutcome {
    Completed {
        result: String,
    },
    EngineFault {
        participant: ParticipantId,
        kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedUnit {
    pub run_id: RunId,
    pub unit: ExecutionUnit,
    pub outcome: UnitOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Created,
    Running,
    Stopped,
    Finished,
    Cancelled,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedRunSnapshot {
    pub run_id: RunId,
    pub durable_sequence: u64,
    pub completed_units: u64,
    pub failed_units: u64,
    pub state: RunState,
    pub anomalies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgressEvent {
    UnitCommitted {
        unit_id: UnitId,
        snapshot: CommittedRunSnapshot,
    },
    StateChanged(CommittedRunSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ApplicationError {
    #[error("configuration fault: {0}")]
    ConfigurationFault(String),
    #[error("engine fault for {participant}: {kind}")]
    EngineFault {
        participant: ParticipantId,
        kind: String,
    },
    #[error("infrastructure fault during {operation}: {message}")]
    InfrastructureFault { operation: String, message: String },
    #[error("operation cancelled")]
    Cancelled,
    #[error("domain error: {0}")]
    DomainError(String),
}
