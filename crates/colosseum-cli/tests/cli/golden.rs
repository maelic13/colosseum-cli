//! Golden outputs that a change to how the CLI is put together must leave
//! unchanged: each game-playing command's dry run — its resolved
//! configuration, the configuration's hash, what it prints and its exit code
//! — and each driver's run directory, reduced to what depends neither on time
//! nor on the host.
//!
//! The configuration hash holds the absolute paths of the temporary
//! directory, so a golden file keeps the configuration with those paths
//! replaced, and the test checks that the hash is the SHA-256 of the
//! configuration's canonical bytes: together they pin the hash for any
//! directory. A run directory keeps every file it writes, with times,
//! durations, byte offsets and hashes of time-bearing bytes removed.
//!
//! After an intended change, `COLOSSEUM_BLESS=1 cargo test -p colosseum-cli
//! --test cli golden` rewrites `tests/cli/golden/`; the diff is the review.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn cli_path() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-cli"))
}

fn fixture_path() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

const FIXTURE: &str = "<fixture>";
const CLI: &str = "<cli>";

const BOOK: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -\n\
rnbqkb1r/pppppppp/5n2/8/8/5N2/PPPPPPPP/RNBQKB1R w KQkq -\n\
rnbqkbnr/pppp1ppp/8/4p3/8/8/PPPPPPPP/RNBQKBNR w KQkq -\n";

/// Moves for the fixture engine from each book position: White mates, a
/// quiet game the move limit ends, Black mates. Both engines play the same
/// script, so every game is legal and its result follows from its opening
/// and colours.
const SCRIPT: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - | e2e4 e7e5 f1c4 b8c6 d1h5 g8f6 h5f7
rnbqkb1r/pppppppp/5n2/8/8/5N2/PPPPPPPP/RNBQKB1R w KQkq - | e2e3 e7e6 d2d4 d7d5 c2c4 c7c6 b1c3 b8d7 f1d3 f8d6 e1g1 e8g8 a2a3 a7a6
rnbqkbnr/pppp1ppp/8/4p3/8/8/PPPPPPPP/RNBQKBNR w KQkq - | f2f3 b8c6 g2g4 d8h4
";

const TUNE: &str =
    "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n";

/// A temporary directory laid out the same way for every case: a book, a
/// tune, a subdirectory with run files, and three files standing in for
/// engines a dry run never starts (two of them byte-identical, as
/// `calibrate` requires).
struct Root {
    dir: tempfile::TempDir,
    replacements: Vec<(String, &'static str)>,
}

impl Root {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("book.epd"), BOOK).unwrap();
        std::fs::write(path.join("tune.toml"), TUNE).unwrap();
        std::fs::write(path.join("script.txt"), SCRIPT).unwrap();
        std::fs::write(path.join("cand"), "not an engine\n").unwrap();
        std::fs::write(path.join("twin"), "not an engine\n").unwrap();
        std::fs::write(path.join("base"), "another stand-in\n").unwrap();
        std::fs::create_dir(path.join("sub")).unwrap();
        std::fs::write(
            path.join("sub").join("common.toml"),
            "[options]\ngames = 10\na-movetime-ms = 50\nb-movetime-ms = 50\nseed = 7\n\
             book = \"../book.epd\"\na-cwd = \".\"\n",
        )
        .unwrap();
        std::fs::write(
            path.join("sub").join("gate.toml"),
            "extend = \"common.toml\"\ncommand = [\"match\"]\n\
             positionals = [\"../cand\", \"../base\"]\n",
        )
        .unwrap();
        let mut replacements = Vec::new();
        for (target, placeholder) in [
            (path.to_path_buf(), "<root>"),
            (fixture_path().to_path_buf(), FIXTURE),
            (cli_path().to_path_buf(), CLI),
        ] {
            let canonical = dunce::canonicalize(&target).unwrap();
            for form in [target, canonical] {
                let native = form.to_string_lossy().into_owned();
                replacements.push((native.replace('\\', "/"), placeholder));
                replacements.push((native, placeholder));
            }
        }
        // Longest first: on macOS the canonical temporary directory is the
        // raw one behind `/private`.
        replacements.sort_by_key(|replacement| std::cmp::Reverse(replacement.0.len()));
        replacements.dedup();
        Self { dir, replacements }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn run(&self, args: &[String]) -> Output {
        Command::new(cli_path())
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap()
    }

