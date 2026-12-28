//! Engine processes kept per slot from game to game. The fixture logs every
//! command with its process identifier: that shows how many processes each side
//! ran, the options each received and the `ucinewgame` count.

use std::path::Path;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"))
}

fn cli() -> Command {
    crate::cli_command()
}

fn match_command(run: &Path, games: u32, extra: &[String]) -> Command {
    let mut command = cli();
    command
        .args(["match", "--games", &games.to_string()])
        .arg(fixture())
        .arg(fixture())
        .args([
            "--a-engine-arg=--legal-sequence",
            "--b-engine-arg=--legal-sequence",
            // Inside the fixture's scripted moves, so no game ends in a fault.
            "--max-moves",
            "2",
            "--seed",
            "7",
            "--concurrency",
            "1",
            "--placement",
            "off",
            "--max-engine-faults",
            "100",
            "--json",
        ])
        .args(extra)
        .arg("--dir")
        .arg(run);
    command
}

fn succeeded(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commands(log: &Path) -> Vec<(u32, String)> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.split_once(' ')?;
            Some((pid.parse().ok()?, command.to_owned()))
        })
        .collect()
}

/// Processes that wrote a log, counted by handshake: the system may reuse the
/// identifier of a process that has exited.
fn processes(log: &[(u32, String)]) -> usize {
    count(log, "uci")
}

fn count(log: &[(u32, String)], command: &str) -> usize {
    log.iter().filter(|(_, line)| line == command).count()
}

#[test]
fn a_slot_keeps_its_engines_for_the_whole_match_and_resends_only_changed_options() {
    let root = tempfile::tempdir().unwrap();
    let play = |name: &str, mode: &str| {
        let (a_log, b_log) = (
            root.path().join(format!("{name}-a.log")),
            root.path().join(format!("{name}-b.log")),
        );
        let output = match_command(
            &root.path().join(name),
            3,
            &[
                format!("--a-engine-arg=--log-commands={}", a_log.display()),
                format!("--b-engine-arg=--log-commands={}", b_log.display()),
                "--a-option".into(),
                "Hash=32".into(),
                "--engine-processes".into(),
                mode.into(),
            ],
        )
        .output()
        .unwrap();
        succeeded(&output);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["report"]["games_completed"], 3, "{report}");
        (commands(&a_log), commands(&b_log))
    };

    let (a, b) = play("kept", "per-slot");
    // One process per side for three games, and the option sent only once. A
    // starts once more before the games, to be asked for its options.
    assert_eq!((processes(&a), processes(&b)), (2, 1));
    assert_eq!(count(&a, "ucinewgame"), 3);
    assert_eq!(count(&a, "setoption name Hash value 32"), 1);
    assert_eq!(count(&b, "ucinewgame"), 3);

    let (a, b) = play("fresh", "per-game");
    assert_eq!((processes(&a), processes(&b)), (4, 3));
    assert_eq!(count(&a, "setoption name Hash value 32"), 3);

    let resolved: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("kept").join("resolved-config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(resolved["engine_processes"], "per-slot", "{resolved}");
}

#[test]
fn an_engine_that_faults_is_replaced_and_its_opponent_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let (a_log, b_log) = (root.path().join("a.log"), root.path().join("b.log"));
    let output = match_command(
        &root.path().join("run"),
        2,
        &[
            format!("--a-engine-arg=--log-commands={}", a_log.display()),
            format!("--b-engine-arg=--log-commands={}", b_log.display()),
            "--b-engine-arg=--crash-on-go".into(),
        ],
    )
    .output()
    .unwrap();
    succeeded(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["report"]["faults"]["engine_b"], 2, "{report}");
    // B crashed in every game and was replaced; A played both in one process.
    assert_eq!(processes(&commands(&b_log)), 2);
    assert_eq!(processes(&commands(&a_log)), 1);
}

