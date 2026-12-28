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

    /// Whether the engine can take `value` for this option, or why not. Values
    /// from the command line are text and are read by the option's type.
    pub fn check_value(&self, value: &UciOptionValue) -> Result<(), String> {
        let Some(text) = value.command_value() else {
            return match self {
                Self::Button { .. } => Ok(()),
                _ => Err("it is not a button; give it a value".into()),
            };
        };
        match self {
            Self::Check { .. } => match text.as_str() {
                "true" | "false" => Ok(()),
                _ => Err(format!("{text:?} is neither true nor false")),
            },
            Self::Spin { min, max, .. } => match text.parse::<i64>() {
                Err(_) => Err(format!("{text:?} is not a whole number")),
                Ok(number) if number < *min => Err(format!("{number} is below its minimum {min}")),
                Ok(number) if number > *max => Err(format!("{number} is above its maximum {max}")),
                Ok(_) => Ok(()),
            },
            // An engine that lists no values gives nothing to check against.
            Self::Combo { values, .. } if values.is_empty() || values.contains(&text) => Ok(()),
            Self::Combo { values, .. } => Err(format!(
                "{text:?} is not one of its values: {}",
                values.join(", ")
            )),
            Self::Button { .. } => Err("it is a button and takes no value".into()),
            Self::String { .. } => Ok(()),
        }
    }
}

/// Checks one requested option against those an engine advertised. The name
/// must match exactly, because an engine may compare it by case.
pub fn check_requested_option(
    name: &str,
    value: &UciOptionValue,
    advertised: &[UciOptionSchema],
) -> Result<(), String> {
    if let Some(schema) = advertised.iter().find(|schema| schema.name() == name) {
        return schema
            .check_value(value)
            .map_err(|problem| format!("UCI option {name:?}: {problem}"));
    }
    let respelled = advertised
        .iter()
        .find(|schema| schema.name().eq_ignore_ascii_case(name));
    Err(match respelled {
        Some(schema) => format!(
            "the engine has no UCI option {name:?}; it spells it {:?}",
            schema.name()
        ),
        None => format!("the engine has no UCI option {name:?}"),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_requested_option_must_be_advertised_and_its_value_must_fit() {
        let advertised = [
            UciOptionSchema::Check {
                name: "Ponder".into(),
                default: false,
            },
            UciOptionSchema::Spin {
                name: "Hash".into(),
                default: 16,
                min: 1,
                max: 1024,
            },
            UciOptionSchema::Combo {
                name: "Style".into(),
                default: "Solid".into(),
                values: vec!["Solid".into(), "Very Risky".into()],
            },
            UciOptionSchema::Combo {
                name: "Unlisted".into(),
                default: String::new(),
                values: Vec::new(),
            },
            UciOptionSchema::Button {
                name: "Clear Hash".into(),
            },
            UciOptionSchema::String {
                name: "EvalFile".into(),
                default: String::new(),
            },
        ];
        let text = |value: &str| UciOptionValue::String(value.into());
        for (name, value, problem) in [
            ("Ponder", text("true"), None),
            ("Ponder", text("TRUE"), Some("neither true nor false")),
            ("Ponder", UciOptionValue::Check(false), None),
            ("Hash", text("1"), None),
            ("Hash", UciOptionValue::Spin(1024), None),
            ("Hash", text("0"), Some("below its minimum 1")),
            ("Hash", text("1025"), Some("above its maximum 1024")),
            ("Hash", text("big"), Some("not a whole number")),
            ("Hash", UciOptionValue::Button, Some("not a button")),
            ("Style", text("Very Risky"), None),
            ("Style", text("Wild"), Some("Solid, Very Risky")),
            ("Unlisted", text("anything"), None),
            ("Clear Hash", UciOptionValue::Button, None),
            ("Clear Hash", text("true"), Some("takes no value")),
            ("EvalFile", text(""), None),
            ("SoftNodeLimit", text("8000"), Some("no UCI option")),
            ("hash", text("32"), Some("it spells it \"Hash\"")),
        ] {
            let checked = check_requested_option(name, &value, &advertised);
            match (problem, checked) {
                (None, checked) => assert_eq!(checked, Ok(()), "{name} {value:?}"),
                (Some(problem), Err(error)) => {
                    assert!(error.contains(problem), "{error}");
                    assert!(error.contains(&format!("{name:?}")), "{error}");
                }
                (Some(_), Ok(())) => panic!("{name} {value:?} was accepted"),
            }
        }
    }
}
