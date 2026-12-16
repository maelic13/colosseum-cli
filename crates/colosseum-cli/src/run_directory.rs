//! Self-contained, recoverable CLI run-directory storage.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::ResolvedConfig;
use crate::config_diff::{self, ConfigDifference};
use crate::digest::hex;
use crate::run_record::{RunRecord, RunStatus};

static UNIQUE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// Version 2 holds aggregates and the journal position they cover, where
/// version 1 held every game; a version 1 checkpoint is refused rather than
/// read as something it is not.
const CHECKPOINT_SCHEMA_VERSION: u64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDirectoryPaths {
    pub root: PathBuf,
    pub log: PathBuf,
    pub checkpoint: PathBuf,
    pub previous_checkpoint: PathBuf,
}

#[derive(Debug)]
pub struct RunDirectoryOpen {
    pub directory: RunDirectory,
    pub resumed: bool,
    pub archived: Option<PathBuf>,
}

#[derive(Debug)]
pub struct RunDirectory {
    paths: RunDirectoryPaths,
    config_sha256: String,
}

impl RunDirectory {
    /// Create a collision-safe directory beneath `./colosseum-runs`.
    pub fn create_unique(
        invocation_directory: &Path,
        command: &str,
        config: &ResolvedConfig,
    ) -> Result<RunDirectoryOpen, RunDirectoryError> {
        let runs = invocation_directory.join("colosseum-runs");
        fs::create_dir_all(&runs).map_err(|source| RunDirectoryError::Io {
            operation: "create default run root",
            path: runs.clone(),
            source,
        })?;
        for _ in 0..1_000 {
            let root = runs.join(unique_name(command));
            match fs::create_dir(&root) {
                Ok(()) => {
                    let directory = Self::initialize(root, config)?;
                    return Ok(RunDirectoryOpen {
                        directory,
                        resumed: false,
                        archived: None,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(RunDirectoryError::Io {
                        operation: "create unique run directory",
                        path: root,
                        source,
                    });
                }
            }
        }
        Err(RunDirectoryError::UniqueNameExhausted(runs))
    }

    /// Open an explicit directory. Existing state resumes unless `restart` is
    /// selected, in which case the complete old directory is archived first.
    pub fn open_explicit(
        root: &Path,
        config: &ResolvedConfig,
        restart: bool,
    ) -> Result<RunDirectoryOpen, RunDirectoryError> {
        if !root.exists() {
            fs::create_dir_all(root).map_err(|source| RunDirectoryError::Io {
                operation: "create explicit run directory",
                path: root.to_path_buf(),
                source,
            })?;
            return Ok(RunDirectoryOpen {
                directory: Self::initialize(root.to_path_buf(), config)?,
                resumed: false,
                archived: None,
            });
        }
        if restart {
            let archived = archive_path(root)?;
            fs::rename(root, &archived).map_err(|source| RunDirectoryError::Io {
                operation: "archive previous run",
                path: root.to_path_buf(),
                source,
            })?;
            fs::create_dir_all(root).map_err(|source| RunDirectoryError::Io {
                operation: "create restarted run directory",
                path: root.to_path_buf(),
                source,
            })?;
            return Ok(RunDirectoryOpen {
                directory: Self::initialize(root.to_path_buf(), config)?,
                resumed: false,
                archived: Some(archived),
            });
        }

        let stored = read_config_hash(root)?;
        if stored != config.sha256() {
            return Err(RunDirectoryError::ConfigMismatch {
                path: root.to_path_buf(),
                differences: stored_differences(root, config),
                stored,
                requested: config.sha256().to_owned(),
            });
        }
        Ok(RunDirectoryOpen {
            directory: Self::from_existing(root.to_path_buf(), stored),
            resumed: true,
            archived: None,
        })
    }

    /// What [`Self::open_explicit`] would do with `root`, read without
    /// writing anything: start a run there, resume it, archive it for a
    /// restart, or refuse it, and why. A refusal for a changed configuration
    /// names the fields that differ. A completed run is refused here; a
    /// command that extends one (`nps`) reads its own checkpoint on top.
    #[must_use]
    pub fn preview(root: &Path, config: &ResolvedConfig, restart: bool) -> RunDirectoryPreview {
        let preview = |outcome, reason: Option<String>| RunDirectoryPreview {
            path: root.to_path_buf(),
            outcome,
            reason,
            status: None,
            differences: Vec::new(),
        };
        if !root.exists() {
            return preview(RunDirectoryOutcome::Start, None);
        }
        if restart {
            return preview(
                RunDirectoryOutcome::Restart,
                Some(
                    "--restart archives the existing directory beside it and starts afresh".into(),
                ),
            );
        }
        let refused = |reason: String| preview(RunDirectoryOutcome::Refused, Some(reason));
        let stored = match read_config_hash(root) {
            Ok(stored) => stored,
            Err(error) => return refused(error.to_string()),
        };
        if stored != config.sha256() {
            let differences = stored_differences(root, config);
            return RunDirectoryPreview {
                differences,
                ..refused(format!(
                    "its stored configuration {stored} is not this one; run the command it was started with to resume it, or add --restart to archive it and start afresh"
                ))
            };
        }
        if (root.join("checkpoint.json").exists() || root.join("checkpoint.previous.json").exists())
            && let Err(error) = Self::read_checkpoint_snapshot::<Value>(root)
        {
            return refused(error.to_string());
        }
        let status = match RunRecord::read(root) {
            Ok(record) => record.status,
            Err(error) => return refused(format!("its run record cannot be read: {error}")),
        };
        let mut preview = match status {
            RunStatus::Completed => refused(
                "the run has completed and is not resumed; add --restart to archive it and start afresh"
                    .into(),
            ),
            RunStatus::Invalid => refused(
                "the run ended invalid and is not resumed; add --restart to archive it and start afresh"
                    .into(),
            ),
            RunStatus::Running | RunStatus::Cancelled | RunStatus::Aborted => preview(
                RunDirectoryOutcome::Resume,
                Some("the stored configuration is this one".into()),
            ),
        };
        preview.status = Some(status);
        preview
    }

    /// The stored run directory at `root`, for reading its checkpoint without
    /// taking ownership of the run. Nothing is written.
    pub fn inspect(root: &Path) -> Result<Self, RunDirectoryError> {
        let stored = read_config_hash(root)?;
        Ok(Self::from_existing(root.to_path_buf(), stored))
    }

    fn initialize(root: PathBuf, config: &ResolvedConfig) -> Result<Self, RunDirectoryError> {
        config.write_to(&root).map_err(RunDirectoryError::Config)?;
        sync_directory(&root)?;
        Ok(Self::from_existing(root, config.sha256().to_owned()))
    }

    fn from_existing(root: PathBuf, config_sha256: String) -> Self {
        Self {
            paths: RunDirectoryPaths {
                log: root.join("run.log"),
                checkpoint: root.join("checkpoint.json"),
                previous_checkpoint: root.join("checkpoint.previous.json"),
                root,
            },
            config_sha256,
        }
    }

    #[must_use]
    pub fn paths(&self) -> &RunDirectoryPaths {
        &self.paths
    }

    #[must_use]
    pub fn config_sha256(&self) -> &str {
        &self.config_sha256
    }

    /// Append bytes durably. Existing logs are never truncated on resume.
    #[cfg(test)]
    pub fn append_log(&self, bytes: &[u8]) -> Result<(), RunDirectoryError> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.paths.log)
            .map_err(|source| RunDirectoryError::Io {
                operation: "open append-only run log",
                path: self.paths.log.clone(),
                source,
            })?;
        file.write_all(bytes)
            .map_err(|source| RunDirectoryError::Io {
                operation: "append run log",
                path: self.paths.log.clone(),
                source,
            })?;
        file.sync_data().map_err(|source| RunDirectoryError::Io {
            operation: "sync run log",
            path: self.paths.log.clone(),
            source,
        })
    }

