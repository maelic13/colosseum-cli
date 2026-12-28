//! Requested UCI options against the ones the engine advertises. The fixture
//! advertises `Hash`, a spin from 1 to 1024, and nothing else.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

const FIXTURE: &str = env!("CARGO_BIN_EXE_colosseum-uci-fixture");

/// Every command that plays games, with the fixture on both sides, the flag
/// that gives its last engine an option, and how a refusal names that engine.
fn commands(tune: &Path) -> Vec<(&'static str, Vec<String>, &'static str, &'static str)> {
    let owned = |arguments: &[&str]| arguments.iter().map(|&text| text.to_owned()).collect();
    let paired = |arguments: &[&str]| {
        let mut arguments: Vec<String> = owned(arguments);
        arguments.extend(owned(&[
            FIXTURE,
            FIXTURE,
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            "--b-label",
            "Beta",
        ]));
        arguments
    };
    vec![
        (
            "match",
            paired(&["match", "--games", "2"]),
            "--b-option",
            "engine B (Beta)",
        ),
        (
            "sprt",
            paired(&[
                "sprt",
                "--model",
                "normalized",
                "--elo0",
                "0",
                "--elo1",
                "5",
                "--alpha",
                "0.05",
                "--beta",
                "0.05",
                "--max-pairs",
                "1",
            ]),
            "--b-option",
            "engine B (Beta)",
        ),
        (
            "calibrate",
            paired(&["calibrate", "--games", "2"]),
            "--b-option",
            "engine B (Beta)",
        ),
        (
            "tournament",
            owned(&[
                "tournament",
                "run",
                "--engine",
                FIXTURE,
                "--engine",
                FIXTURE,
                "--label",
                "Alpha",
                "--label",
                "Beta",
                "--engine-arg=--legal-sequence",
            ]),
            "--option",
            "engine 2 (Beta)",
        ),
        // Fixed-node games of a gauntlet, as runs that make training data play
        // them.
        (
            "datagen",
            owned(&[
                "tournament",
                "run",
                "--format",
                "gauntlet",
                "--engine",
                FIXTURE,
                "--engine",
                FIXTURE,
                "--label",
                "Alpha",
                "--label",
                "Beta",
                "--engine-arg=--legal-sequence",
                "--nodes",
                "5000",
            ]),
            "--option",
            "engine 1 (Alpha)",
        ),
        (
            "spsa",
            owned(&[
                "spsa",
                FIXTURE,
                "--label",
                "Beta",
                "--engine-arg=--legal-sequence",
                "--tune",
                tune.to_str().unwrap(),
                "--r-end",
                "0.002",
                "--iterations",
                "1",
                "--games-per-iteration",
                "2",
            ]),
            "--option",
            "engine (Beta)",
        ),
    ]
}

fn write_tune(root: &Path) -> std::path::PathBuf {
    let tune = root.join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    tune
}

fn play(arguments: &[String], extra: &[&str], run: &Path) -> Output {
    let mut command: Command = crate::cli_command();
    command
        .args(arguments)
        .args(extra)
        .args(["--max-moves", "2", "--seed", "7", "--json", "--dir"])
        .arg(run)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn record(run: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap()
}

#[test]
fn every_command_refuses_an_option_its_engine_lacks_before_play_and_in_the_dry_run() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    for (name, arguments, flag, engine) in commands(&tune) {
        let run = root.path().join(name);
        for dry_run in [&["--dry-run"][..], &[]] {
            let options = [&[flag, "SoftNodeLimit=8000"], dry_run].concat();
            let refused = play(&arguments, &options, &run);
            let stderr = stderr(&refused);
            assert_eq!(refused.status.code(), Some(2), "{name}: {stderr}");
            assert!(refused.stdout.is_empty(), "{name}");
            assert!(
                stderr.contains(&format!(
                    "configuration error: {engine}: the engine has no UCI option \"SoftNodeLimit\""
                )),
                "{name}: {stderr}"
            );
            assert!(!run.exists(), "{name}: a refused run left a directory");
        }
    }
}

#[test]
fn a_value_the_engine_does_not_allow_is_refused_with_its_range() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let (_, arguments, _, _) = commands(&tune).remove(0);
    let refused = play(
        &arguments,
        &["--a-option", "Hash=0", "--b-button", "Hash", "--dry-run"],
        &root.path().join("run"),
    );
    let stderr = stderr(&refused);
    assert_eq!(refused.status.code(), Some(2), "{stderr}");
    // Every problem is named at once.
    assert!(
        stderr.contains("UCI option \"Hash\": 0 is below its minimum 1"),
        "{stderr}"
    );
    assert!(
        stderr.contains("engine B (Beta): UCI option \"Hash\": it is not a button"),
        "{stderr}"
    );
}

