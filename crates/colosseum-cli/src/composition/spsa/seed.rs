//! `spsa --seed-from`: a new tune started from a finished one's centres.

use crate::composition::shared::executable_sha256;
use crate::composition::spsa::StoredSpsaWorkflow;
use crate::versioned_artifact::require_schema_version;
use crate::{RunRecord, RunStatus};
/// The tune a new one was seeded from: where it is, and which result.
use std::fs;
use std::path::{Path, PathBuf};

use colosseum_application::{
    SPSA_TUNE_RESULT_SCHEMA_VERSION, SpsaTune, SpsaTuneParameter, SpsaTuneResult,
    SpsaTuneResultError,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SpsaSeedSource {
    pub(crate) run_directory: PathBuf,
    pub(crate) result_sha256: String,
    pub(crate) completed_iterations: u32,
}

/// A new tune's parameter vector seeded from a completed one.
#[derive(Debug)]
pub(crate) struct SpsaSeed {
    pub(crate) tune: SpsaTune,
    pub(crate) source: SpsaSeedSource,
}

/// Seed a tune from a completed tune's run directory: its final values, as
/// the engine received them, become the new initial values. The surface —
/// names, bounds and `c_end` — is the source tune's unless `requested` gives
/// the same parameter names, in the same order, with new ones.
///
/// Only a completed tune seeds another: a stopped one has not reached the
/// values its schedule was planned to reach, and an invalid one has no values
/// to trust.
pub(crate) fn seed_spsa_tune(
    source: &Path,
    requested: Option<SpsaTune>,
) -> Result<SpsaSeed, String> {
    let run_directory = dunce::canonicalize(source)
        .map_err(|error| format!("cannot resolve --seed-from {}: {error}", source.display()))?;
    let refuse = |reason: String| format!("cannot seed from {}: {reason}", run_directory.display());
    let record = RunRecord::read(&run_directory).map_err(|error| refuse(error.to_string()))?;
    if record.command != "spsa" {
        return Err(refuse(format!(
            "it is a {:?} run, not an SPSA tune",
            record.command
        )));
    }
    if record.status != RunStatus::Completed {
        return Err(refuse(format!(
            "the tune is {:?}; only a completed tune seeds a new one",
            record.status
        )));
    }
    let workflow = serde_json::from_value::<StoredSpsaWorkflow>(record.workflow)
        .map_err(|error| refuse(format!("invalid stored workflow: {error}")))?;
    let result_path = run_directory.join("result.json");
    let result_sha256 = executable_sha256(&result_path).map_err(refuse)?;
    let document: Value =
        serde_json::from_slice(&fs::read(&result_path).map_err(|error| refuse(error.to_string()))?)
            .map_err(|error| refuse(format!("result.json does not parse: {error}")))?;
    let tuned = document
        .pointer("/report/tuned_result")
        .or_else(|| document.get("tuned_result"))
        .ok_or_else(|| refuse("result.json names no tuned result".into()))?;
    require_schema_version(tuned, SPSA_TUNE_RESULT_SCHEMA_VERSION).map_err(|version| {
        refuse(SpsaTuneResultError::UnsupportedResultSchema { version }.to_string())
    })?;
    let tuned: SpsaTuneResult = serde_json::from_value(tuned.clone())
        .map_err(|error| refuse(format!("the tuned result does not parse: {error}")))?;
    tuned
        .validate()
        .map_err(|error| refuse(format!("invalid tuned result: {error}")))?;

    let surface = match requested {
        None => workflow
            .bound_tune
            .parameters
            .into_iter()
            .map(|bound| bound.parameter)
            .collect::<Vec<_>>(),
        Some(requested) => {
            let names = |parameters: &mut dyn Iterator<Item = &str>| {
                parameters.map(str::to_owned).collect::<Vec<_>>()
            };
            let wanted = names(&mut requested.parameters.iter().map(|p| p.name.as_str()));
            let seeded = names(&mut tuned.parameters.iter().map(|p| p.name.as_str()));
            if wanted != seeded {
                return Err(refuse(format!(
                    "--tune names {wanted:?}, but the tune it seeds from has {seeded:?}; the names and their order must match"
                )));
            }
            requested.parameters
        }
    };
    let parameters = surface
        .into_iter()
        .zip(&tuned.parameters)
        .map(|(parameter, result)| SpsaTuneParameter {
            initial: result.tuned,
            ..parameter
        })
        .collect();
    Ok(SpsaSeed {
        tune: SpsaTune { parameters },
        source: SpsaSeedSource {
            run_directory,
            result_sha256,
            completed_iterations: tuned.completed_iterations,
        },
    })
}