    /// Atomically publish a checksummed checkpoint and retain one previous
    /// valid generation for fallback recovery.
    pub fn write_checkpoint<T: Serialize>(&self, value: &T) -> Result<(), RunDirectoryError> {
        let payload = serde_json::to_value(value).map_err(RunDirectoryError::Json)?;
        let payload_bytes = serde_json::to_vec(&payload).expect("JSON value is serializable");
        let checksum = hex(&Sha256::digest(&payload_bytes));
        let envelope = serde_json::to_vec(&json!({
            "schema_version": CHECKPOINT_SCHEMA_VERSION,
            "payload_sha256": checksum,
            "payload": payload,
        }))
        .expect("checkpoint envelope is serializable");
        let temporary = self.paths.root.join(format!(
            ".checkpoint.{}.{}.tmp",
            std::process::id(),
            UNIQUE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|source| RunDirectoryError::Io {
                    operation: "create checkpoint temporary",
                    path: temporary.clone(),
                    source,
                })?;
            file.write_all(&envelope)
                .and_then(|()| file.sync_all())
                .map_err(|source| RunDirectoryError::Io {
                    operation: "write checkpoint temporary",
                    path: temporary.clone(),
                    source,
                })?;
            if self.paths.checkpoint.exists() {
                remove_if_exists(&self.paths.previous_checkpoint)?;
                fs::rename(&self.paths.checkpoint, &self.paths.previous_checkpoint).map_err(
                    |source| RunDirectoryError::Io {
                        operation: "rotate checkpoint generation",
                        path: self.paths.checkpoint.clone(),
                        source,
                    },
                )?;
            }
            fs::rename(&temporary, &self.paths.checkpoint).map_err(|source| {
                RunDirectoryError::Io {
                    operation: "publish checkpoint",
                    path: self.paths.checkpoint.clone(),
                    source,
                }
            })?;
            sync_directory(&self.paths.root)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    /// Read the current generation, falling back only when it is absent or
    /// fails schema/checksum/JSON validation.
    pub fn read_checkpoint<T: DeserializeOwned>(&self) -> Result<T, RunDirectoryError> {
        Self::read_checkpoint_snapshot(&self.paths.root)
    }

    /// Read a checksum-verified checkpoint without opening run ownership or
    /// writing any recovery state. Status adapters use this against live runs.
    pub fn read_checkpoint_snapshot<T: DeserializeOwned>(
        root: &Path,
    ) -> Result<T, RunDirectoryError> {
        let current_path = root.join("checkpoint.json");
        let previous_path = root.join("checkpoint.previous.json");
        match read_generation(&current_path) {
            Ok(value) => serde_json::from_value(value).map_err(RunDirectoryError::Json),
            Err(current) => match read_generation(&previous_path) {
                Ok(value) => serde_json::from_value(value).map_err(RunDirectoryError::Json),
                // A directory an earlier version wrote is not damaged; it is
                // in a layout this version cannot continue. Say so, and how
                // to go on, rather than report two unreadable files.
                Err(previous) => match (current, previous) {
                    (error @ RunDirectoryError::EarlierLayout { .. }, _)
                    | (_, error @ RunDirectoryError::EarlierLayout { .. }) => Err(error),
                    (current, previous) => Err(RunDirectoryError::NoValidCheckpoint {
                        current: current.to_string(),
                        previous: previous.to_string(),
                    }),
                },
            },
        }
    }
}

#[derive(Debug, Error)]
pub enum RunDirectoryError {
    #[error("could not allocate a unique run name beneath {0}")]
    UniqueNameExhausted(PathBuf),
    #[error("explicit run directory {0} has no stored configuration identity")]
    MissingConfig(PathBuf),
    #[error(
        "run configuration mismatch in {path}: stored {stored}, requested {requested}; {}; the run is refused: run the command it was started with to resume it, or add --restart to archive it and start afresh",
        mismatch_detail(differences)
    )]
    ConfigMismatch {
        path: PathBuf,
        stored: String,
        requested: String,
        /// Every field that differs; empty when the stored configuration
        /// could not be read to compare.
        differences: Vec<ConfigDifference>,
    },
    #[error("no valid checkpoint: current: {current}; previous: {previous}")]
    NoValidCheckpoint { current: String, previous: String },
    #[error("configuration persistence failed: {0}")]
    Config(#[source] crate::ConfigError),
    #[error("checkpoint JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("could not {operation} at {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid checkpoint {path}: {reason}")]
    InvalidCheckpoint { path: PathBuf, reason: String },
    #[error(
        "{} was written by an earlier Colosseum version (checkpoint schema {found}; this version keeps a game journal beside checkpoint schema {CHECKPOINT_SCHEMA_VERSION}) and cannot be resumed; run the same command with --restart, which archives this directory and starts afresh",
        path.parent().unwrap_or(path).display()
    )]
    EarlierLayout { path: PathBuf, found: u64 },
    #[error("cannot archive run path without a final name: {0}")]
    UnnameableArchive(PathBuf),
}