fn read_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Engine A never answers its search and has a ten-minute move time, so only
/// the kill can end the two processes.
#[test]
fn engines_are_reaped_when_the_harness_is_killed_whether_kept_or_per_game() {
    let root = tempfile::tempdir().unwrap();
    for mode in ["per-slot", "per-game"] {
        let pid_files = [
            root.path().join(format!("{mode}-a.pid")),
            root.path().join(format!("{mode}-b.pid")),
        ];
        let mut child = match_command(
            &root.path().join(mode),
            1,
            &[
                "--a-engine-arg=--hang-on-go".into(),
                // The harness must end them, not the end of their input.
                "--a-engine-arg=--ignore-closed-input".into(),
                "--b-engine-arg=--ignore-closed-input".into(),
                format!("--a-engine-arg=--pid-file={}", pid_files[0].display()),
                format!("--b-engine-arg=--pid-file={}", pid_files[1].display()),
                "--a-movetime-ms".into(),
                "600000".into(),
                "--b-movetime-ms".into(),
                "600000".into(),
                "--engine-processes".into(),
                mode.into(),
            ],
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
        // Each engine writes its pid file as it starts. The deadline only
        // guards against a hung run.
        let deadline = Instant::now() + Duration::from_secs(600);
        let pids = loop {
            if let [Some(a), Some(b)] = pid_files.each_ref().map(|path| read_pid(path)) {
                break [a, b];
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "{mode}: the match ended before both engines started"
            );
            assert!(
                Instant::now() < deadline,
                "{mode}: no engines started within ten minutes: the run hung"
            );
            thread::sleep(Duration::from_millis(10));
        };
        child.kill().unwrap();
        child.wait().unwrap();
        // The operating system ends them after the kill. An engine it missed
        // would never exit, so two minutes is enough on any host.
        let deadline = Instant::now() + Duration::from_secs(120);
        while pids.iter().any(|pid| colosseum_uci::process_is_alive(*pid)) {
            assert!(
                Instant::now() < deadline,
                "{mode}: engines {pids:?} outlived the harness"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A tournament of `participants` fixture engines, each with its own command
/// log.
fn tournament_command(
    root: &Path,
    name: &str,
    participants: usize,
    games_per_pair: u32,
    cycles: u32,
    mode: &str,
) -> (Command, Vec<std::path::PathBuf>) {
    let logs = (1..=participants)
        .map(|index| root.join(format!("{name}-{index}.log")))
        .collect::<Vec<_>>();
    let mut command = cli();
    command.args(["tournament", "run"]);
    for _ in 0..participants {
        command.arg("--engine").arg(fixture());
    }
    for (index, log) in logs.iter().enumerate() {
        command.arg(format!(
            "--engine-arg-at={}:--log-commands={}",
            index + 1,
            log.display()
        ));
    }
    command
        .args([
            "--engine-arg=--legal-sequence",
            "--max-moves",
            "2",
            "--games-per-pair",
            &games_per_pair.to_string(),
            "--cycles",
            &cycles.to_string(),
            "--seed",
            "7",
            "--concurrency",
            "1",
            "--placement",
            "off",
            "--engine-processes",
            mode,
            "--json",
            "--dir",
        ])
        .arg(root.join(name));
    (command, logs)
}

#[test]
fn a_tournament_slot_keeps_its_engines_across_games_unless_asked_not_to() {
    let root = tempfile::tempdir().unwrap();
    let play = |mode: &str| {
        let (mut command, logs) = tournament_command(root.path(), mode, 2, 2, 3, mode);
        let output = command.output().unwrap();
        succeeded(&output);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let games = report["report"]["games"].as_array().unwrap();
        assert_eq!(games.len(), 6, "{report}");
        assert!(games.iter().all(|game| game["fault"].is_null()), "{report}");
        logs.iter().map(|log| commands(log)).collect::<Vec<_>>()
    };

    // Six games with alternating colours, one process per participant.
    for log in play("per-slot") {
        assert_eq!(processes(&log), 1);
        assert_eq!(count(&log, "uci"), 1);
        assert_eq!(count(&log, "ucinewgame"), 6);
    }
    for log in play("per-game") {
        assert_eq!(processes(&log), 6, "{log:?}");
    }

    let resolved: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("per-slot").join("resolved-config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(resolved["engine_processes"], "per-slot", "{resolved}");
}

#[test]
fn a_tournament_slot_hands_each_participant_its_own_kept_engine() {
    let root = tempfile::tempdir().unwrap();
    // On one slot an encounter's second game reuses both engines, and a
    // participant in two consecutive encounters keeps its engine whatever its
    // colour.
    let (mut command, logs) = tournament_command(root.path(), "run", 3, 2, 1, "per-slot");
    let output = command.output().unwrap();
    succeeded(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut started = 0;
    for log in logs.iter().map(|log| commands(log)) {
        assert_eq!(count(&log, "ucinewgame"), 4, "{report}");
        assert!(processes(&log) <= 2, "{log:?}");
        started += processes(&log);
    }
    // Of three consecutive encounters at most one participant misses the middle
    // one, so at most four processes start.
    assert!(started <= 4, "{started} processes for 12 engine-games");
}

/// Engines of several slots log to one file. A line written in pieces would
/// interleave with another engine's.
#[test]
fn engines_logging_to_one_file_keep_every_line_whole() {
    use std::io::Write;
    const ENGINES: usize = 6;
    const COMMANDS: usize = 400;
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("commands.log");
    let fixture = Path::new(env!("CARGO_BIN_EXE_colosseum-uci-fixture"));
    let mut engines = (0..ENGINES)
        .map(|_| {
            std::process::Command::new(fixture)
                .arg(format!("--log-commands={}", log.display()))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>();
    // All commands are sent at once, so the engines log at the same time.
    let script = format!(
        "{}quit\n",
        "position startpos moves e2e4\n".repeat(COMMANDS)
    );
    for engine in &mut engines {
        engine
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
    }
    let pids = engines
        .iter_mut()
        .map(|engine| {
            assert!(engine.wait().unwrap().success());
            engine.id().to_string()
        })
        .collect::<Vec<_>>();
    let text = std::fs::read_to_string(&log).unwrap();
    for line in text.lines() {
        let (pid, command) = line.split_once(' ').unwrap_or(("", line));
        assert!(
            pids.iter().any(|known| known == pid)
                && (command == "position startpos moves e2e4" || command == "quit"),
            "a broken log line: {line:?}"
        );
    }
    assert_eq!(text.lines().count(), ENGINES * (COMMANDS + 1));
}
