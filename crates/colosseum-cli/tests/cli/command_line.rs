use std::process::Command;

/// A durable run reports its progress on standard error, so "quiet" means
/// nothing there but progress blocks and the rules between them: no warning,
/// no diagnostic, no error.
fn only_progress(output: &std::process::Output) -> bool {
    String::from_utf8_lossy(&output.stderr).lines().all(|line| {
        line.is_empty()
            || line.starts_with("progress [")
            || line.starts_with("  ")
            || line.chars().all(|character| character == '-')
    })
}

fn cli() -> Command {
    crate::cli_command()
}

/// `--version` is the package version, then the commit the binary was built
/// from, and `dirty` when its sources differed from it: what identifies a
/// build checked before a release. `capabilities` and the run record carry
/// the same.
#[test]
fn version_reports_cli_package_version_and_its_commit() {
    let output = cli().arg("--version").output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        text.trim(),
        format!("colosseum-cli {}", env!("COLOSSEUM_BUILD_VERSION_TEXT"))
    );
    assert!(
        text.starts_with(&format!("colosseum-cli {}", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert!(output.stderr.is_empty());

    let capabilities = cli().args(["capabilities", "--json"]).output().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&capabilities.stdout).unwrap();
    let build = &value["report"]["build"];
    assert_eq!(build["version"], env!("CARGO_PKG_VERSION"), "{value}");
    let revision = env!("COLOSSEUM_BUILD_REVISION");
    if revision.is_empty() {
        assert!(build.get("revision").is_none(), "{value}");
    } else {
        assert_eq!(build["revision"], revision);
        assert!(text.contains(revision), "{text}");
        assert!(build["dirty"].is_boolean(), "{value}");
    }
}

#[test]
fn run_file_drives_the_real_parser_and_cli_options_win() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("common.toml");
    let run = root.path().join("gate.toml");
    std::fs::write(
        &base,
        "[options]\ngames = 10\na-movetime-ms = 50\nb-movetime-ms = 50\nseed = 7\n",
    )
    .unwrap();
    std::fs::write(
        &run,
        "extend = \"common.toml\"\ncommand = [\"match\"]\npositionals = [\"candidate\", \"baseline\"]\n",
    )
    .unwrap();

    let output = cli()
        .args(["--run-file"])
        .arg(&run)
        .args(["--games", "20", "--dry-run", "--json"])
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "dry-run");
    assert_eq!(value["resolved_configuration"]["games"], 20);
    let expected_candidate = dunce::canonicalize(root.path()).unwrap().join("candidate");
    assert_eq!(
        value["invocations"][0]["executable"],
        expected_candidate.to_string_lossy().as_ref()
    );

    let all_cli = cli()
        .args([
            "match",
            "candidate",
            "baseline",
            "--games",
            "20",
            "--a-movetime-ms",
            "50",
            "--b-movetime-ms",
            "50",
            "--seed",
            "7",
            "--dry-run",
            "--json",
        ])
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(all_cli.status.success());
    let all_cli: serde_json::Value = serde_json::from_slice(&all_cli.stdout).unwrap();
    assert_eq!(value["config_sha256"], all_cli["config_sha256"]);
    assert_eq!(
        value["resolved_configuration"],
        all_cli["resolved_configuration"]
    );
}

#[test]
fn tournament_plans_share_one_round_robin_and_gauntlet_scheduler() {
    let round_robin = cli()
        .args([
            "tournament",
            "plan",
            "--engine",
            "alpha",
            "--engine",
            "beta",
            "--engine",
            "gamma",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        round_robin.status.success(),
        "{}",
        String::from_utf8_lossy(&round_robin.stderr)
    );
    let round_robin: serde_json::Value = serde_json::from_slice(&round_robin.stdout).unwrap();
    assert_eq!(round_robin["type"], "tournament-plan");
    assert_eq!(
        round_robin["report"]["schedule"].as_array().unwrap().len(),
        6
    );
    assert_eq!(
        round_robin["report"]["design"]["format"]["RoundRobin"]["cycles"],
        1
    );

    let tournament_gauntlet = cli()
        .args([
            "tournament",
            "plan",
            "--format",
            "gauntlet",
            "--seeds",
            "2",
            "--engine",
            "alpha",
            "--engine",
            "beta",
            "--engine",
            "gamma",
            "--engine",
            "delta",
            "--json",
        ])
        .output()
        .unwrap();
    let alias = cli()
        .args([
            "gauntlet", "--seeds", "2", "--engine", "alpha", "--engine", "beta", "--engine",
            "gamma", "--engine", "delta", "--json",
        ])
        .output()
        .unwrap();
    assert!(tournament_gauntlet.status.success());
    assert!(alias.status.success());
    assert_eq!(tournament_gauntlet.stdout, alias.stdout);
    let report: serde_json::Value = serde_json::from_slice(&alias.stdout).unwrap();
    assert_eq!(report["report"]["schedule"].as_array().unwrap().len(), 8);
    assert!(
        report["report"]["schedule"]
            .as_array()
            .unwrap()
            .iter()
            .all(|game| {
                let white = game["white"].as_str().unwrap();
                let black = game["black"].as_str().unwrap();
                let white_seed = white.ends_with("0001") || white.ends_with("0002");
                let black_seed = black.ends_with("0001") || black.ends_with("0002");
                white_seed ^ black_seed
            })
    );
}

#[test]
fn tournament_plan_rejects_incomplete_or_contradictory_inputs() {
    let one_engine = cli()
        .args(["tournament", "plan", "--engine", "alpha"])
        .output()
        .unwrap();
    assert_eq!(one_engine.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&one_engine.stderr).contains("at least two"));

    let contradictory_alias = cli()
        .args([
            "gauntlet",
            "--format",
            "round-robin",
            "--engine",
            "alpha",
            "--engine",
            "beta",
        ])
        .output()
        .unwrap();
    assert_eq!(contradictory_alias.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&contradictory_alias.stderr).contains("cannot select"));
}