/// What a run directory would do with this invocation, as a dry run reports
/// it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunDirectoryPreview {
    pub path: PathBuf,
    pub outcome: RunDirectoryOutcome,
    /// Why, in a sentence; absent for a new run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The stored run's status, when its configuration is this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<RunStatus>,
    /// Each field the stored configuration has differently, when it differs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<ConfigDifference>,
}

impl RunDirectoryPreview {
    /// One line for a person: the directory, what would happen there, why,
    /// and the fields that differ.
    #[must_use]
    pub fn summary(&self) -> String {
        let outcome = match self.outcome {
            RunDirectoryOutcome::Start => "a new run starts",
            RunDirectoryOutcome::Resume => "the run resumes",
            RunDirectoryOutcome::Extend => "the read is extended",
            RunDirectoryOutcome::Report => "nothing runs; the read is reported",
            RunDirectoryOutcome::Restart => "the directory is archived and a new run starts",
            RunDirectoryOutcome::Refused => "refused",
        };
        let mut line = format!("run directory {}: {outcome}", self.path.display());
        if let Some(reason) = &self.reason {
            line.push_str(&format!(" ({reason})"));
        }
        if !self.differences.is_empty() {
            line.push_str(&format!("; {}", config_diff::describe(&self.differences)));
        }
        line
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunDirectoryOutcome {
    /// No directory yet: a new run starts there.
    Start,
    /// The stored run, with this configuration, continues.
    Resume,
    /// A completed read continues with more cycles.
    Extend,
    /// A completed read already holds the cycles asked for: nothing runs and
    /// its figures are reported.
    Report,
    /// The existing directory is archived and a new run starts.
    Restart,
    /// The run is not started; `reason` says why.
    Refused,
}

/// The fields the stored configuration has differently from `config`, or
/// none when the stored one cannot be read.
fn stored_differences(root: &Path, config: &ResolvedConfig) -> Vec<ConfigDifference> {
    fs::read(root.join("resolved-config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|stored| config_diff::differences(&stored, config.value()))
        .unwrap_or_default()
}

fn mismatch_detail(differences: &[ConfigDifference]) -> String {
    if differences.is_empty() {
        "the stored resolved-config.json could not be read to name the fields that differ".into()
    } else {
        config_diff::describe(differences)
    }
}

fn unique_name(command: &str) -> String {
    let command = command
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let sequence = UNIQUE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{command}-{millis}-{}-{sequence}", std::process::id())
}

fn archive_path(root: &Path) -> Result<PathBuf, RunDirectoryError> {
    let parent = root.parent().unwrap_or_else(|| Path::new("."));
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| RunDirectoryError::UnnameableArchive(root.to_path_buf()))?;
    for _ in 0..1_000 {
        let candidate = parent.join(format!("{name}.archive-{}", unique_name("restart")));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(RunDirectoryError::UniqueNameExhausted(parent.to_path_buf()))
}

fn read_config_hash(root: &Path) -> Result<String, RunDirectoryError> {
    let path = root.join("config.sha256");
    let text = fs::read_to_string(&path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            RunDirectoryError::MissingConfig(root.to_path_buf())
        } else {
            RunDirectoryError::Io {
                operation: "read stored configuration identity",
                path: path.clone(),
                source,
            }
        }
    })?;
    text.split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or(RunDirectoryError::MissingConfig(root.to_path_buf()))
}

fn read_generation(path: &Path) -> Result<Value, RunDirectoryError> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|source| RunDirectoryError::Io {
            operation: "read checkpoint generation",
            path: path.to_path_buf(),
            source,
        })?;
    let envelope: Value =
        serde_json::from_slice(&bytes).map_err(|error| RunDirectoryError::InvalidCheckpoint {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
    if let Some(found) = envelope["schema_version"]
        .as_u64()
        .filter(|found| *found < CHECKPOINT_SCHEMA_VERSION)
    {
        return Err(RunDirectoryError::EarlierLayout {
            path: path.to_path_buf(),
            found,
        });
    }
    if envelope["schema_version"] != CHECKPOINT_SCHEMA_VERSION {
        return Err(RunDirectoryError::InvalidCheckpoint {
            path: path.to_path_buf(),
            reason: "unsupported schema version".into(),
        });
    }
    let payload =
        envelope
            .get("payload")
            .cloned()
            .ok_or_else(|| RunDirectoryError::InvalidCheckpoint {
                path: path.to_path_buf(),
                reason: "missing payload".into(),
            })?;
    let expected = envelope["payload_sha256"].as_str().ok_or_else(|| {
        RunDirectoryError::InvalidCheckpoint {
            path: path.to_path_buf(),
            reason: "missing payload checksum".into(),
        }
    })?;
    let actual = hex(&Sha256::digest(
        serde_json::to_vec(&payload).expect("JSON value is serializable"),
    ));
    if actual != expected {
        return Err(RunDirectoryError::InvalidCheckpoint {
            path: path.to_path_buf(),
            reason: "payload checksum mismatch".into(),
        });
    }
    Ok(payload)
}

/// Replace a whole file atomically: write a synced temporary beside it, then
/// rename it over the old one, so a reader sees the old file or the new one
/// and never half of either.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temporary = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        UNIQUE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn remove_if_exists(path: &Path) -> Result<(), RunDirectoryError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(RunDirectoryError::Io {
            operation: "remove old checkpoint generation",
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn sync_directory(path: &Path) -> Result<(), RunDirectoryError> {
    #[cfg(unix)]
    {
        File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|source| RunDirectoryError::Io {
                operation: "sync run directory",
                path: path.to_path_buf(),
                source,
            })?;
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    use super::*;
    use crate::{built_in_defaults, resolve_config};

    fn config(root: &std::path::Path, value: u64) -> ResolvedConfig {
        resolve_config(
            built_in_defaults(),
            None,
            json!({"value": value}),
            &[],
            root,
            &[],
        )
        .unwrap()
    }

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Checkpoint {
        committed: u64,
    }

    #[test]
    fn default_runs_are_unique_and_self_contained() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path(), 1);
        let first = RunDirectory::create_unique(root.path(), "match", &config).unwrap();
        let second = RunDirectory::create_unique(root.path(), "match", &config).unwrap();
        assert_ne!(first.directory.paths().root, second.directory.paths().root);
        for run in [first, second] {
            assert!(
                run.directory
                    .paths()
                    .root
                    .starts_with(root.path().join("colosseum-runs"))
            );
            assert!(
                run.directory
                    .paths()
                    .root
                    .join("resolved-config.json")
                    .is_file()
            );
            assert_eq!(run.directory.config_sha256(), config.sha256());
            assert!(!run.resumed);
        }
    }

