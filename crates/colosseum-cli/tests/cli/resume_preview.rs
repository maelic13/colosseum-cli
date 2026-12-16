//! What `--dir` would do with an existing run, said before anything is
//! written: a dry run reports start, resume, restart or refusal, and a
//! refusal for a changed configuration names every field that changed, as
//! the live refusal does.

use std::path::Path;

use serde_json::Value;

fn match_command(run: &Path, extra: &[&str]) -> std::process::Command {
    let engine = env!("CARGO_BIN_EXE_colosseum-cli");
    let mut command = crate::cli_command();
    command
        .args(["match", engine, engine])
        .args([
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--games",
            "4",
            "--a-movetime-ms",
            "5",
            "--b-movetime-ms",
            "5",
            "--max-moves",
            "2",
            "--seed",
            "11",
            "--json",
            "--dir",
        ])
        .arg(run)
        .args(extra);
    command
}

fn dry_run(run: &Path, extra: &[&str]) -> Value {
    let output = match_command(run, extra).arg("--dry-run").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "dry-run");
    value["run_directory"].clone()
}

#[test]
fn a_dry_run_says_what_its_directory_would_do_and_names_changed_fields() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");

    let fresh = dry_run(&run, &[]);
    assert_eq!(fresh["outcome"], "start", "{fresh}");
    assert!(!run.exists(), "a dry run writes nothing");

    // Stopped after its first game: the same command resumes it.
    let stopped = match_command(&run, &["--__stop-after-units", "1"])
        .output()
        .unwrap();
    assert_eq!(
        stopped.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let resume = dry_run(&run, &[]);
    assert_eq!(resume["outcome"], "resume", "{resume}");
    assert_eq!(resume["status"], "cancelled", "{resume}");

    // A changed option is refused, field by field.
    let changed = dry_run(&run, &["--a-option", "Hash=32"]);
    assert_eq!(changed["outcome"], "refused", "{changed}");
    let differences = changed["differences"].as_array().unwrap();
    assert!(
        differences
            .iter()
            .any(|difference| difference["pointer"].as_str().unwrap().contains("options")),
        "{changed}"
    );
    assert_eq!(
        dry_run(&run, &["--a-option", "Hash=32", "--restart"])["outcome"],
        "restart"
    );

    // The live refusal names the same fields.
    let refused = match_command(&run, &["--a-option", "Hash=32"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("run configuration mismatch"), "{stderr}");
    let pointer = differences[0]["pointer"].as_str().unwrap();
    assert!(stderr.contains(pointer), "{stderr}");
    assert!(stderr.contains("--restart"), "{stderr}");

    // Finished, it is refused as complete.
    let finished = match_command(&run, &[]).output().unwrap();
    assert!(
        finished.status.success(),
        "{}",
        String::from_utf8_lossy(&finished.stderr)
    );
    let complete = dry_run(&run, &[]);
    assert_eq!(complete["outcome"], "refused", "{complete}");
    assert_eq!(complete["status"], "completed", "{complete}");
}
