//! Which source this binary was built from, as `build.rs` read it: the
//! version, the full commit and whether the files that make up the binary
//! differed from that commit.

use serde::{Deserialize, Serialize};

/// `--version`'s text after the program name: `0.6.0`, `0.6.0 (<commit>)` or
/// `0.6.0 (<commit>, dirty)`.
pub const VERSION_TEXT: &str = env!("COLOSSEUM_BUILD_VERSION_TEXT");

const REVISION: &str = env!("COLOSSEUM_BUILD_REVISION");
const DIRTY: &str = env!("COLOSSEUM_BUILD_DIRTY");

/// The build as `capabilities` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildIdentity {
    pub version: String,
    /// The commit the binary was built from; absent when the build could not
    /// read one (no git, or a source archive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Whether the files that make up the binary differed from that commit
    /// when it was built.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
}

impl BuildIdentity {
    /// This binary's identity.
    #[must_use]
    pub fn current() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            revision: (!REVISION.is_empty()).then(|| REVISION.to_owned()),
            dirty: match DIRTY {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
        }
    }

    /// The identity as `--version` writes it after the program name.
    #[must_use]
    pub fn text(&self) -> String {
        match (&self.revision, self.dirty) {
            (Some(revision), Some(true)) => format!("{} ({revision}, dirty)", self.version),
            (Some(revision), _) => format!("{} ({revision})", self.version),
            (None, _) => self.version.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_text_is_the_identity_written_out() {
        let current = BuildIdentity::current();
        assert_eq!(current.text(), VERSION_TEXT);
        assert_eq!(current.version, env!("CARGO_PKG_VERSION"));
        if let Some(revision) = &current.revision {
            assert_eq!(revision.len(), 40);
            assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert!(current.dirty.is_some());
        }
        let dirty = BuildIdentity {
            version: "1.2.3".into(),
            revision: Some("a".repeat(40)),
            dirty: Some(true),
        };
        assert_eq!(dirty.text(), format!("1.2.3 ({}, dirty)", "a".repeat(40)));
        let unknown = BuildIdentity {
            version: "1.2.3".into(),
            revision: None,
            dirty: None,
        };
        assert_eq!(unknown.text(), "1.2.3");
    }
}