    #[test]
    fn explicit_directory_resumes_and_never_truncates_logs() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chosen-run");
        let initial_config = config(root.path(), 1);
        let first = RunDirectory::open_explicit(&path, &initial_config, false).unwrap();
        first.directory.append_log(b"first\n").unwrap();
        let resumed = RunDirectory::open_explicit(&path, &initial_config, false).unwrap();
        assert!(resumed.resumed);
        resumed.directory.append_log(b"second\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(path.join("run.log")).unwrap(),
            "first\nsecond\n"
        );

        let mismatch = config(root.path(), 2);
        assert!(matches!(
            RunDirectory::open_explicit(&path, &mismatch, false),
            Err(RunDirectoryError::ConfigMismatch { .. })
        ));
    }

    #[test]
    fn a_refused_resume_names_the_fields_that_differ() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chosen-run");
        RunDirectory::open_explicit(&path, &config(root.path(), 1), false).unwrap();
        let error = RunDirectory::open_explicit(&path, &config(root.path(), 2), false).unwrap_err();
        let RunDirectoryError::ConfigMismatch { differences, .. } = &error else {
            panic!("expected a configuration mismatch, got {error}");
        };
        assert_eq!(differences.len(), 1);
        let text = error.to_string();
        assert!(
            text.contains("1 field differs: /value (stored 1, requested 2)"),
            "{text}"
        );
        assert!(text.contains("--restart"), "{text}");

        // Without the stored configuration the refusal still names both
        // hashes and says why it cannot name fields.
        std::fs::remove_file(path.join("resolved-config.json")).unwrap();
        let text = RunDirectory::open_explicit(&path, &config(root.path(), 2), false)
            .unwrap_err()
            .to_string();
        assert!(text.contains("could not be read"), "{text}");
    }

    #[test]
    fn a_preview_says_what_the_directory_would_do_and_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chosen-run");
        let one = config(root.path(), 1);
        let two = config(root.path(), 2);
        let fresh = RunDirectory::preview(&path, &one, false);
        assert_eq!(fresh.outcome, RunDirectoryOutcome::Start);
        assert!(!path.exists());

        let opened = RunDirectory::open_explicit(&path, &one, false).unwrap();
        let recorder = crate::RunRecorder::begin(&opened.directory, "match").unwrap();
        let listing = || {
            let mut names = std::fs::read_dir(&path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let before = listing();
        let resume = RunDirectory::preview(&path, &one, false);
        assert_eq!(resume.outcome, RunDirectoryOutcome::Resume);
        assert_eq!(resume.status, Some(RunStatus::Running));
        let changed = RunDirectory::preview(&path, &two, false);
        assert_eq!(changed.outcome, RunDirectoryOutcome::Refused);
        assert_eq!(changed.differences.len(), 1);
        assert_eq!(changed.differences[0].pointer, "/value");
        assert_eq!(
            RunDirectory::preview(&path, &two, true).outcome,
            RunDirectoryOutcome::Restart
        );

        recorder.finish(RunStatus::Completed).unwrap();
        let completed = RunDirectory::preview(&path, &one, false);
        assert_eq!(completed.outcome, RunDirectoryOutcome::Refused);
        assert_eq!(completed.status, Some(RunStatus::Completed));
        assert_eq!(listing(), before);
    }

    #[test]
    fn restart_archives_the_complete_previous_run() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chosen-run");
        let old = config(root.path(), 1);
        let first = RunDirectory::open_explicit(&path, &old, false).unwrap();
        first.directory.append_log(b"old evidence\n").unwrap();
        first
            .directory
            .write_checkpoint(&Checkpoint { committed: 7 })
            .unwrap();

        let new = config(root.path(), 2);
        let restarted = RunDirectory::open_explicit(&path, &new, true).unwrap();
        let archive = restarted.archived.unwrap();
        assert_eq!(
            std::fs::read_to_string(archive.join("run.log")).unwrap(),
            "old evidence\n"
        );
        assert!(archive.join("checkpoint.json").is_file());
        assert!(!path.join("run.log").exists());
        assert_eq!(restarted.directory.config_sha256(), new.sha256());
    }

    #[test]
    fn corrupted_current_checkpoint_recovers_previous_generation() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path(), 1);
        let run = RunDirectory::create_unique(root.path(), "sprt", &config)
            .unwrap()
            .directory;
        run.write_checkpoint(&Checkpoint { committed: 1 }).unwrap();
        run.write_checkpoint(&Checkpoint { committed: 2 }).unwrap();
        assert_eq!(run.read_checkpoint::<Checkpoint>().unwrap().committed, 2);
        std::fs::write(&run.paths().checkpoint, b"torn").unwrap();
        assert_eq!(run.read_checkpoint::<Checkpoint>().unwrap().committed, 1);
        std::fs::write(&run.paths().previous_checkpoint, b"also torn").unwrap();
        assert!(matches!(
            run.read_checkpoint::<Checkpoint>(),
            Err(RunDirectoryError::NoValidCheckpoint { .. })
        ));
    }
}
