//! Game identity in a run's PGN: each command writes the pair, the opening and
//! the sample class of its games, so a replay reads them instead of guessing.
//! How a replay uses those tags is unit-tested in `stats_replay`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn cli() -> Command {
    crate::cli_command()
}

fn engine() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_colosseum-cli"))
}

/// Answers every search with `e2e4`, legal only in the initial position. It
/// loses to the stub, except where the stub has to move first in the second
/// opening of `mixed_book`. The mixed scores give an SPRT the variance it needs
/// to reach a boundary.
fn one_move_engine() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn replay(target: &Path) -> Value {
    let output = cli()
        .arg("stats")
        .arg(target)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stats {} failed: {}",
        target.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    json(&output)["report"].clone()
}

fn assert_replays_agree(run: &Path) -> Value {
    let directory = replay(run);
    let pgn = replay(&run.join("games.pgn"));
    assert_eq!(directory["authority"], "structured-run-store");
    assert_eq!(pgn["authority"], "pgn-export");
    for field in ["games", "complete_pairs", "unpaired_games", "pentanomial"] {
        assert_eq!(
            directory[field], pgn[field],
            "{field} differs between the checkpoint and its own PGN"
        );
    }
    directory
}

/// Two openings, with White and with Black to move. The stub wins both games of
/// the first pair. In the second opening neither engine's first move is legal,
/// so the side to move loses and the pair is split.
fn mixed_book(root: &Path) -> PathBuf {
    let book = root.join("openings.epd");
    std::fs::write(
        &book,
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\n\
         rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\n",
    )
    .unwrap();
    book
}

fn three_opening_book(root: &Path) -> PathBuf {
    let book = root.join("three.epd");
    std::fs::write(
        &book,
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\n\
         rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\n\
         rnbqkbnr/pppp1ppp/8/4p3/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2\n",
    )
    .unwrap();
    book
}

/// Each encounter is a pair and has its own opening, so the PGN must name that
/// opening and its index in the tournament's book. Other encounter lengths are
/// unit-tested in `tournament_driver`.
#[test]
fn a_tournament_replays_from_its_pgn_with_each_encounters_own_opening() {
    let root = tempfile::tempdir().unwrap();
    let book = three_opening_book(root.path());
    let run = root.path().join("run");
    let played = cli()
        .args(["tournament", "run"])
        .args(["--engine".as_ref(), engine().as_os_str()])
        .args(["--engine".as_ref(), engine().as_os_str()])
        .args(["--engine".as_ref(), engine().as_os_str()])
        .args([
            // Unlabelled, all three would be `colosseum-cli` in the PGN.
            "--label",
            "Alpha",
            "--label",
            "Beta",
            "--label",
            "Gamma",
            "--games-per-pair",
            "2",
            "--engine-arg=__uci-stub",
            "--movetime-ms",
            "5000",
            "--max-moves",
            "4",
            "--max-engine-faults",
            "999",
            "--book",
        ])
        .arg(&book)
        .arg("--dir")
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        played.status.success(),
        "{}",
        String::from_utf8_lossy(&played.stderr)
    );

    let directory = assert_replays_agree(&run);
    assert_eq!(directory["complete_pairs"], 3, "{directory}");

    let pgn = std::fs::read_to_string(run.join("games.pgn")).unwrap();
    let written = pgn
        .lines()
        .filter_map(|line| line.strip_prefix("[OpeningIndex \""))
        .filter_map(|rest| rest.strip_suffix("\"]"))
        .collect::<Vec<_>>();
    // Three encounters of two games each, in encounter order.
    assert_eq!(written, ["0", "0", "1", "1", "2", "2"], "{pgn}");

    // Each index has its own label, as in the result file.
    let result: Value =
        serde_json::from_slice(&std::fs::read(run.join("result.json")).unwrap()).unwrap();
    for game in result["games"].as_array().unwrap() {
        let index = game["opening"]["book_index"].as_u64().unwrap();
        let label = game["opening"]["label"].as_str().unwrap();
        assert!(
            pgn.contains(&format!(
                "[OpeningIndex \"{index}\"]\n[OpeningLabel \"{label}\"]"
            )),
            "opening {index} is not written beside its label"
        );
    }
}

