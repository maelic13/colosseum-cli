//! `spsa plan`: a tune's cost and timing, offline.

use std::process::ExitCode;

use colosseum_application::{
    SpsaOverlapShape, SpsaPlanReport, SpsaRunSettings, SpsaTimingInput, plan_spsa,
    spsa_default_overlap,
};

use crate::composition::shared::{MachineOutput, print_json};
use crate::composition::spsa::{SpsaPlanCommand, spsa_iterations};
use crate::load_spsa_tune;

pub(crate) fn run_spsa_plan(command: SpsaPlanCommand, machine: bool) -> ExitCode {
    let tune = match load_spsa_tune(&command.tune) {
        Ok(tune) => tune,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let iterations = match spsa_iterations(
        command.iterations,
        command.total_games,
        command.games_per_iteration,
    ) {
        Ok(iterations) => iterations,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let settings = match SpsaRunSettings::new(iterations, command.games_per_iteration) {
        // With no overlap named, the plan is the default's for this
        // mini-match and slot count, as a tune's would be.
        Ok(settings) => settings.with_overlap(command.overlap.unwrap_or_else(|| {
            spsa_default_overlap(settings.games_per_iteration, command.concurrency)
        })),
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    let timing = match (
        command.seconds_per_game_low,
        command.seconds_per_game_high,
        command.pilot_game_seconds.is_empty(),
    ) {
        (Some(lower), Some(upper), true) => Some(SpsaTimingInput::Range {
            lower_seconds_per_game: lower,
            upper_seconds_per_game: upper,
        }),
        (None, None, false) => Some(SpsaTimingInput::PilotGames(command.pilot_game_seconds)),
        (None, None, true) => None,
        _ => {
            eprintln!(
                "configuration error: supply both --seconds-per-game-low and --seconds-per-game-high, or repeat --pilot-game-seconds"
            );
            return ExitCode::from(2);
        }
    };
    let report = match plan_spsa(
        &tune,
        settings,
        command.r_end,
        command.concurrency,
        timing,
        &command.comparison_horizons,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::from(2);
        }
    };
    if machine {
        print_json(&MachineOutput::SpsaPlan { report });
    } else {
        print_spsa_plan(&report);
    }
    ExitCode::SUCCESS
}

pub(crate) fn print_spsa_plan(report: &SpsaPlanReport) {
    println!("SPSA schedule and workload plan");
    println!("iterations: {}", report.settings.iterations);
    println!(
        "games: {} ({} games/iteration)",
        report.total_games, report.settings.games_per_iteration
    );
    println!(
        "durability: {} checkpoint publications; {} retained generations; {} schedule artifact",
        report.checkpoint_publications,
        report.checkpoint_generations_retained,
        report.schedule_artifacts
    );
    println!("{}", wall_time_line(report));
    if let Some(shape) = &report.wave_shape {
        println!(
            "waves: {} games per iteration on {} slots run as {} waves of up to {} games; the last runs {} games with {} slots idle; expected occupancy {:.0}%",
            shape.games_per_iteration,
            shape.slots,
            shape.waves_per_iteration,
            shape.games_per_wave,
            shape.games_in_last_wave,
            shape.slots_idle_in_last_wave,
            shape.expected_occupancy * 100.0
        );
        if let Some(warning) = &shape.warning {
            println!("warning: {warning}");
        }
    }
    if let Some(shape) = &report.overlap_shape {
        println!("{}", overlap_shape_line(shape));
    }
    for knob in &report.knobs {
        let first = knob
            .trajectory
            .first()
            .expect("a validated schedule has an iteration");
        let final_point = knob
            .trajectory
            .last()
            .expect("a validated schedule has an iteration");
        let hazard = knob
            .first_rounding_resolution_hazard
            .map_or_else(|| "none".into(), |iteration| iteration.to_string());
        println!(
            "{}: c {:.6}->{:.6}, a {:.6}->{:.6}, r {:.6}->{:.6}, first sub-half-unit hazard: {}",
            knob.name,
            first.c,
            final_point.c,
            first.a,
            final_point.a,
            first.r,
            final_point.r,
            hazard
        );
    }
    for comparison in &report.horizon_comparisons {
        println!(
            "comparison horizon {}: {} games, {} checkpoints",
            comparison.iterations, comparison.games, comparison.checkpoint_publications
        );
    }
    println!("interpretation: {}", report.interpretation);
}

/// What an overlap keeps in flight, and its games ahead of the oldest
/// iteration against twice the slots.
pub(super) fn overlap_shape_line(shape: &SpsaOverlapShape) -> String {
    let reach = if shape.reaches_twice_the_slots {
        format!(
            "at least twice the {} slots, so they can stay full",
            shape.slots
        )
    } else {
        format!(
            "fewer than twice the {} slots; overlap {} is the smallest that holds that many",
            shape.slots, shape.smallest_overlap_for_twice_the_slots
        )
    };
    format!(
        "overlap: {}; up to {} iterations in flight, {} games ahead of the oldest, {reach}",
        shape.overlap, shape.iterations_in_flight, shape.games_ahead
    )
}

/// The plan's wall-time estimate, in hours: from the wave model for a
/// synchronous tune, at full slots for an overlap that fills them.
pub(super) fn wall_time_line(report: &SpsaPlanReport) -> String {
    if let Some(shape) = &report.overlap_shape {
        return match &shape.wall_time {
            Some(timing) => format!(
                "estimated wall time: {:.1}..{:.1} hours ({:.0}..{:.0} seconds; {} games on {} slots kept full)",
                timing.lower_seconds / 3_600.0,
                timing.upper_seconds / 3_600.0,
                timing.lower_seconds,
                timing.upper_seconds,
                report.total_games,
                timing.slots
            ),
            None if shape.reaches_twice_the_slots => {
                "estimated wall time: unavailable (supply a seconds/game range or pilot samples)"
                    .into()
            }
            None => format!(
                "estimated wall time: unavailable (overlap {} does not hold twice the slots' games ahead, so the slots are not kept full)",
                shape.overlap
            ),
        };
    }
    match &report.wall_time {
        Some(timing) => format!(
            "estimated wall time: {:.1}..{:.1} hours ({:.0}..{:.0} seconds; {} concurrent, {} waves of up to {} games)",
            timing.lower_seconds / 3_600.0,
            timing.upper_seconds / 3_600.0,
            timing.lower_seconds,
            timing.upper_seconds,
            timing.concurrency,
            timing.total_game_waves,
            timing.concurrency
        ),
        None => {
            "estimated wall time: unavailable (supply a seconds/game range or pilot samples)".into()
        }
    }
}