#[test]
fn every_command_records_the_options_each_engine_accepted() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let accepted = json!([{"name": "Hash", "value": "32", "status": "accepted"}]);
    for (name, arguments, flag, _) in commands(&tune) {
        let run = root.path().join(name);
        let dry = play(&arguments, &[flag, "Hash=32", "--dry-run"], &run);
        assert!(dry.status.success(), "{name}: {}", stderr(&dry));
        let dry: Value = serde_json::from_slice(&dry.stdout).unwrap();

        let output = play(&arguments, &[flag, "Hash=32"], &run);
        assert!(
            run.join("games.pgn").exists(),
            "{name}: {}",
            stderr(&output)
        );
        let kept = &record(&run)["workflow"]["engine_options"];
        assert_eq!(&dry["engine_options"], kept, "{name}");
        assert_eq!(kept["allow_unsupported_options"], false, "{name}");
        let engines = kept["engines"].as_array().unwrap();
        let last = engines.last().unwrap();
        assert_eq!(last["engine"], "Beta", "{name}");
        assert_eq!(last["options"], accepted, "{name}");
        if flag == "--b-option" {
            assert_eq!(engines[0]["options"], json!([]), "{name}");
        }
    }
}

#[test]
fn an_unsupported_option_is_sent_only_on_request_and_the_record_says_so() {
    let root = tempfile::tempdir().unwrap();
    let tune = write_tune(root.path());
    let problem = "the engine has no UCI option \"SoftNodeLimit\"";
    for (name, arguments, flag, engine) in commands(&tune) {
        let run = root.path().join(name);
        let log = root.path().join(format!("{name}.log"));
        let engine_log = format!(
            "{}=--log-commands={}",
            if flag == "--b-option" {
                "--b-engine-arg"
            } else {
                "--engine-arg"
            },
            log.display()
        );
        let output = play(
            &arguments,
            &[
                flag,
                "SoftNodeLimit=8000",
                "--allow-unsupported-options",
                &engine_log,
            ],
            &run,
        );
        let stderr = stderr(&output);
        assert!(
            stderr.contains(&format!("warning: {engine}: {problem}")),
            "{name}: {stderr}"
        );
        let sent = std::fs::read_to_string(&log).unwrap();
        assert!(
            sent.contains("setoption name SoftNodeLimit value 8000"),
            "{name}: {sent}"
        );
        let record = record(&run);
        let kept = &record["workflow"]["engine_options"];
        assert_eq!(kept["allow_unsupported_options"], true, "{name}");
        assert_eq!(
            kept["engines"].as_array().unwrap().last().unwrap()["options"],
            json!([{
                "name": "SoftNodeLimit",
                "value": "8000",
                "status": "unsupported",
                "problem": problem,
            }]),
            "{name}"
        );
        assert!(
            record["anomalies"].as_array().unwrap().contains(&json!({
                "code": "unsupported-option-sent",
                "message": format!("{engine}: {problem}"),
            })),
            "{name}: {record}"
        );
    }
}

/// An engine that cannot be asked is refused too, since nothing would show
/// whether it took the option.
#[test]
fn an_engine_that_cannot_be_asked_for_its_options_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-engine");
    let run = |extra: &[&str]| {
        crate::cli_command()
            .args(["match", "--games", "2", "--dry-run", "--json"])
            .arg(&missing)
            .arg(FIXTURE)
            .args(["--a-label", "Alpha"])
            .args(extra)
            .output()
            .unwrap()
    };
    let refused = run(&["--a-option", "Hash=32"]);
    let text = stderr(&refused);
    assert_eq!(refused.status.code(), Some(3), "{text}");
    assert!(
        text.contains("engine check failed: engine A (Alpha): its UCI options could not be read"),
        "{text}"
    );
    // Without an option there is nothing to ask, and no engine is started.
    let unasked = run(&[]);
    assert!(unasked.status.success(), "{}", stderr(&unasked));
    let dry: Value = serde_json::from_slice(&unasked.stdout).unwrap();
    assert!(dry["engine_options"].is_null(), "{dry}");
}