#[test]
fn stats_replay_obeys_source_authority_and_never_pairs_pgn_by_guessing() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("match");
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let played = cli()
        .args(["match", "--games", "4"])
        .arg(binary)
        .arg(binary)
        .args([
            "--a-engine-arg=__uci-stub",
            "--b-engine-arg=__uci-stub",
            "--max-moves",
            "2",
            "--placement",
            "off",
            "--dir",
        ])
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        played.status.success(),
        "{}",
        String::from_utf8_lossy(&played.stderr)
    );

    let structured = cli().arg("stats").arg(&run).arg("--json").output().unwrap();
    assert!(structured.status.success());
    let structured: serde_json::Value = serde_json::from_slice(&structured.stdout).unwrap();
    assert_eq!(structured["report"]["authority"], "structured-run-store");
    assert_eq!(structured["report"]["pairing"], "paired");
    assert_eq!(structured["report"]["complete_pairs"], 2);
    assert_eq!(structured["report"]["unpaired_games"], 0);
    assert_eq!(
        structured["report"]["pentanomial"],
        serde_json::json!([0, 0, 2, 0, 0])
    );

    // A corrupt final result falls back to the journal, the structured record
    // of every game; a checkpoint holds aggregates and is no source of games.
    std::fs::write(run.join("result.json"), "not json").unwrap();
    let journal = cli().arg("stats").arg(&run).arg("--json").output().unwrap();
    assert!(journal.status.success());
    let journal: serde_json::Value = serde_json::from_slice(&journal.stdout).unwrap();
    assert_eq!(journal["report"]["attempts"][0]["accepted"], false);
    assert_eq!(journal["report"]["attempts"][1]["accepted"], true);
    assert!(
        journal["report"]["source"]
            .as_str()
            .unwrap()
            .ends_with("games.jsonl"),
        "{journal}"
    );
    assert_eq!(journal["report"]["authority"], "structured-run-store");
    assert_eq!(journal["report"]["complete_pairs"], 2);

    std::fs::remove_file(run.join("result.json")).unwrap();
    std::fs::remove_file(run.join("games.jsonl")).unwrap();
    let pgn = cli().arg("stats").arg(&run).arg("--json").output().unwrap();
    assert!(pgn.status.success());
    let pgn: serde_json::Value = serde_json::from_slice(&pgn.stdout).unwrap();
    assert_eq!(pgn["report"]["authority"], "pgn-export");
    // The export carries its own schedule identity, so falling back to it
    // keeps the pairs rather than losing them with the checkpoint.
    assert_eq!(pgn["report"]["pairing"], "paired");
    assert_eq!(pgn["report"]["complete_pairs"], 2);
    assert_eq!(pgn["report"]["unpaired_games"], 0);
    assert_eq!(
        pgn["report"]["pentanomial"],
        serde_json::json!([0, 0, 2, 0, 0])
    );

    // Strip the identity and the pairs are gone, not guessed back from the
    // order games happen to appear in.
    let games = std::fs::read_to_string(run.join("games.pgn")).unwrap();
    let stripped = games
        .lines()
        .filter(|line| {
            !line.starts_with("[GameNumber ")
                && !line.starts_with("[PairNumber ")
                && !line.starts_with("[PairGame ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(run.join("games.pgn"), stripped).unwrap();
    let anonymous = cli().arg("stats").arg(&run).arg("--json").output().unwrap();
    assert!(anonymous.status.success());
    let anonymous: serde_json::Value = serde_json::from_slice(&anonymous.stdout).unwrap();
    assert_eq!(anonymous["report"]["pairing"], "unpaired");
    assert_eq!(anonymous["report"]["complete_pairs"], 0);
    assert_eq!(anonymous["report"]["unpaired_games"], 4);
}

#[test]
fn statistics_plans_are_explicit_and_seed_reproducible() {
    let fixed = cli()
        .args([
            "stats",
            "plan",
            "fixed",
            "--objective",
            "difference",
            "--model",
            "normalized",
            "--effect-or-margin",
            "5",
            "--distribution",
            "0.05,0.2,0.5,0.2,0.05",
            "--observed-pentanomial",
            "5,20,50,20,5",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        fixed.status.success(),
        "{}",
        String::from_utf8_lossy(&fixed.stderr)
    );
    let fixed: serde_json::Value = serde_json::from_slice(&fixed.stdout).unwrap();
    assert_eq!(fixed["type"], "stats-fixed-plan");
    assert_eq!(
        fixed["report"]["required_games"].as_u64().unwrap(),
        fixed["report"]["required_pairs"].as_u64().unwrap() * 2
    );
    assert_eq!(fixed["report"]["achieved_resolution"]["pairs"], 100);

    let run = || {
        cli()
            .args([
                "stats",
                "plan",
                "sprt",
                "--model",
                "normalized",
                "--elo0",
                "0",
                "--elo1",
                "5",
                "--distribution",
                "0.05,0.2,0.5,0.2,0.05",
                "--simulations",
                "20",
                "--max-pairs",
                "20",
                "--seed",
                "42",
                "--json",
            ])
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    let sprt: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(sprt["type"], "stats-sprt-plan");
    assert_eq!(
        sprt["report"]["accepted_h0"].as_u64().unwrap()
            + sprt["report"]["accepted_h1"].as_u64().unwrap()
            + sprt["report"]["capped"].as_u64().unwrap(),
        20
    );
    assert!(
        sprt["report"]["interpretation"]
            .as_str()
            .unwrap()
            .contains("not a stopping guarantee")
    );
}

#[test]
fn pgn_statistics_report_search_telemetry_without_counting_opening_moves() {
    let root = tempfile::tempdir().unwrap();
    let pgn = root.path().join("telemetry.pgn");
    std::fs::write(
        &pgn,
        r#"[Event "telemetry"]
[White "A"]
[Black "B"]
[Result "1/2-1/2"]
[OpeningPlyCount "2"]

1. e4 {[%depth 1] [%emt 1] [%nodes 1] unknown-preserved} e5 {d=1 t=1s n=1}
2. Nf3 {[%depth 10] [%emt 0.5] [%nodes 500]} Nc6 {d=20 t=250ms n=1000}
3. Bb5 {[%depth 30] [%emt 1.5] [%nodes 3000]} a6 {d=40 t=0.75s n=1500} 1/2-1/2
"#,
    )
    .unwrap();
    let output = cli().arg("stats").arg(&pgn).arg("--json").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let telemetry = &output["report"]["telemetry"];
    assert_eq!(telemetry["status"], "available");
    assert_eq!(telemetry["excluded_opening_moves"], 2);
    assert_eq!(telemetry["engines"][0]["engine"], "A");
    assert_eq!(telemetry["engines"][0]["eligible_moves"], 2);
    assert_eq!(telemetry["engines"][0]["depth"]["mean"], 20.0);
    assert_eq!(telemetry["engines"][0]["implied_nps"]["median"], 1500.0);
    assert!(
        output["report"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("node accounting"))
    );
}

#[test]
fn position_suite_scores_bm_am_unscored_and_malformed_entries() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("positions.epd");
    let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -";
    std::fs::write(
        &input,
        format!(
            "{start} bm e4 d4; id \"accepted\"; ce 10;\n{start} am e4; id \"avoided\";\n{start}; id \"unscored\";\n{start} bm Ke9;\n"
        ),
    )
    .unwrap();
    let run = root.path().join("run");
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let output = cli()
        .arg("suite")
        .arg(binary)
        .arg(&input)
        .args([
            "--engine-arg=__uci-stub",
            "--depth",
            "1",
            "--deadline-ms",
            "1000",
            "--dir",
        ])
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let output: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output["type"], "suite");
    assert_eq!(output["report"]["total_entries"], 4);
    assert_eq!(output["report"]["searched"], 3);
    assert_eq!(output["report"]["assessed"], 2);
    assert_eq!(output["report"]["passed"], 1);
    assert_eq!(output["report"]["failed"], 1);
    assert_eq!(output["report"]["unscored"], 1);
    assert_eq!(output["report"]["malformed"], 1);
    assert_eq!(
        output["report"]["results"][0]["unknown_operations"],
        serde_json::json!(["ce 10"])
    );
    assert!(run.join("result.json").is_file());
    assert!(run.join("checkpoint.json").is_file());
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    assert_eq!(record["status"], "invalid");
    assert_eq!(record["official_sample"]["committed_units"], 4);

    let compared_run = root.path().join("compared");
    let compared = cli()
        .arg("suite")
        .arg(binary)
        .arg(&input)
        .args([
            "--engine-arg=__uci-stub",
            "--depth",
            "1",
            "--deadline-ms",
            "1000",
            "--baseline",
        ])
        .arg(run.join("result.json"))
        .arg("--dir")
        .arg(&compared_run)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(compared.status.code(), Some(1));
    let compared: serde_json::Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(compared["comparison"]["passed_delta"], 0);
    assert_eq!(
        compared["comparison"]["changed_positions"],
        serde_json::json!([])
    );
}

#[test]
fn book_tools_hash_verify_stats_and_slice_without_an_engine() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("openings.epd");
    std::fs::write(
        &input,
        "8/8/8/8/8/8/K7/7k w - - ce 20;\n8/8/8/8/8/8/1K6/7k w - -\n8/8/8/8/8/8/2K5/7k w - -\n",
    )
    .unwrap();

    let hash = cli()
        .args(["book", "hash"])
        .arg(&input)
        .arg("--json")
        .output()
        .unwrap();
    assert!(hash.status.success());
    let hash: serde_json::Value = serde_json::from_slice(&hash.stdout).unwrap();
    assert_eq!(hash["type"], "book-hash");
    assert_eq!(hash["report"]["sha256"].as_str().unwrap().len(), 64);

    let stats = cli()
        .args(["book", "stats"])
        .arg(&input)
        .arg("--json")
        .output()
        .unwrap();
    assert!(stats.status.success());
    let stats: serde_json::Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats["report"]["usable"], 3);
    assert_eq!(stats["report"]["unique"], 3);
    assert_eq!(stats["report"]["mean_plies"], 0.0);
    assert_eq!(stats["report"]["eval_band"]["samples"], 1);
    assert_eq!(stats["report"]["eval_band"]["mean"], 20.0);

    let verified = cli()
        .args(["book", "verify"])
        .arg(&input)
        .arg("--json")
        .output()
        .unwrap();
    assert!(verified.status.success());
    let verified: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(verified["audit"]["rejected_indices"], serde_json::json!([]));

    let first = root.path().join("first.epd");
    let second = root.path().join("second.epd");
    for output in [&first, &second] {
        let sliced = cli()
            .args(["book", "slice"])
            .arg(&input)
            .arg(output)
            .args([
                "--count", "2", "--order", "random", "--seed", "42", "--json",
            ])
            .output()
            .unwrap();
        assert!(
            sliced.status.success(),
            "{}",
            String::from_utf8_lossy(&sliced.stderr)
        );
        let sliced: serde_json::Value = serde_json::from_slice(&sliced.stdout).unwrap();
        assert_eq!(sliced["report"]["written"], 2);
    }
    assert_eq!(
        std::fs::read(first).unwrap(),
        std::fs::read(second).unwrap()
    );

    let invalid = root.path().join("invalid.epd");
    std::fs::write(&invalid, "not an epd\n").unwrap();
    let rejected = cli()
        .args(["book", "verify"])
        .arg(&invalid)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(1));
    let rejected: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(
        rejected["audit"]["rejected_indices"],
        serde_json::json!([1])
    );
}

