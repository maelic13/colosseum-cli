//! Per-game phases, the parts of a game's wall time, in the journal and in
//! `stats`. Their boundaries are unit-tested in `colosseum_engine::runner`.

use std::path::Path;

use serde_json::Value;

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

#[test]
fn a_game_journals_its_phases_and_stats_reports_every_phase() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    let output = crate::cli_command()
        .args(["match", "--games", "1"])
        .arg(fixture())
        .arg(fixture())
        .args([
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            "--max-moves",
            "4",
            "--seed",
            "7",
            "--placement",
            "off",
            // Teardown is the engines' exit, which kept engines skip between
            // games.
            "--engine-processes",
            "per-game",
            "--json",
            "--dir",
        ])
        .arg(&run)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let journal = std::fs::read_to_string(run.join("games.jsonl")).unwrap();
    let games = journal
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["game"].clone())
        .collect::<Vec<_>>();
    assert_eq!(games.len(), 1);
    let phases = &games[0]["clock"]["phases"];
    assert!(phases.is_object(), "{}", games[0]);
    let phase = |name: &str| {
        phases[name]
            .as_u64()
            .unwrap_or_else(|| panic!("{name} missing from {phases}"))
    };
    for name in ["startup_ns", "teardown_ns"] {
        phase(name);
    }
    // Play is charged plus uncharged time, exactly, and the three parts lie
    // within the uncharged time.
    let uncharged = phase("uncharged_play_ns");
    assert_eq!(
        phase("play_ns"),
        phase("charged_ns") + uncharged,
        "{phases}"
    );
    let parts =
        phase("between_searches_ns") + phase("position_write_ns") + phase("after_bestmove_ns");
    assert!(parts <= uncharged, "{phases}");

    let stats = crate::cli_command()
        .arg("stats")
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert!(stats.status.success());
    let report = &serde_json::from_slice::<Value>(&stats.stdout).unwrap()["report"];
    let phases = &report["game_phases"];
    assert_eq!(phases["games"], 1, "{report}");
    let names = phases["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|phase| phase["phase"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "startup",
            "play",
            "charged",
            "uncharged-play",
            "between-searches",
            "position-write",
            "after-bestmove",
            "teardown",
            "outside-runner"
        ]
    );
    let text = crate::cli_command()
        .arg("stats")
        .arg(&run)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("game phases over 1 game"), "{text}");
}
