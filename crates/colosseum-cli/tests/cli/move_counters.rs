//! Move counters of an EPD opening, the halfmove clock and the fullmove number:
//! two integers after the four EPD fields, else the `hmvc` and `fmvn` opcodes,
//! else `0 1`. The fixture logs every command, so the start positions are read
//! as the engines got them.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

/// After 1.d4 d5 2.c4 e6 3.Nc3 Nf6, with the counters as FEN fields.
const FIELDS: &str = "rnbqkb1r/ppp2ppp/4pn2/3p4/2PP4/2N5/PP2PPPP/R1BQKBNR w KQkq - 2 4";
/// After 1.e4 e5 2.Nf3 Nc6, with the counters as opcodes. The `;` and `hmvc`
/// inside the quoted operand are not operations.
const OPCODES: &str = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - \
                       id \"two knights; hmvc 9\"; hmvc 2; fmvn 3;";
/// After 1.e4, with an opcode but no counters.
const DEFAULT: &str = "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - bm e5;";

/// Four legal plies from each opening, the whole game at `--max-moves 2`.
const LINES: [(&str, &str); 3] = [
    (FIELDS, "c1g5 f8e7 e2e3 e8g8"),
    (OPCODES, "f1b5 a7a6 b5a4 g8f6"),
    (DEFAULT, "e7e5 g1f3 b8c6 f1c4"),
];

fn start_positions(log: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(" position fen "))
        .map(|(_, rest)| {
            rest.split_once(" moves ")
                .map_or(rest, |(fen, _)| fen)
                .to_owned()
        })
        .collect()
}

/// A slice writes the counters as a FEN's last two fields.
#[test]
fn a_book_slice_keeps_its_move_counters() {
    let root = tempfile::tempdir().unwrap();
    let book = root.path().join("book.epd");
    std::fs::write(&book, format!("{FIELDS}\n{OPCODES}\n{DEFAULT}\n")).unwrap();
    let shard = root.path().join("shard.epd");
    let sliced = crate::cli_command()
        .args(["book", "slice"])
        .arg(&book)
        .arg(&shard)
        .args(["--count", "3"])
        .output()
        .unwrap();
    assert!(
        sliced.status.success(),
        "{}",
        String::from_utf8_lossy(&sliced.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&shard).unwrap(),
        format!(
            "{FIELDS}\n\
             r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3\n\
             rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\n"
        )
    );
}

#[test]
fn an_epd_opening_sends_its_own_move_counters() {
    let root = tempfile::tempdir().unwrap();
    let book = root.path().join("book.epd");
    std::fs::write(&book, format!("{FIELDS}\n{OPCODES}\n{DEFAULT}\n")).unwrap();
    let script = root.path().join("script.txt");
    let lines = LINES
        .map(|(epd, moves)| {
            let start = epd.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
            format!("{start} | {moves}\n")
        })
        .concat();
    std::fs::write(&script, lines).unwrap();
    let (a_log, b_log) = (root.path().join("a.log"), root.path().join("b.log"));
    let run = root.path().join("run");
    let output = crate::cli_command()
        .args(["match", "--games", "6"])
        .arg(fixture())
        .arg(fixture())
        .arg(format!("--a-engine-arg=--script={}", script.display()))
        .arg(format!("--b-engine-arg=--script={}", script.display()))
        .args([
            "--max-moves",
            "2",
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
        .arg("--book")
        .arg(&book)
        .arg("--dir")
        .arg(&run)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["report"]["games_completed"], 6, "{report}");

    let expected = BTreeSet::from([
        FIELDS.to_owned(),
        "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3".to_owned(),
        "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1".to_owned(),
    ]);
    assert_eq!(start_positions(&a_log), expected);
    assert_eq!(start_positions(&b_log), expected);

    // The resolved configuration counts the sources of the counters.
    let resolved: Value =
        serde_json::from_slice(&std::fs::read(run.join("resolved-config.json")).unwrap()).unwrap();
    assert_eq!(
        resolved["openings"]["move_counters"],
        serde_json::json!({ "fields": 1, "opcodes": 1, "default": 1 }),
        "{}",
        resolved["openings"]
    );
}