#[test]
fn nps_uses_fixed_nodes_and_exposes_engine_claim_as_diagnostic_only() {
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let output = cli()
        .arg("nps")
        .arg(binary)
        .args([
            "--nodes",
            "1000",
            "--engine-arg=__uci-stub",
            "--engine-arg=--reported-nps",
            "--engine-arg=18446744073709551615",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("startpos alone is a weak workload"));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "nps");
    assert_eq!(value["report"]["requested_nodes"], 1000);
    assert_eq!(value["report"]["reported_nodes"], 1000);
    assert_eq!(
        value["report"]["engine_reported_nps"],
        serde_json::Value::from(u64::MAX)
    );
    assert!(value["report"]["harness_elapsed_ns"].as_u64().unwrap() > 0);
    assert!(
        value["report"]["authoritative_nps"]
            .as_f64()
            .unwrap()
            .is_finite()
    );
}

#[test]
fn nps_comparison_records_seeded_warm_schedule_and_robust_summaries() {
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let output = cli()
        .arg("nps")
        .arg(binary)
        .args([
            "--nodes",
            "1000",
            "--self-pair",
            "--repetitions",
            "2",
            "--warmup",
            "1",
            "--state",
            "warm",
            "--seed",
            "42",
            "--bootstrap-samples",
            "100",
            "--engine-arg=__uci-stub",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "nps-comparison");
    assert_eq!(value["report"]["design"]["seed"], 42);
    assert_eq!(value["report"]["design"]["state_policy"], "warm");
    // Two measured cycles of one position, each build once a cycle, in
    // pairs; the warm-up pass is run and counted nowhere.
    assert_eq!(value["report"]["cycles"], 2);
    let samples = value["report"]["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 4);
    assert!(
        samples
            .iter()
            .all(|sample| sample["schedule"]["warmup"] == false && sample["schedule"]["pair"] == 0)
    );
    assert_eq!(value["report"]["arms"].as_array().unwrap().len(), 2);
    assert!(
        value["report"]["arms"]
            .as_array()
            .unwrap()
            .iter()
            .all(|arm| arm["builds"][0]["samples"] == 2)
    );
}

#[test]
fn calibration_persists_a_degenerate_identical_binary_run_as_inconclusive() {
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("calibration");
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let output = cli()
        .arg("calibrate")
        .arg(binary)
        .arg(binary)
        .args([
            "--games",
            "4",
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            "--max-moves",
            "2",
            "--dir",
        ])
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(
        only_progress(&output),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "calibration");
    assert_eq!(value["report"]["status"], "inconclusive");
    assert!(value["report"]["interval"].is_null());
    assert!(
        value["report"]["statistics_unavailable"]
            .as_str()
            .unwrap()
            .contains("zero variance")
    );
    for artifact in [
        "checkpoint.json",
        "run.log",
        "games.pgn",
        "result.json",
        "run-record.json",
    ] {
        assert!(run.join(artifact).is_file(), "missing {artifact}");
    }
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run.join("run-record.json")).unwrap()).unwrap();
    assert_eq!(record["command"], "calibrate");
    assert_eq!(record["status"], "completed");
    assert_eq!(record["official_sample"]["completed_pairs"], 2);
}

