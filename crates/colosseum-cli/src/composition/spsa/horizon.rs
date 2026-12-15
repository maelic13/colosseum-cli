//! A tune's horizon and estimator: from the command line, or stored with a run to resume.

use std::fs;
use std::path::Path;

use colosseum_application::{DEFAULT_SPSA_ITERATIONS, SpsaEstimatorPolicy, SpsaRunSettings};
use serde_json::Value;

use crate::OfficialSample;

pub(crate) fn read_stored_spsa_inputs(
    root: &Path,
) -> Result<(SpsaRunSettings, f64, Option<u32>), String> {
    let path = root.join("resolved-config.json");
    let bytes = fs::read(&path).map_err(|error| {
        format!(
            "cannot read stored configuration {}: {error}",
            path.display()
        )
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "cannot parse stored configuration {}: {error}",
            path.display()
        )
    })?;
    if value.get("command").and_then(Value::as_str) != Some("spsa") {
        return Err(format!(
            "stored configuration {} is not an SPSA run",
            path.display()
        ));
    }
    let iterations = value
        .pointer("/settings/iterations")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| "stored SPSA iteration horizon is missing or invalid".to_owned())?;
    let games_per_iteration = value
        .pointer("/settings/games_per_iteration")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| "stored SPSA mini-match size is missing or invalid".to_owned())?;
    let r_end = value
        .get("r_end")
        .and_then(Value::as_f64)
        .ok_or_else(|| "stored SPSA r_end is missing or invalid".to_owned())?;
    // An absent or null percent is the default final-centre estimator.
    let final_window_percent = match value.get("final_window_percent") {
        None | Some(Value::Null) => None,
        Some(stored) => Some(
            stored
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| (1..=100).contains(value))
                .ok_or_else(|| "stored SPSA final-window percent is invalid".to_owned())?,
        ),
    };
    // An absent overlap is the synchronous tune: overlap 0 is never written.
    let overlap = match value.pointer("/settings/overlap") {
        None => 0,
        Some(stored) => stored
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| "stored SPSA overlap is invalid".to_owned())?,
    };
    let settings = SpsaRunSettings::new(iterations, games_per_iteration)
        .map_err(|error| error.to_string())?
        .with_overlap(overlap);
    Ok((settings, r_end, final_window_percent))
}

pub(crate) fn spsa_official_sample(iterations: u64, settings: SpsaRunSettings) -> OfficialSample {
    let pairs = iterations * u64::from(settings.pairs_per_iteration());
    OfficialSample {
        committed_units: iterations,
        scored_games: pairs * 2,
        completed_pairs: pairs,
        pentanomial: [0; 5],
        unpaired_games: 0,
    }
}

/// The iteration count of a tune: given directly, derived from a budget in
/// games, or the default horizon.
///
/// A budget in games survives a change of mini-match size: `--total-games
/// 168000` is 5,250 iterations of 32 games or 4,000 of 42. A budget the
/// mini-match does not divide is refused rather than rounded, naming the
/// nearest budgets that it does divide.
pub(crate) fn spsa_iterations(
    iterations: Option<u32>,
    total_games: Option<u64>,
    games_per_iteration: u32,
) -> Result<u32, String> {
    let Some(total) = total_games else {
        return Ok(iterations.unwrap_or(DEFAULT_SPSA_ITERATIONS));
    };
    let size = u64::from(games_per_iteration.max(1));
    if total % size != 0 {
        let lower = total / size * size;
        let upper = lower + size;
        let nearest = if lower == 0 {
            format!("{upper} (1 iteration)")
        } else {
            format!(
                "{lower} ({} iterations) or {upper} ({} iterations)",
                lower / size,
                upper / size
            )
        };
        return Err(format!(
            "--total-games {total} is not a multiple of {games_per_iteration} games per iteration; the nearest budgets are {nearest}"
        ));
    }
    u32::try_from(total / size)
        .map_err(|_| format!("--total-games {total} gives more iterations than a tune can hold"))
}

/// An absent percent means the default: the final completed centre vector.
pub(crate) fn spsa_estimator_policy(final_window_percent: Option<u32>) -> SpsaEstimatorPolicy {
    match final_window_percent {
        Some(percent) => SpsaEstimatorPolicy::TailWindowMean { percent },
        None => SpsaEstimatorPolicy::FinalCenter,
    }
}

pub(crate) fn describe_spsa_estimator(final_window_percent: Option<u32>) -> String {
    match final_window_percent {
        Some(percent) => format!("mean of the final {percent}% window"),
        None => "final centre vector".to_owned(),
    }
}
