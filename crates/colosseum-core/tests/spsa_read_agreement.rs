//! `spsa read` against an independent reader on five recorded tunes.
//!
//! Each fixture holds a tune's schedule, start, scores and recorded centres,
//! with the reader's figures; `tools/spsa_read_fixtures.py` exports them. The
//! null SDs come from each reader's own random stream, so they agree within
//! sampling error only.

use colosseum_core::spsa_read::{
    MOVE_TOLERANCE, SpsaRead, SpsaReadOptions, SpsaReadRun, read, worst_move_deviation,
};
use colosseum_core::{SpsaKnob, SpsaScheduleArtifact, prepare_iteration, update_centers};
use serde_json::Value;

/// How far, in unit moves, a re-derived centre may be from the recorded one:
/// room for another platform's `powf`, whose last bit moves it about 1e-14.
const REPLAY_TOLERANCE: f64 = 1e-9;

const FIXTURES: [(&str, &str); 5] = [
    (
        "tune-1",
        include_str!("../../../tests/fixtures/spsa-read/tune-1.json"),
    ),
    (
        "tune-2",
        include_str!("../../../tests/fixtures/spsa-read/tune-2.json"),
    ),
    (
        "tune-3",
        include_str!("../../../tests/fixtures/spsa-read/tune-3.json"),
    ),
    (
        "tune-4",
        include_str!("../../../tests/fixtures/spsa-read/tune-4.json"),
    ),
    (
        "tune-5",
        include_str!("../../../tests/fixtures/spsa-read/tune-5.json"),
    ),
];

/// Our null SDs, since the start and over the window, for each tune's two
/// reads: 40 re-draws from seed 1.
const CLI_NULL_SDS: [(&str, [[f64; 2]; 2]); 5] = [
    (
        "tune-1",
        [
            [5.441398844242583, 2.9314820128333414],
            [5.6050223876798855, 3.2138075567885482],
        ],
    ),
    (
        "tune-2",
        [
            [5.017512897685374, 2.8067483375947595],
            [3.936922678610024, 3.6006432777145565],
        ],
    ),
    (
        "tune-3",
        [
            [3.054455130872456, 1.6420776416172091],
            [2.6215417447907785, 1.942528175851933],
        ],
    ),
    (
        "tune-4",
        [
            [9.867457127438808, 5.054088887772805],
            [8.941722180798843, 5.6422617338406305],
        ],
    ),
    (
        "tune-5",
        [
            [8.680289488808455, 4.63475479935731],
            [7.700203563310394, 4.643698715088148],
        ],
    ),
];

/// Three standard errors of the difference of two independent null SDs, each
/// with a relative standard error of `1 / sqrt(2 x 39)` at 40 re-draws.
const NULL_SD_TOLERANCE: f64 = 0.481;

struct Fixture {
    names: Vec<String>,
    knobs: Vec<SpsaKnob>,
    artifact: SpsaScheduleArtifact,
    games: u32,
    centres: Vec<Vec<f64>>,
    scores: Vec<i32>,
    reference: Value,
}

fn fixture(text: &str) -> Fixture {
    let value: Value = serde_json::from_str(text).unwrap();
    let artifact: SpsaScheduleArtifact = serde_json::from_value(value["schedule"].clone()).unwrap();
    let knobs = artifact
        .knobs
        .iter()
        .map(|knob| knob.knob().unwrap())
        .collect::<Vec<_>>();
    let scores = value["scores"]
        .as_array()
        .unwrap()
        .iter()
        .map(|score| i32::try_from(score.as_i64().unwrap()).unwrap())
        .collect::<Vec<_>>();
    // The runner's own update, from the start, over every score.
    let mut centres = vec![
        value["start"]
            .as_array()
            .unwrap()
            .iter()
            .map(|centre| centre.as_f64().unwrap())
            .collect::<Vec<_>>(),
    ];
    for (k, score) in scores.iter().enumerate() {
        let prepared = prepare_iteration(
            artifact.schedule,
            artifact.perturbations.master_seed,
            k as u32,
            centres.last().unwrap(),
            &knobs,
        )
        .unwrap();
        let next = update_centers(centres.last().unwrap(), &knobs, &prepared, *score).unwrap();
        centres.push(next);
    }
    let mut worst = 0.0_f64;
    for (iteration, recorded) in value["recorded_centres"].as_object().unwrap() {
        let k: usize = iteration.parse().unwrap();
        let recorded = recorded
            .as_array()
            .unwrap()
            .iter()
            .map(|centre| centre.as_f64().unwrap())
            .collect::<Vec<_>>();
        if k == 0 {
            assert_eq!(recorded, centres[0]);
            continue;
        }
        let deviation = worst_move_deviation(
            artifact.schedule,
            &knobs,
            u32::try_from(k - 1).unwrap(),
            &centres[k],
            &recorded,
        )
        .unwrap();
        worst = worst.max(deviation);
    }
    assert!(
        worst <= REPLAY_TOLERANCE,
        "the runner's update does not reproduce the recorded centres: {worst:e} of a unit move (tolerance {REPLAY_TOLERANCE:e}; the CLI's own check allows {MOVE_TOLERANCE:e})"
    );
    Fixture {
        names: artifact
            .knobs
            .iter()
            .map(|knob| knob.name.clone())
            .collect(),
        knobs,
        games: u32::try_from(value["games_per_iteration"].as_u64().unwrap()).unwrap(),
        artifact,
        centres,
        scores,
        reference: value["reference"].clone(),
    }
}