/// The PGN keeps every game with its sample class, and its replay gives the
/// checkpoint's official sample. Whether a pair is still in flight at the
/// boundary depends on scheduling, so the test does not require one.
#[test]
fn a_boundary_crossing_sprt_reports_its_official_sample_from_its_pgn() {
    let root = tempfile::tempdir().unwrap();
    let book = mixed_book(root.path());
    let run = root.path().join("run");
    let played = cli()
        .arg("sprt")
        .arg(engine())
        .arg(one_move_engine())
        .args([
            "--max-pairs",
            "200",
            "--model",
            "normalized",
            // The stub is about 250 normalized Elo stronger, so these wide
            // bounds are crossed within about seven pairs.
            "--elo0",
            "0",
            "--elo1",
            "100",
            "--alpha",
            "0.2",
            "--beta",
            "0.2",
            "--a-engine-arg=__uci-stub",
            "--a-movetime-ms",
            "5000",
            "--b-movetime-ms",
            "5000",
            "--max-engine-faults",
            "99999",
            "--max-time-losses",
            "99999",
            "--concurrency",
            "2",
            "--book-wrap",
            "--book",
        ])
        .arg(&book)
        .arg("--dir")
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        played.status.success(),
        "{}",
        String::from_utf8_lossy(&played.stderr)
    );
    let report = &json(&played)["report"];
    assert_eq!(report["status"], "h1", "{report}");
    let official = report["schedule"]["official_pairs"]
        .as_array()
        .unwrap()
        .len();
    let post_terminal = report["schedule"]["post_terminal_pairs"]
        .as_array()
        .map_or(0, Vec::len);

    let pgn_text = std::fs::read_to_string(run.join("games.pgn")).unwrap();
    assert_eq!(
        pgn_text.matches("[ColosseumSample \"official\"]").count(),
        official * 2
    );
    assert_eq!(
        pgn_text
            .matches("[ColosseumSample \"post-terminal\"]")
            .count(),
        post_terminal * 2
    );

    let directory = assert_replays_agree(&run);
    assert_eq!(directory["complete_pairs"], official as u64);
}

fn spsa_tune(root: &Path) -> PathBuf {
    let path = root.join("tune.toml");
    std::fs::write(
        &path,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    path
}

/// Every game names its iteration and whether that iteration counted.
#[test]
fn spsa_games_name_their_iteration_and_sample_class() {
    let root = tempfile::tempdir().unwrap();
    let tune = spsa_tune(root.path());

    let committed = root.path().join("committed");
    let played = cli()
        .arg("spsa")
        .arg(engine())
        .arg("--engine-arg=__uci-stub")
        .arg("--tune")
        .arg(&tune)
        .args([
            "--r-end",
            "0.002",
            "--iterations",
            "2",
            "--games-per-iteration",
            "2",
            "--depth",
            "1",
            "--seed",
            "7",
            // Instant synthetic games: only the tags are tested.
            "--__synthetic-games",
            "--dir",
        ])
        .arg(&committed)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        played.status.success(),
        "{}",
        String::from_utf8_lossy(&played.stderr)
    );
    let pgn = std::fs::read_to_string(committed.join("games.pgn")).unwrap();
    assert_eq!(pgn.matches("[ColosseumSample \"official\"]").count(), 4);
    assert_eq!(pgn.matches("[ColosseumSpsaIteration \"0\"]").count(), 2);
    assert_eq!(pgn.matches("[ColosseumSpsaIteration \"1\"]").count(), 2);
    assert_eq!(replay(&committed.join("games.pgn"))["complete_pairs"], 2);

    // With no fault allowed one engine fault invalidates the iteration, and its
    // games are kept and marked.
    let invalid = root.path().join("invalid");
    let refused = cli()
        .arg("spsa")
        .arg(one_move_engine())
        .arg("--tune")
        .arg(&tune)
        .args([
            "--r-end",
            "0.002",
            "--iterations",
            "1",
            "--games-per-iteration",
            "2",
            "--depth",
            "1",
            "--max-engine-faults",
            "0",
            "--seed",
            "7",
            "--dir",
        ])
        .arg(&invalid)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(json(&refused)["report"]["driver"]["status"], "invalid");
    let pgn = std::fs::read_to_string(invalid.join("games.pgn")).unwrap();
    assert_eq!(pgn.matches("[ColosseumSample \"invalid\"]").count(), 2);
    assert!(!pgn.contains("[ColosseumSample \"official\"]"));
}
