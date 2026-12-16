//! Run files as a run reads them: what the command line replaces is said, and
//! kept in the run record.

use serde_json::Value;

/// A side's option list on the command line replaces the run file's, as
/// documented; the entries that drops are named on standard error and kept in
/// the run record, so a run that lost `Threads` never loses it silently.
#[test]
fn a_command_line_option_list_that_drops_run_file_entries_is_warned_and_recorded() {
    let root = tempfile::tempdir().unwrap();
    let engine = env!("CARGO_BIN_EXE_colosseum-cli").replace('\\', "/");
    let run_file = root.path().join("gate.toml");
    std::fs::write(
        &run_file,
        format!(
            "command = [\"match\"]\npositionals = [\"{engine}\", \"{engine}\"]\n\
             [options]\na-option = [\"Hash=64\", \"Threads=2\"]\n"
        ),
    )
    .unwrap();
    let run = root.path().join("run");
    let output = crate::cli_command()
        .arg("--run-file")
        .arg(&run_file)
        .args([
            "--a-option",
            "Hash=32",
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--games",
            "2",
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
        .arg(&run)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let warning = "--a-option on the command line replaces the run file's list and drops Threads=2";
    assert!(stderr.contains(&format!("warning: {warning}")), "{stderr}");
    serde_json::from_slice::<Value>(&output.stdout).expect("stdout stays one JSON value");

    let record: Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    let anomalies = record["anomalies"].as_array().unwrap();
    let replaced = anomalies
        .iter()
        .find(|anomaly| anomaly["code"] == "run-file-list-replaced")
        .unwrap_or_else(|| panic!("{anomalies:?}"));
    assert!(
        replaced["message"].as_str().unwrap().starts_with(warning),
        "{replaced}"
    );
}

/// A planning command reads the run file of the run it plans: `spsa plan`
/// takes the tune's own run file and plans exactly what the flags it names
/// would, leaving out, and naming, the options that only playing the tune
/// uses. `tournament plan` does the same with a tournament's.
#[test]
fn a_plan_reads_the_run_file_of_the_run_it_plans() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("tune.toml"),
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 1024\nc_end = 1.0\n",
    )
    .unwrap();
    let engine = env!("CARGO_BIN_EXE_colosseum-cli").replace('\\', "/");
    let run_file = root.path().join("tune-run.toml");
    std::fs::write(
        &run_file,
        format!(
            "command = [\"spsa\"]\npositionals = [\"{engine}\"]\n\
             [options]\ntune = \"tune.toml\"\nr-end = 0.002\niterations = 2000\n\
             games-per-iteration = 30\nconcurrency = 15\nbase-ms = 3000\n\
             increment-ms = 30\noption = [\"Threads=1\"]\nplacement = \"auto\"\n"
        ),
    )
    .unwrap();

    let planned = crate::cli_command()
        .current_dir(root.path())
        .arg("--run-file")
        .arg(&run_file)
        .args(["spsa", "plan", "--json"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&planned.stderr);
    assert!(planned.status.success(), "{stderr}");
    assert!(
        stderr.contains(
            "note: spsa plan takes from the run file only the options it uses; it leaves out base-ms, increment-ms, option, placement"
        ),
        "{stderr}"
    );
    let explicit = crate::cli_command()
        .current_dir(root.path())
        .args([
            "spsa",
            "plan",
            "--tune",
            "tune.toml",
            "--r-end",
            "0.002",
            "--iterations",
            "2000",
            "--games-per-iteration",
            "30",
            "--concurrency",
            "15",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(explicit.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&planned.stdout).unwrap(),
        serde_json::from_slice::<Value>(&explicit.stdout).unwrap()
    );

    // A command-line flag still overrides the run file's value.
    let shorter = crate::cli_command()
        .current_dir(root.path())
        .arg("--run-file")
        .arg(&run_file)
        .args(["spsa", "plan", "--iterations", "100", "--json"])
        .output()
        .unwrap();
    assert!(shorter.status.success());
    let shorter: Value = serde_json::from_slice(&shorter.stdout).unwrap();
    assert_eq!(shorter["report"]["settings"]["iterations"], 100);

    let tournament_file = root.path().join("tournament.toml");
    std::fs::write(
        &tournament_file,
        "command = [\"tournament\", \"run\"]\n\
         [options]\nengine = [\"alpha\", \"beta\", \"gamma\"]\ngames-per-pair = 2\n\
         base-ms = 3000\nincrement-ms = 30\n",
    )
    .unwrap();
    let tournament = crate::cli_command()
        .current_dir(root.path())
        .arg("--run-file")
        .arg(&tournament_file)
        .args(["tournament", "plan", "--json"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&tournament.stderr);
    assert!(tournament.status.success(), "{stderr}");
    assert!(
        stderr.contains("it leaves out base-ms, increment-ms"),
        "{stderr}"
    );
}
