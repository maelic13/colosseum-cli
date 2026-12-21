//! Each side's increment reaches both engines: with unequal clocks a `go`
//! carries the opponent's real increment. The fixture logs every command it
//! receives.

use std::path::Path;

use serde_json::Value;

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn side_to_move(position: &str) -> char {
    let rest = position
        .strip_prefix("position ")
        .expect("a position command");
    let (start, moves) = match rest.split_once(" moves ") {
        Some((start, moves)) => (start, moves.split_whitespace().count()),
        None => (rest, 0),
    };
    let first = match start.strip_prefix("fen ") {
        Some(fen) => fen.split_whitespace().nth(1).expect("a FEN side field"),
        None => "w",
    };
    let white_first = first == "w";
    if white_first == (moves % 2 == 0) {
        'w'
    } else {
        'b'
    }
}

fn field(go: &str, name: &str) -> u64 {
    let mut words = go.split_whitespace();
    words.find(|word| *word == name);
    words
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("`{go}` has no {name}"))
}

/// Every `go` the engine was sent, with the colour it had.
fn searches(log: &Path) -> Vec<(char, String)> {
    let mut position = None;
    let mut searches = Vec::new();
    for line in std::fs::read_to_string(log).unwrap().lines() {
        let (_, command) = line.split_once(' ').unwrap();
        if command.starts_with("position ") {
            position = Some(side_to_move(command));
        } else if command.starts_with("go ") {
            searches.push((position.expect("a position before go"), command.to_owned()));
        }
    }
    searches
}

#[test]
fn unequal_clocks_tell_each_engine_both_sides_own_increments() {
    let root = tempfile::tempdir().unwrap();
    let (a_log, b_log) = (root.path().join("a.log"), root.path().join("b.log"));
    let output = crate::cli_command()
        .args(["match", "--games", "2"])
        .arg(fixture())
        .arg(fixture())
        .args([
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            "--a-base-ms",
            "10000",
            "--a-increment-ms",
            "100",
            "--b-base-ms",
            "11270",
            "--b-increment-ms",
            "113",
            "--max-moves",
            "4",
            "--seed",
            "7",
            "--concurrency",
            "1",
            "--placement",
            "off",
            "--json",
        ])
        .arg(format!("--a-engine-arg=--log-commands={}", a_log.display()))
        .arg(format!("--b-engine-arg=--log-commands={}", b_log.display()))
        .arg("--dir")
        .arg(root.path().join("run"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["report"]["games_completed"], 2, "{report}");

    // Engine A plays 10000+100 and B 11270+113, each with both colours.
    for (log, own, other) in [(&a_log, 100, 113), (&b_log, 113, 100)] {
        let searches = searches(log);
        let mut colours = std::collections::BTreeSet::new();
        for (colour, go) in &searches {
            colours.insert(*colour);
            let (winc, binc) = (field(go, "winc"), field(go, "binc"));
            let expected = if *colour == 'w' {
                (own, other)
            } else {
                (other, own)
            };
            assert_eq!((winc, binc), expected, "{colour} to move: `{go}`");
        }
        assert_eq!(colours.len(), 2, "both colours played: {searches:?}");
    }
}
