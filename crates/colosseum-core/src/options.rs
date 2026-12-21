//! UCI options: what an engine declares in its handshake and the values a user
//! sets.

use serde::{Deserialize, Serialize};

/// An `option name ... type ...` line of the UCI handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UciOption {
    /// On or off.
    Check { name: String, default: bool },
    /// `min` and `max` are inclusive.
    Spin {
        name: String,
        default: i64,
        min: i64,
        max: i64,
    },
    /// One of `vars`.
    Combo {
        name: String,
        default: String,
        vars: Vec<String>,
    },
    /// An action, without a value.
    Button { name: String },
    /// Free text, such as a path.
    Str { name: String, default: String },
}

impl UciOption {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Check { name, .. }
            | Self::Spin { name, .. }
            | Self::Combo { name, .. }
            | Self::Button { name }
            | Self::Str { name, .. } => name,
        }
    }

    /// `None` for a button, which has no value.
    #[must_use]
    pub fn default_value(&self) -> Option<UciOptionValue> {
        match self {
            Self::Check { default, .. } => Some(UciOptionValue::Check(*default)),
            Self::Spin { default, .. } => Some(UciOptionValue::Spin(*default)),
            Self::Combo { default, .. } => Some(UciOptionValue::Combo(default.clone())),
            Self::Str { default, .. } => Some(UciOptionValue::Str(default.clone())),
            Self::Button { .. } => None,
        }
    }
}

/// Allowlist of the option names that set an engine's thread count, compared
/// without case or whitespace. A substring test would match others: `CPU Usage`
/// is a throttle in percent, and `Score` contains `core`. An unlisted name
/// stays at the engine's default.
const THREAD_COUNT_OPTIONS: &[&str] = &[
    "threads",
    "maxcpus",
    "cpus",
    "cores",
    "maxthreads",
    "numberofthreads",
    "numthreads",
    "corethreads",
];

fn normalize_option_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

#[must_use]
pub fn is_thread_option(name: &str) -> bool {
    let n = normalize_option_name(name);
    THREAD_COUNT_OPTIONS.contains(&n.as_str())
}

/// Options that switch an engine to Chess960. They are refused: the harness
/// plays standard chess only and would misread that variant's castling moves.
#[must_use]
pub fn is_chess960_option(name: &str) -> bool {
    let name = normalize_option_name(name);
    matches!(
        name.as_str(),
        "uci_chess960" | "uci960" | "chess960" | "frc"
    )
}

#[must_use]
pub fn is_uci_true(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("true")
}

/// The transposition-table size option, matched by its whole name: `Clear Hash`
/// and `Hash File` are other options.
#[must_use]
pub fn is_hash_option(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "hash" || n == "hash size" || n == "hashsize" || n == "memory"
}

/// A value for `setoption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UciOptionValue {
    Check(bool),
    Spin(i64),
    Combo(String),
    Str(String),
    /// Press the button: `setoption name X`, without a value.
    Button,
}

impl UciOptionValue {
    /// The text after `value` in `setoption`. Panics on a button, which has
    /// none.
    #[must_use]
    pub fn as_uci_string(&self) -> String {
        match self {
            Self::Check(b) => b.to_string(),
            Self::Spin(i) => i.to_string(),
            Self::Combo(s) | Self::Str(s) => s.clone(),
            Self::Button => panic!("Button options have no value string"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_option_matches_real_count_options() {
        // Spellings engines use, in mixed case and spacing.
        for name in [
            "Threads",
            "Max CPUs",
            "MaxCPUs",
            "CPUs",
            "Cores",
            "Max Threads",
            "Number of Threads",
            "NumThreads",
        ] {
            assert!(is_thread_option(name), "{name} should match");
        }
    }

    #[test]
    fn thread_option_rejects_the_real_library_false_positives() {
        // Options engines declare that a test for `cpu`, `core` or `thread`
        // inside the name would take for thread counts.
        for name in [
            "CPU Usage",               // a throttle in percent
            "Score Offset millipawns", // contains "core"
            "ThreadIdlingThreshold",   // an SMP idling setting
            "Busy Threads",            // a toggle
            "CPuct",                   // a search constant
            "CPuctBase",
            "CPuctFactor",
            "Always Score Main Move", // contains "core"
            "DrawScore",
            "ScoreType",
            "Resolve Score Drops",
        ] {
            assert!(!is_thread_option(name), "{name} must NOT match");
        }
    }

    #[test]
    fn hash_option_is_exact_ish() {
        assert!(is_hash_option("Hash"));
        assert!(is_hash_option("Hash Size"));
        assert!(is_hash_option("Memory"));
        assert!(!is_hash_option("Clear Hash"));
        assert!(!is_hash_option("Hash File"));
    }
}