    /// The temporary directory and the binaries named by placeholders, with
    /// `/` as the separator after them, so one golden file serves every
    /// platform.
    fn text(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (from, to) in &self.replacements {
            text = text.replace(from.as_str(), to);
        }
        text.lines()
            .map(|line| {
                if line.contains("<root>") || line.contains(FIXTURE) || line.contains(CLI) {
                    line.replace('\\', "/")
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A command line written as one string (no argument holds a space), with
/// the placeholders standing for the binaries.
fn args(line: &str) -> Vec<String> {
    line.split_whitespace()
        .map(|part| match part {
            FIXTURE => fixture_path().to_string_lossy().into_owned(),
            CLI => cli_path().to_string_lossy().into_owned(),
            other => other.to_owned(),
        })
        .collect()
}

/// What to remove from a value before it is compared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scrub {
    /// Paths only: a dry run depends on nothing else.
    Paths,
    /// Paths, times, durations, byte offsets, hashes over bytes that carry
    /// times, and the host.
    Run,
}

/// Keys whose values are times, durations, positions in time-bearing files
/// or descriptions of the host.
const VOLATILE_KEYS: &[&str] = &[
    "clock",
    "ended_unix_us",
    "started_unix_us",
    "started_unix_ms",
    "updated_unix_ms",
    "elapsed_seconds",
    "run_elapsed_seconds",
    "offset",
    "pgn_offset",
    "pgn",
    "implied_nps",
    "harness_overhead_ms",
    "host",
    "host_load",
    "product_version",
];

/// Keys present only sometimes, left out: a speed once a move took measurable
/// time, the engine process's own figures, read on x86-64 Windows only, the
/// searches a busy host held up, counted only when there were any, a
/// game's host load, present once a sampling interval closed during it, and
/// the commit the CLI was built from, present when the build could read it.
const OPTIONAL_KEYS: &[&str] = &[
    "nodes_per_second",
    "outside_share_max",
    "held_ns",
    "kernel_ns",
    "page_faults",
    "held_over_10ms",
    "held_over_25ms",
    "product_revision",
    "product_dirty",
];

/// Progress fields whose values are rates or forecasts.
const VOLATILE_FIELDS: &[&str] = &["rate", "time remaining", "time to stop"];

fn scrub_value(root: &Root, value: &Value, scrub: Scrub) -> Value {
    match value {
        Value::String(text) => Value::String(scrub_text(root, text, scrub)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_value(root, item, scrub))
                .collect(),
        ),
        Value::Object(map) => {
            let volatile_field = map
                .get("label")
                .and_then(Value::as_str)
                .is_some_and(|label| VOLATILE_FIELDS.contains(&label));
            let mut scrubbed = Map::new();
            for (key, value) in map {
                if scrub == Scrub::Run && OPTIONAL_KEYS.contains(&key.as_str()) {
                    continue;
                }
                let volatile = scrub == Scrub::Run
                    && (VOLATILE_KEYS.contains(&key.as_str())
                        || key.contains("sha256")
                        || key.ends_with("_ns")
                        || (volatile_field && key == "value"));
                let value = if volatile {
                    Value::String("<volatile>".into())
                } else if scrub == Scrub::Paths && key == "config_sha256" {
                    Value::String("<sha256 of resolved_configuration>".into())
                } else {
                    scrub_value(root, value, scrub)
                };
                scrubbed.insert(key.clone(), value);
            }
            Value::Object(scrubbed)
        }
        Value::Number(number) => match number.as_f64() {
            // Ten significant digits: the platforms' maths libraries may
            // disagree in the last bits, never in the figure.
            Some(float) if !number.is_i64() && !number.is_u64() => {
                let rounded: f64 = format!("{float:.9e}").parse().unwrap();
                json!(rounded)
            }
            _ => value.clone(),
        },
        Value::Bool(_) | Value::Null => value.clone(),
    }
}

fn scrub_text(root: &Root, text: &str, scrub: Scrub) -> String {
    let text = root.text(text);
    match scrub {
        Scrub::Paths => text,
        Scrub::Run => scrub_hashes(&scrub_csv(&scrub_times(&scrub_stamps(&text)))),
    }
}

/// A SHA-256 quoted in text: in a run it covers paths or times.
fn scrub_hashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for character in text.chars().chain(std::iter::once(' ')) {
        if character.is_ascii_hexdigit() && !character.is_ascii_uppercase() {
            run.push(character);
            continue;
        }
        if run.len() == 64 {
            out.push_str("<sha256>");
        } else {
            out.push_str(&run);
        }
        run.clear();
        out.push(character);
    }
    out.pop();
    out
}

/// `20261122-143624-000`, the time an incident file is named after.
fn scrub_stamps(text: &str) -> String {
    let bytes = text.as_bytes();
    let shape = b"dddddddd-dddddd-ddd";
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let matches = bytes.len() - index >= shape.len()
            && shape.iter().enumerate().all(|(offset, expected)| {
                let byte = bytes[index + offset];
                if *expected == b'd' {
                    byte.is_ascii_digit()
                } else {
                    byte == *expected
                }
            });
        if matches {
            out.push_str("<stamp>");
            index += shape.len();
        } else {
            let character = text[index..].chars().next().unwrap();
            out.push(character);
            index += character.len_utf8();
        }
    }
    out
}

/// Timing in text: a move's search time, harness overhead and clock left in
/// its PGN comment (`t=3ms`, `h=-1ms`, `c=2997ms`), a mean time per move, a speed (shown only
/// once a move took measurable time) and the harness-overhead line.
fn scrub_times(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.split('\n') {
        if line.contains("harness overhead") {
            continue;
        }
        let mut line = line.to_owned();
        for field in ["t=", "h=", "c="] {
            let mut from = 0;
            while let Some(found) = line[from..].find(field) {
                let start = from + found + field.len();
                let sign = usize::from(line[start..].starts_with('-'));
                let digits = line[start + sign..]
                    .find(|character: char| !character.is_ascii_digit())
                    .unwrap_or(line.len() - start - sign);
                if digits > 0 && line[start + sign + digits..].starts_with("ms") {
                    line.replace_range(start..start + sign + digits, "<n>");
                }
                from = start;
            }
        }
        if let Some(at) = line.find(" ms per move") {
            let begin = line[..at]
                .rfind(|character: char| !(character.is_ascii_digit() || character == '.'))
                .map_or(0, |space| space + 1);
            line.replace_range(begin..at, "<n>");
        }
        if let Some(at) = line.find("M nodes per second") {
            let begin = line[..at].rfind("; ").unwrap_or(at);
            line.replace_range(begin..at + "M nodes per second".len(), "");
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// PGN with each game's moves on one line: they are wrapped by width, and a
/// search time of one more digit moves every break after it.
fn unwrap_movetext(pgn: &str) -> String {
    let mut out = String::with_capacity(pgn.len());
    let mut in_moves = false;
    for line in pgn.lines() {
        let moves = !line.is_empty() && !line.starts_with('[');
        if !out.is_empty() {
            out.push(if in_moves && moves { ' ' } else { '\n' });
        }
        out.push_str(line);
        in_moves = moves;
    }
    out
}

/// A CSV table with its speed column emptied: present only once a move took
/// measurable time.
fn scrub_csv(text: &str) -> String {
    let mut rows = text.split('\n');
    let Some(header) = rows.next() else {
        return text.to_owned();
    };
    let Some(column) = header.split(',').position(|name| name == "AvgNps") else {
        return text.to_owned();
    };
    std::iter::once(header.to_owned())
        .chain(rows.map(|row| {
            row.split(',')
                .enumerate()
                .map(|(index, cell)| if index == column { "" } else { cell })
                .collect::<Vec<_>>()
                .join(",")
        }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Standard error without the progress blocks, which depend on timing.
fn stderr_lines(root: &Root, output: &Output, scrub: Scrub) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| {
            !(line.starts_with("progress [")
                || line.starts_with("  ")
                || (!line.is_empty() && line.chars().all(|character| character == '-')))
        })
        .map(|line| scrub_text(root, line, scrub))
        .collect()
}

fn stdout_value(root: &Root, output: &Output, scrub: Scrub) -> Value {
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(value) => scrub_value(root, &value, scrub),
        Err(_) => Value::String(scrub_text(
            root,
            &String::from_utf8_lossy(&output.stdout),
            scrub,
        )),
    }
}

fn case_document(
    root: &Root,
    args: &[String],
    output: &Output,
    scrub: Scrub,
) -> Map<String, Value> {
    let mut document = Map::new();
    document.insert(
        "args".into(),
        Value::Array(
            args.iter()
                .map(|arg| Value::String(root.text(arg)))
                .collect(),
        ),
    );
    document.insert("exit".into(), json!(output.status.code()));
    document.insert("stdout".into(), stdout_value(root, output, scrub));
    document.insert("stderr".into(), json!(stderr_lines(root, output, scrub)));
    document
}

/// Every file of a run directory, by its path inside it: JSON parsed and
/// scrubbed, JSON lines likewise with the timing-dependent progress events
/// left out, text scrubbed, and the incident files by name only (they hold
/// engine logs).
fn run_directory(root: &Root, run: &Path) -> Value {
    let mut files = Vec::new();
    collect_files(run, run, &mut files);
    files.sort();
    let mut tree = Map::new();
    for relative in files {
        let path = run.join(&relative);
        let name = scrub_stamps(&relative);
        let content = if name.starts_with("failed-games/") || name.starts_with("logs/") {
            Value::String("<incident>".into())
        } else if name.ends_with(".sha256") {
            // The hash of a configuration that holds the temporary paths.
            Value::String("<sha256>".into())
        } else if name.ends_with(".jsonl") || name == "run.log" {
            Value::Array(
                std::fs::read_to_string(&path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .filter(|line| line["event"] != "progress")
                    .map(|line| scrub_value(root, &line, Scrub::Run))
                    .collect(),
            )
        } else if name.ends_with(".json") {
            let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            scrub_value(root, &value, Scrub::Run)
        } else {
            let mut text = std::fs::read_to_string(&path).unwrap();
            if name.ends_with(".pgn") {
                text = unwrap_movetext(&text);
            }
            Value::String(scrub_text(root, &text, Scrub::Run))
        };
        tree.insert(name, content);
    }
    Value::Object(tree)
}

fn collect_files(base: &Path, directory: &Path, files: &mut Vec<String>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_files(base, &path, files);
        } else {
            let relative = path.strip_prefix(base).unwrap();
            let parts = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            files.push(parts.join("/"));
        }
    }
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("cli")
        .join("golden")
}

/// Compare a document with its golden file, or write it when blessing.
/// Returns a description of the difference, if there is one.
fn check(kind: &str, name: &str, document: &Value) -> Option<String> {
    let mut actual = serde_json::to_string_pretty(document).unwrap();
    actual.push('\n');
    let golden = golden_dir().join(kind).join(format!("{name}.json"));
    if std::env::var_os("COLOSSEUM_BLESS").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::write(&golden, &actual).unwrap();
        return None;
    }
    let expected = std::fs::read_to_string(&golden)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    if expected == actual {
        return None;
    }
    let written = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("golden")
        .join(kind)
        .join(format!("{name}.json"));
    std::fs::create_dir_all(written.parent().unwrap()).unwrap();
    std::fs::write(&written, &actual).unwrap();
    let line = expected
        .lines()
        .zip(actual.lines())
        .position(|(expected, actual)| expected != actual)
        .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
    let mut message = String::new();
    let _ = write!(
        message,
        "{kind}/{name}: differs from {} at line {}; the output is in {}",
        golden.display(),
        line + 1,
        written.display()
    );
    Some(message)
}

fn report(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "golden outputs changed (bless with COLOSSEUM_BLESS=1 if intended):\n{}",
        failures.join("\n")
    );
}

/// Dry runs: the resolved configuration, its hash, what is printed and the
/// exit code, each case in a fresh root.
fn dry_runs(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (name, line) in cases {
        let root = Root::new();
        let args = args(line);
        let output = root.run(&args);
        if let Ok(value) = serde_json::from_slice::<Value>(&output.stdout)
            && let Some(hash) = value["config_sha256"].as_str()
        {
            let canonical = serde_json::to_vec(&value["resolved_configuration"]).unwrap();
            let computed =
                Sha256::digest(&canonical)
                    .iter()
                    .fold(String::new(), |mut text, byte| {
                        let _ = write!(text, "{byte:02x}");
                        text
                    });
            assert_eq!(
                hash, computed,
                "{name}: config_sha256 is not the hash of the resolved configuration"
            );
        }
        let document = case_document(&root, &args, &output, Scrub::Paths);
        failures.extend(check("dry-run", name, &Value::Object(document)));
    }
    report(failures);
}

/// Durable runs: each case is a sequence of invocations on one run
/// directory, each recorded with the directory as it left it.
fn runs(cases: &[(&str, Vec<String>)]) {
    let mut failures = Vec::new();
    for (name, invocations) in cases {
        let root = Root::new();
        let run = root.path().join("run");
        let mut steps = Vec::new();
        for line in invocations {
            let args = args(line);
            let output = root.run(&args);
            let mut document = case_document(&root, &args, &output, Scrub::Run);
            let directory = if run.exists() {
                run_directory(&root, &run)
            } else {
                Value::Null
            };
            document.insert("run_directory".into(), directory);
            steps.push(Value::Object(document));
        }
        failures.extend(check("runs", name, &Value::Array(steps)));
    }
    report(failures);
}

#[test]
fn golden_match_dry_runs() {
    dry_runs(&[
        (
            "match-defaults",
            "match cand base --games 4 --seed 7 --dry-run --json",
        ),
        (
            "match-shared-name",
            "match cand twin --a-label same --b-label same --games 2 --seed 7 --dry-run --json",
        ),
        (
            "match-everything",
            "match cand base --games 6 --seed 7 --book book.epd --book-order random \
             --book-plies 4 --book-start 1 --book-wrap --a-label Cand --b-label Base \
             --a-cwd sub --a-engine-arg=--uci --a-env RUST_LOG=warn --a-option Hash=16 \
             --b-option Hash=32 --b-option Threads=1 --memory-budget-mb 512 \
             --a-nodes 1000 --a-margin-ms 5 --b-base-ms 2000 --b-increment-ms 20 \
             --draw-adjudication --draw-move 30 --draw-moves 6 --draw-score-cp 8 \
             --resign-adjudication --one-sided-resign-adjudication --resign-moves 4 \
             --resign-score-cp 700 --max-moves 200 --max-engine-faults 3 \
             --max-time-losses 2 --concurrency 2 --engine-processes per-game \
             --dry-run --json",
        ),
        (
            "match-ponder",
            "match cand base --games 2 --seed 7 --ponder --cores-per-engine 1 --dry-run --json",
        ),
        (
            "match-run-file",
            "--run-file sub/gate.toml --games 8 --book-wrap --dry-run --json",
        ),
        (
            "match-book-flags-without-book",
            "match cand base --games 4 --book-plies 4 --dry-run --json",
        ),
        (
            "match-two-limits",
            "match cand base --games 4 --a-movetime-ms 10 --a-depth 3 --dry-run --json",
        ),
        (
            "match-option-syntax",
            "match cand base --games 4 --a-option NoEquals --dry-run --json",
        ),
        (
            "match-budget-without-hash",
            "match cand base --games 4 --memory-budget-mb 100 --dry-run --json",
        ),
        (
            "match-book-start-outside",
            "match cand base --games 4 --book book.epd --book-start 5 --dry-run --json",
        ),
        (
            "match-first-of-book-and-limits",
            "match cand base --games 4 --book-plies 4 --a-movetime-ms 10 --a-depth 3 \
             --dry-run --json",
        ),
        (
            "match-first-of-limits-and-option",
            "match cand base --games 4 --b-movetime-ms 10 --b-depth 3 --a-option NoEquals \
             --dry-run --json",
        ),
        (
            "match-first-of-option-and-budget",
            "match cand base --games 4 --a-option NoEquals --memory-budget-mb 100 \
             --dry-run --json",
        ),
        (
            "match-first-of-budget-and-book",
            "match cand base --games 4 --memory-budget-mb 100 --book book.epd \
             --book-start 5 --dry-run --json",
        ),
        (
            "match-book-too-small",
            "match cand base --games 8 --book book.epd --dry-run --json",
        ),
    ]);
}

#[test]
fn golden_sprt_dry_runs() {
    dry_runs(&[
        (
            "sprt-defaults",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --max-pairs 100 --seed 7 \
             --dry-run --json",
        ),
        (
            "sprt-everything",
            "sprt cand base --model logistic --elo0 -1 --elo1 4 --alpha 0.1 --beta 0.2 \
             --max-pairs 50 --seed 7 --book book.epd --book-wrap --book-order random --a-base-ms 1000 \
             --a-increment-ms 10 --b-base-ms 1500 --b-increment-ms 15 --a-option Hash=8 --b-option Hash=8 \
             --memory-budget-mb 256 --draw-adjudication --resign-adjudication \
             --max-moves 150 --max-engine-faults 4 --max-time-losses 1 --ponder \
             --cores-per-engine 1 --a-label New --b-label Old --dry-run --json",
        ),
        (
            "sprt-ponder-needs-clock",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 \
             --max-pairs 10 --b-movetime-ms 40 --ponder --cores-per-engine 1 --dry-run --json",
        ),
        (
            "sprt-book-flags-without-book",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --max-pairs 10 \
             --book-order random --dry-run --json",
        ),
        (
            "sprt-two-limits",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --max-pairs 10 \
             --b-nodes 10 --b-depth 3 --dry-run --json",
        ),
        (
            "sprt-first-of-limits-and-option",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --max-pairs 10 \
             --a-nodes 10 --a-depth 3 --b-option Bad --dry-run --json",
        ),
        (
            "sprt-book-start-outside",
            "sprt cand base --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --max-pairs 10 \
             --book book.epd --book-start 9 --dry-run --json",
        ),
    ]);
}

#[test]
fn golden_calibrate_dry_runs() {
    dry_runs(&[
        (
            "calibrate-defaults",
            "calibrate cand twin --seed 7 --dry-run --json",
        ),
        (
            "calibrate-everything",
            "calibrate cand twin --games 40 --confidence 0.9 --tolerance-nelo 12 --seed 7 \
             --book book.epd --book-wrap --book-plies 2 --a-movetime-ms 30 --b-movetime-ms 30 \
             --draw-adjudication --max-moves 120 --a-label One --b-label Two \
             --concurrency 2 --dry-run --json",
        ),
        (
            "calibrate-different-executables",
            "calibrate cand base --seed 7 --dry-run --json",
        ),
        (
            "calibrate-book-flags-without-book",
            "calibrate cand twin --book-start 1 --dry-run --json",
        ),
        (
            "calibrate-two-limits",
            "calibrate cand twin --a-movetime-ms 10 --a-nodes 3 --dry-run --json",
        ),
    ]);
}

#[test]
fn golden_spsa_dry_runs() {
    dry_runs(&[
        (
            "spsa-defaults",
            "spsa cand --tune tune.toml --r-end 0.002 --seed 7 --dry-run --json",
        ),
        (
            "spsa-everything",
            "spsa cand --tune tune.toml --r-end 0.002 --seed 7 --iterations 10 \
             --games-per-iteration 4 --final-window-percent 20 --movetime-ms 20 \
             --label Tuned --cwd sub --engine-arg=--uci --env RUST_LOG=warn \
             --option Threads=1 --book book.epd --book-wrap --book-order random --book-plies 2 \
             --draw-adjudication --resign-adjudication --max-moves 100 \
             --max-engine-faults 2 --max-time-losses 3 --memory-budget-mb 4096 \
             --concurrency 2 --engine-processes per-game --overlap 0 --dry-run --json",
        ),
        (
            "spsa-total-games",
            "spsa cand --tune tune.toml --r-end 0.002 --total-games 64 \
             --games-per-iteration 8 --seed 7 --overlap 0 --dry-run --json",
        ),
        (
            "spsa-cores-refused",
            "spsa cand --tune tune.toml --r-end 0.002 --cores 0 --dry-run --json",
        ),
        (
            "spsa-book-flags-without-book",
            "spsa cand --tune tune.toml --r-end 0.002 --book-plies 2 --dry-run --json",
        ),
        (
            "spsa-two-limits",
            "spsa cand --tune tune.toml --r-end 0.002 --movetime-ms 10 --depth 2 \
             --dry-run --json",
        ),
        (
            "spsa-option-syntax",
            "spsa cand --tune tune.toml --r-end 0.002 --option Bad --dry-run --json",
        ),
    ]);
}

#[test]
fn golden_tournament_dry_runs() {
    dry_runs(&[
        (
            "tournament-defaults",
            "tournament run --engine cand --engine base --engine twin --seed 7 \
             --dry-run --json",
        ),
        (
            "tournament-everything",
            "tournament run --engine cand --engine base --engine twin --label Alpha \
             --label Beta --label Gamma --rating 2400 --rating 2300 --rating 2200 \
             --anchor 1 --format gauntlet --seeds 1 --cycles 2 --games-per-pair 4 \
             --option Hash=8 --engine-option 2:Threads=1 --engine-env 1:RUST_LOG=warn \
             --engine-arg-at=2:--uci --engine-cwd 3:sub --book book.epd --book-wrap \
             --book-order random --movetime-ms 25 --draw-adjudication --max-moves 90 \
             --max-engine-faults 2 --concurrency 2 --seed 7 --dry-run --json",
        ),
        (
            "tournament-fixed-field",
            "tournament run --engine cand --engine base --engine twin --fixed 2:2400 \
             --fixed 3:2350 --seed 7 --dry-run --json",
        ),
        (
            "tournament-anchor-and-fixed",
            "tournament run --engine cand --engine base --engine twin --anchor 2 \
             --fixed 2:2400 --dry-run --json",
        ),
        (
            "tournament-book-flags-without-book",
            "tournament run --engine cand --engine base --book-plies 3 --dry-run --json",
        ),
        (
            "tournament-two-limits",
            "tournament run --engine cand --engine base --nodes 10 --depth 2 \
             --dry-run --json",
        ),
        (
            "tournament-plan",
            "tournament plan --engine a --engine b --engine c --cycles 2 --json",
        ),
        (
            "gauntlet-plan",
            "gauntlet --engine a --engine b --engine c --json",
        ),
    ]);
}

const MATCH_RUN: &str = "match <fixture> <fixture> --games 4 --seed 7 --a-label A \
     --b-label B --a-engine-arg=--legal-sequence --max-moves 6 --book book.epd \
     --book-order random --concurrency 1 --dir run --json";

#[test]
fn golden_match_runs() {
    let changed = MATCH_RUN.replace("--games 4", "--games 6");
    runs(&[
        ("match", vec![MATCH_RUN.into(), MATCH_RUN.into()]),
        (
            "match-changed-configuration",
            vec![MATCH_RUN.into(), changed],
        ),
    ]);
}

#[test]
fn golden_sprt_runs() {
    let sprt = "sprt <fixture> <fixture> --model normalized --elo0 0 --elo1 5 \
         --alpha 0.05 --beta 0.05 --max-pairs 3 --seed 7 --a-label New --b-label Old \
         --a-engine-arg=--script=script.txt --b-engine-arg=--script=script.txt \
         --max-moves 6 --book book.epd --book-order random --book-wrap --concurrency 1 \
         --dir run --json";
    runs(&[("sprt", vec![sprt.into(), sprt.into()])]);
}

#[test]
fn golden_calibrate_runs() {
    let calibrate = "calibrate <fixture> <fixture> --games 4 --seed 7 \
         --a-engine-arg=--script=script.txt --b-engine-arg=--script=script.txt \
         --max-moves 6 --book book.epd --book-order random --book-wrap --concurrency 1 \
         --dir run --json";
    runs(&[("calibrate", vec![calibrate.into()])]);
}

#[test]
fn golden_spsa_runs() {
    let spsa = "spsa <cli> --engine-arg=__uci-stub --tune tune.toml --r-end 0.002 \
         --iterations 2 --games-per-iteration 2 --depth 1 --max-moves 2 --seed 7 \
         --concurrency 1 --dir run --json";
    // The synchronous tune, as it has always been written, and the default,
    // which overlaps one iteration.
    let synchronous = format!("{spsa} --overlap 0");
    let stopped = |spsa: &str| format!("{spsa} --stop-after-iteration 1");
    runs(&[
        ("spsa", vec![stopped(&synchronous), synchronous.clone()]),
        ("spsa-overlap", vec![stopped(spsa), spsa.into()]),
    ]);
}

#[test]
fn golden_tournament_runs() {
    let tournament = "tournament run --engine <fixture> --engine <fixture> \
         --engine <fixture> --label Alpha --label Beta --label Gamma \
         --engine-arg=--script=script.txt --book book.epd --book-order random \
         --book-wrap --games-per-pair 2 --max-moves 6 \
         --placement off --concurrency 1 --anchor 1 --seed 7 --dir run --json";
    runs(&[("tournament", vec![tournament.into()])]);
}