#[test]
fn calibration_is_invalid_only_past_its_engine_fault_allowance() {
    let root = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    // The default allowance is 1% of the scheduled games and at least five,
    // so the fixture's one fault leaves the evidence to decide.
    let output = cli()
        .arg("calibrate")
        .arg(fixture)
        .arg(fixture)
        .args(["--games", "2", "--dir"])
        .arg(root.path().join("allowed"))
        .arg("--json")
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(value["report"]["status"], "invalid");
    assert_eq!(
        value["report"]["fixed_match"]["fault_policy"]["max_engine_faults"],
        5
    );
    assert!(
        value["report"]["fixed_match"]["faults"]["engine_b"]
            .as_u64()
            .unwrap()
            > 0
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(" of 5 allowed"), "{stderr}");
    // A limit of zero makes the same fault invalidate the calibration.
    let output = cli()
        .arg("calibrate")
        .arg(fixture)
        .arg(fixture)
        .args(["--games", "2", "--max-engine-faults", "0", "--dir"])
        .arg(root.path().join("invalid"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert!(
        only_progress(&output),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["report"]["status"], "invalid");
    assert!(
        value["report"]["fixed_match"]["faults"]["engine_b"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[test]
fn sprt_refuses_missing_or_invalid_design_before_launch() {
    for arguments in [
        vec!["sprt", "a", "b", "--max-pairs", "10", "--dry-run"],
        vec![
            "sprt",
            "a",
            "b",
            "--max-pairs",
            "10",
            "--model",
            "normalized",
            "--elo0",
            "0",
            "--elo1",
            "0",
            "--alpha",
            "0.05",
            "--beta",
            "0.05",
            "--dry-run",
        ],
    ] {
        let output = cli().args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("configuration error")
        );
    }
}

#[test]
fn sprt_live_report_is_pair_atomic_durable_and_inconclusive_at_its_cap() {
    let root = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let run = root.path().join("sprt");
    let output = cli()
        .args(["sprt"])
        .arg(fixture)
        .arg(fixture)
        .args([
            "--max-pairs",
            "2",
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
            "--max-engine-faults",
            "4",
            "--seed",
            "7",
            "--dir",
        ])
        .arg(&run)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(
        only_progress(&output),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "sprt");
    assert_eq!(value["report"]["status"], "inconclusive");
    assert_eq!(
        value["report"]["design"]["parameters"]["model"],
        "normalized"
    );
    assert_eq!(
        value["report"]["schedule"]["official_pairs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        value["report"]["schedule"]["post_terminal_pairs"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(value["report"]["schedule"]["statistics"].is_null());
    for artifact in [
        "checkpoint.json",
        "run.log",
        "games.pgn",
        "result.json",
        "run-record.json",
    ] {
        assert!(run.join(artifact).is_file(), "missing {artifact}");
    }
}

#[test]
fn sprt_live_exit_distinguishes_invalid_and_infrastructure_error() {
    let root = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let invalid = cli()
        .arg("sprt")
        .arg(fixture)
        .arg(fixture)
        .args([
            "--max-pairs",
            "10",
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
            "--dir",
        ])
        .arg(root.path().join("invalid"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(5));
    let value: serde_json::Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(value["report"]["status"], "invalid");
    // The fixture forfeits every game. The first pair's two faults are within
    // the allowance of three; the second pair's take the count to four,
    // above the larger of 3 and 0.5% of four games.
    assert_eq!(value["report"]["schedule"]["invalid_pair"], 2);
    let faults = &value["report"]["schedule"]["faults"];
    assert_eq!(
        faults["engine_a"].as_u64().unwrap() + faults["engine_b"].as_u64().unwrap(),
        4
    );

    // An explicit limit of zero restores strict invalidation.
    let strict = cli()
        .arg("sprt")
        .arg(fixture)
        .arg(fixture)
        .args([
            "--max-pairs",
            "10",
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
            "--max-engine-faults",
            "0",
            "--dir",
        ])
        .arg(root.path().join("strict"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(5));
    let value: serde_json::Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(value["report"]["schedule"]["invalid_pair"], 1);

    let error = cli()
        .args([
            "sprt",
            "missing-a",
            "missing-b",
            "--max-pairs",
            "2",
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
            "--dir",
        ])
        .arg(root.path().join("error"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(error.status.code(), Some(3));
    assert!(error.stdout.is_empty());
    assert!(
        String::from_utf8(error.stderr)
            .unwrap()
            .contains("SPRT failed")
    );
}

#[test]
fn fixed_match_default_allowance_tolerates_a_few_engine_faults() {
    let root = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let output = cli()
        .args(["match", "--games", "2"])
        .arg(fixture)
        .arg(fixture)
        .arg("--dir")
        .arg(root.path().join("allowed"))
        .arg("--json")
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["report"]["status"], "completed");
    assert_eq!(value["report"]["faults"]["engine_b"], 1);
    // Five engine faults, time losses among them; the report says so.
    assert_eq!(value["report"]["fault_policy"]["max_engine_faults"], 5);
    assert_eq!(value["report"]["fault_policy"]["max_time_losses"], 5);
    assert!(output.status.success());
}

#[test]
fn fixed_match_with_a_zero_limit_invalidates_on_the_first_engine_fault() {
    let root = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let output = cli()
        .args(["match", "--games", "2", "--max-engine-faults", "0"])
        .arg(fixture)
        .arg(fixture)
        .arg("--dir")
        .arg(root.path().join("run"))
        .arg("--json")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));
    assert!(
        only_progress(&output),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["report"]["status"], "invalid");
    assert_eq!(value["report"]["games_attempted"], 2);
    assert_eq!(value["report"]["games_completed"], 2);
    assert_eq!(value["report"]["faults"]["engine_b"], 1);
    assert_eq!(value["report"]["games"][0]["scorable"], true);
    assert_eq!(value["report"]["games"][0]["fault"]["cause"], "engine");
}

#[test]
fn fixed_match_never_scores_an_engine_spawn_failure() {
    let root = tempfile::tempdir().unwrap();
    let output = cli()
        .args(["match", "--games", "2"])
        .arg(root.path().join("missing-a"))
        .arg(root.path().join("missing-b"))
        .arg("--dir")
        .arg(root.path().join("run"))
        .arg("--json")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));
    assert!(
        only_progress(&output),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["report"]["status"], "infrastructure-error");
    assert_eq!(value["report"]["games_attempted"], 2);
    assert_eq!(value["report"]["games_completed"], 0);
    assert_eq!(value["report"]["faults"]["infrastructure"], 2);
    assert_eq!(value["report"]["games"][0]["scorable"], false);
    assert_eq!(
        value["report"]["games"][0]["fault"]["cause"],
        "infrastructure"
    );
}

#[test]
fn fixed_match_drives_the_uci_ponder_protocol() {
    let root = tempfile::tempdir().unwrap();
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let output = cli()
        .args(["match", "--games", "1"])
        .arg(binary)
        .arg(binary)
        .args([
            "--a-engine-arg=__uci-stub",
            "--a-engine-arg=--ponder-hints",
            "--b-engine-arg=__uci-stub",
            "--b-engine-arg=--ponder-hints",
            "--ponder",
            "--cores-per-engine",
            "1",
            "--max-moves",
            "2",
            "--placement",
            "off",
            "--dir",
        ])
        .arg(root.path().join("ponder"))
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["report"]["ponder"], true);
    assert_eq!(value["report"]["games_completed"], 1);
    assert_eq!(value["report"]["faults"]["engine_a"], 0);
    assert_eq!(value["report"]["faults"]["engine_b"], 0);
}

/// An adjudication parameter without its enabling flag is a visible refusal,
/// never a silently ignored setting.
#[test]
fn adjudication_parameters_require_their_enabling_flag() {
    for (command, arguments) in [
        ("match", vec!["--draw-move", "30"]),
        ("match", vec!["--draw-moves", "4"]),
        ("match", vec!["--draw-score-cp", "5"]),
        ("match", vec!["--resign-moves", "4"]),
        ("match", vec!["--resign-score-cp", "900"]),
        ("match", vec!["--one-sided-resign-adjudication"]),
    ] {
        let mut invocation = cli();
        invocation.args([command, "--games", "1", "a", "b"]);
        invocation.args(&arguments);
        invocation.args(["--dry-run", "--json"]);
        let output = invocation.output().unwrap();
        assert!(
            !output.status.success(),
            "{command} {arguments:?} was accepted without its enabling flag"
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("adjudication"),
            "{command} {arguments:?} refusal does not name the missing enabling flag: {stderr}"
        );
    }
}

#[test]
fn fixed_match_resolves_direct_per_side_cpu_controls() {
    let output = cli()
        .args([
            "match",
            "--games",
            "1",
            "missing-a",
            "missing-b",
            "--a-cores",
            "0",
            "--b-cores",
            "1",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let slots = &value["resolved_configuration"]["execution"]["slots"];
    assert_eq!(slots[0]["engine_a"]["allocation"]["cpus"][0]["number"], 0);
    assert_eq!(slots[0]["engine_b"]["allocation"]["cpus"][0]["number"], 1);
}

#[test]
fn fixed_match_pairs_optional_book_openings_and_reports_reuse() {
    let root = tempfile::tempdir().unwrap();
    let book = root.path().join("openings.epd");
    std::fs::write(
        &book,
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -\n\
rnbqkb1r/pppppppp/5n2/8/8/5N2/PPPPPPPP/RNBQKB1R w KQkq -\n",
    )
    .unwrap();
    let fixture = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let output = cli()
        .args(["match", "--games", "5"])
        .arg(fixture)
        .arg(fixture)
        .arg("--dir")
        .arg(root.path().join("run"))
        .arg("--book")
        .arg(&book)
        .args([
            "--book-start",
            "0",
            "--seed",
            "42",
            "--max-engine-faults",
            "5",
            "--book-wrap",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &value["report"];
    assert_eq!(report["master_seed"], 42);
    assert_eq!(report["master_seed_generated"], false);
    assert_eq!(report["openings"]["mode"], "book");
    assert_eq!(report["openings"]["scheduled_openings"], 3);
    assert_eq!(report["openings"]["wrap"], true);
    assert_eq!(report["openings"]["reused_openings"], 1);
    assert_eq!(report["games"][0]["opening"]["book_index"], 0);
    assert_eq!(report["games"][1]["opening"]["book_index"], 0);
    assert_eq!(report["games"][2]["opening"]["book_index"], 1);
    assert_eq!(report["games"][3]["opening"]["book_index"], 1);
    assert_eq!(report["games"][4]["opening"]["book_index"], 0);
}

#[test]
fn inspect_launch_failure_is_nonzero_and_diagnostic_on_stderr_in_both_formats() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-uci-engine");
    for format in [None, Some("--json")] {
        let output = cli()
            .args(["engine", "inspect"])
            .args(format)
            .arg(&missing)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{format:?}");
        assert!(output.stdout.is_empty(), "{format:?}");
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("engine inspect failed"),
            "{format:?}"
        );
    }
}

#[test]
fn dry_run_resolves_a_missing_engine_without_launching_it() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-uci-engine");
    let output = cli()
        .args(["--json", "engine", "inspect", "--dry-run"])
        .arg(&missing)
        .args([
            "--engine-arg=--uci",
            "--env",
            "MODE=test",
            "--option",
            "Hash=32",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["type"], "dry-run");
    assert_eq!(value["command"], "engine-inspect");
    assert_eq!(value["invocations"][0]["arguments"][0], "--uci");
    assert_eq!(value["invocations"][0]["environment"]["MODE"], "test");
    assert!(value["config_sha256"].as_str().unwrap().len() == 64);
    assert!(
        value["resolved_configuration"]["engine"]["executable"]
            .as_str()
            .unwrap()
            .contains("missing-uci-engine")
    );
}

#[test]
fn dry_run_is_rejected_for_read_only_commands() {
    for arguments in [
        vec!["capabilities", "--dry-run", "--json"],
        vec!["self-test", "--dry-run", "--json"],
        vec!["status", "--dry-run", "--json", "missing-run"],
    ] {
        let output = cli().args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("not meaningful")
        );
    }
}

#[test]
fn capabilities_reports_platform_state_in_strict_json() {
    let output = cli().args(["capabilities", "--json"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "capabilities");
    assert_eq!(value["report"]["schema_version"], 2);
    assert_eq!(value["report"]["platform"], std::env::consts::OS);
    assert!(matches!(
        value["report"]["topology"]["status"].as_str(),
        Some("available" | "unavailable")
    ));
    assert!(matches!(
        value["report"]["hard_affinity"]["level"].as_str(),
        Some("enforced" | "unavailable")
    ));
}

#[test]
fn capabilities_text_is_human_readable() {
    let output = cli().arg("capabilities").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for heading in [
        "platform:",
        "topology:",
        "allowed logical CPUs:",
        "core class / NUMA:",
        "last-level cache domains:",
        "hard affinity:",
    ] {
        assert!(stdout.contains(heading), "missing {heading} in {stdout}");
    }
    assert!(output.stderr.is_empty());
}

/// Run an executable this process has just written, tolerating `ETXTBSY`.
///
/// Linux refuses to `execve` a file that any process still holds open for
/// writing. `cargo test` runs these tests on threads of one process, so a
/// thread that spawns a child while another thread is copying inherits that
/// copy's write descriptor and keeps the file busy until it execs. Our own
/// copy is complete and closed before we get here; the descriptor keeping it
/// busy belongs to someone else and is gone within moments.
///
/// So this waits the condition out rather than treating it as a failure, and
/// gives up loudly if it never clears. Only tests that execute a file they
/// just wrote need it — an engine a user points us at is not being written by
/// us, and `ETXTBSY` there is a real spawn fault to report.
fn run_freshly_copied(command: impl Fn() -> Command) -> std::process::Output {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut attempts = 0_u32;
    loop {
        attempts += 1;
        match command().output() {
            Ok(output) => return output,
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => {
                panic!("could not run the copied executable after {attempts} attempts: {error}")
            }
        }
    }
}

#[test]
fn copied_executable_passes_headless_self_test_in_isolated_directory() {
    let root = tempfile::tempdir().unwrap();
    let source = std::path::Path::new(env!("CARGO_BIN_EXE_colosseum-cli"));
    let copied = root.path().join(if cfg!(windows) {
        "colosseum-cli.exe"
    } else {
        "colosseum-cli"
    });
    std::fs::copy(source, &copied).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&copied).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&copied, permissions).unwrap();
    }
    let output = run_freshly_copied(|| {
        let mut command = Command::new(&copied);
        command
            .args(["self-test", "--json"])
            .current_dir(root.path());
        command
    });
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["type"], "self-test");
    assert_eq!(value["report"]["success"], true);
    assert_eq!(value["report"]["checks"].as_array().unwrap().len(), 5);
}

/// `--ponder` reaches the configuration and every engine's `Ponder` option on
/// the commands no golden file runs with it, and is the only way to set it.
#[test]
fn ponder_is_recorded_by_every_command_and_set_by_its_flag_alone() {
    let root = tempfile::tempdir().unwrap();
    let tune = root.path().join("tune.toml");
    std::fs::write(
        &tune,
        "[[parameters]]\nname = \"Hash\"\ninitial = 16\nmin = 1\nmax = 64\nc_end = 1.0\n",
    )
    .unwrap();
    let engine = env!("CARGO_BIN_EXE_colosseum-uci-fixture");
    let commands: [&[&str]; 3] = [
        &["calibrate", engine, engine],
        &["tournament", "run", "--engine", "a", "--engine", "b"],
        &[
            "spsa",
            "a",
            "--r-end",
            "0.002",
            "--tune",
            tune.to_str().unwrap(),
        ],
    ];
    for command in commands {
        let output = cli()
            .args(command)
            .args(["--ponder", "--cores-per-engine", "1", "--dry-run", "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{command:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["resolved_configuration"]["ponder"], true);
        for engine in value["invocations"].as_array().unwrap() {
            assert_eq!(engine["options"]["Ponder"]["value"], true, "{command:?}");
        }
    }

    let by_option = cli()
        .args([
            "match",
            "a",
            "b",
            "--games",
            "2",
            "--a-option",
            "Ponder=true",
        ])
        .arg("--dry-run")
        .output()
        .unwrap();
    assert_eq!(by_option.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&by_option.stderr).contains("controlled by --ponder"));
}