fn read_window(fixture: &Fixture, window: &Value) -> SpsaRead {
    let run = SpsaReadRun {
        names: &fixture.names,
        knobs: &fixture.knobs,
        schedule: fixture.artifact.schedule,
        master_seed: fixture.artifact.perturbations.master_seed,
        games_per_iteration: fixture.games,
        overlap: 0,
        centres: &fixture.centres,
        scores: &fixture.scores,
    };
    let bound = |index: usize| u32::try_from(window[index].as_u64().unwrap()).unwrap();
    read(
        &run,
        SpsaReadOptions {
            from: Some(bound(0)),
            to: Some(bound(1)),
            ..SpsaReadOptions::default()
        },
    )
    .unwrap()
}

/// `ours` rounds to the reference's figure at `places` decimals.
#[track_caller]
fn agrees(label: &str, ours: f64, reference: &Value, places: i32) {
    let reference = reference
        .as_f64()
        .unwrap_or_else(|| panic!("{label}: {reference}"));
    let half_unit = 0.5 * 10f64.powi(-places);
    assert!(
        (ours - reference).abs() <= half_unit * (1.0 + 1e-9),
        "{label}: {ours} does not round to the reference's {reference} at {places} places"
    );
}

#[test]
fn five_recorded_tunes_read_as_the_reference_reads_them() {
    for ((name, text), (committed_name, null_sds)) in FIXTURES.into_iter().zip(CLI_NULL_SDS) {
        assert_eq!(name, committed_name);
        let fixture = fixture(text);
        let reads = fixture.reference["reads"].as_array().unwrap();
        for (expected, null_sds) in reads.iter().zip(null_sds) {
            let ours = read_window(&fixture, &expected["window"]);
            let at = |field: &str| format!("{name} {}: {field}", expected["window"]);
            agrees(&at("max |z|"), ours.max_abs_z, &expected["max_abs_z"], 4);
            agrees(&at("excess"), ours.excess, &expected["excess"], 3);
            agrees(
                &at("excess SD"),
                ours.excess_in_sd,
                &expected["excess_sd"],
                3,
            );
            agrees(
                &at("SE"),
                ours.coordinate_se_elo,
                &expected["coordinate_se_elo"],
                3,
            );
            agrees(
                &at("gain since 0"),
                ours.gain.since_start.elo,
                &expected["gain_since_start"],
                2,
            );
            agrees(
                &at("gain in the window"),
                ours.gain.window.elo,
                &expected["gain_window"],
                2,
            );
            let gain = &ours.gain;
            let reference = expected["gain_since_start_null_sd"].as_f64().unwrap();
            assert!(
                (gain.since_start.null_sd - reference).abs() <= NULL_SD_TOLERANCE * reference,
                "{}: {} against {reference}",
                at("null SD"),
                gain.since_start.null_sd
            );
            for (ours, committed) in [gain.since_start.null_sd, gain.window.null_sd]
                .into_iter()
                .zip(null_sds)
            {
                assert!(
                    (ours - committed).abs() < 1e-9,
                    "{}: {ours}, committed {committed}",
                    at("null SD")
                );
            }
            // The read gives figures and no verdict; the reference's lines
            // applied to them give the reference's verdicts.
            let line = expected["familywise_line"].as_f64().unwrap();
            let over = ours
                .coordinates
                .iter()
                .filter(|coordinate| coordinate.z.abs() >= line)
                .map(|coordinate| coordinate.name.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::json!(over),
                expected["over_line"],
                "{}",
                at("over the line")
            );
            let excess_line = 2.0 * (2.0 * ours.coordinate_count as f64).sqrt();
            assert_eq!(
                !over.is_empty() || ours.excess >= excess_line,
                expected["live"],
                "{}",
                at("live")
            );
            let rails = ours
                .coordinates
                .iter()
                .filter(|coordinate| {
                    coordinate.distance_to_bound <= coordinate.perturbation
                        && coordinate.outward_z >= line
                })
                .map(|coordinate| coordinate.name.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::json!(rails),
                expected["rails"],
                "{}",
                at("rails")
            );
            let coordinates = expected["coordinates"].as_array().unwrap();
            assert_eq!(coordinates.len(), ours.coordinates.len());
            for (mine, theirs) in ours.coordinates.iter().zip(coordinates) {
                let label = |field: &str| at(&format!("{} {field}", mine.name));
                assert_eq!(mine.name, theirs["name"]);
                agrees(&label("z"), mine.z, &theirs["z"], 4);
                agrees(
                    &label("Elo"),
                    mine.elo_across_perturbation,
                    &theirs["elo_across_perturbation"],
                    3,
                );
                assert_eq!(mine.value, theirs["theta"], "{}", label("value"));
                agrees(
                    &label("clamp share"),
                    mine.clamp_share,
                    &theirs["arm_clamped_share"],
                    5,
                );
            }
        }
    }
}
