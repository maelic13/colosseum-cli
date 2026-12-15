//! A stopped tune abandons its mini-match when asked.
//!
//! Each case runs the whole `spsa` command on a real run directory with the
//! cancellation a console interrupt triggers. Iterations that commit play
//! instant synthetic games, whose results move the centres; the mini-match to
//! abandon plays the fixture engine, which thinks for ten minutes a move, so
//! it ends only by being abandoned. Which games are synthetic is not part of
//! a run's identity, so one run directory takes both.
//!
//! What is timed is only what the tests claim: that an abandoned run ends long
//! before the move it abandoned would have, measured from the interrupt. How
//! long a busy host takes to start the first game is not timed; a run that
//! ends before any search, or never starts one, fails with its logs.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use serde_json::Value;

use crate::cancellation::Cancellation;
use crate::composition::{CANCELLED_EXIT_CODE, Cli, Command};

use super::run_spsa_command;

const ITERATIONS: u32 = 6;
const GAMES_PER_ITERATION: u32 = 4;
const THINKING: Duration = Duration::from_secs(600);
/// An abandoned run must end before this, measured from the interrupt: a
/// quarter of the fixture's move, so a run that waited for the move instead of
/// abandoning it cannot pass, and minutes of margin for a slow host's process
/// teardown and final writes.
const ABANDONED_WITHIN: Duration = Duration::from_secs(150);
/// Not a measurement: how long a run may take to reach its first search before
/// the test gives up and reports it as hung, with its logs.
const HANG_GUARD: Duration = Duration::from_secs(600);

/// The fixture engine, in the profile directory this test executable is
/// somewhere under. Cargo names it to integration tests only, and builds it
/// with them.
fn fixture() -> PathBuf {
    let name = format!("colosseum-uci-fixture{}", std::env::consts::EXE_SUFFIX);
    let test = std::env::current_exe().unwrap();
    test.ancestors()
        .map(|directory| directory.join(&name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no {name} above {}: run the suite with --all-targets",
                test.display()
            )
        })
}

struct Tune {
    root: tempfile::TempDir,
}

impl Tune {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("tune.toml"),
            "[[parameters]]\nname = \"Hash\"\ninitial = 500\nmin = 1\nmax = 1024\nc_end = 8.0\n",
        )
        .unwrap();
        Self { root }
    }

    fn run(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// What every fixture process was sent.
    fn command_log(&self) -> PathBuf {
        self.root.path().join("commands.log")
    }

    async fn play(&self, run: &Path, synthetic: bool, cancellation: Cancellation) -> ExitCode {
        let path = |path: &Path| path.display().to_string();
        let mut arguments = vec![
            "colosseum-cli".to_owned(),
            "spsa".into(),
            path(&fixture()),
            format!("--engine-arg=--sleep-ms={}", THINKING.as_millis()),
            format!("--engine-arg=--log-commands={}", path(&self.command_log())),
            "--tune".into(),
            path(&self.root.path().join("tune.toml")),
            "--r-end=0.1".into(),
            format!("--iterations={ITERATIONS}"),
            format!("--games-per-iteration={GAMES_PER_ITERATION}"),
            "--concurrency=2".into(),
            "--depth=1".into(),
            "--seed=7".into(),
            // The synchronous tune: one mini-match in flight, and a stop
            // that commits nothing more. The overlapped tune's stops are the
            // driver's `overlap_tests`.
            "--overlap=0".into(),
            "--dir".into(),
            path(run),
        ];
        if synthetic {
            arguments.push("--__synthetic-games".into());
        }
        let Command::Spsa(command) = Cli::try_parse_from(arguments).unwrap().command else {
            panic!("the arguments name the spsa command");
        };
        Box::pin(run_spsa_command(*command, true, false, cancellation)).await
    }

    /// Wait until an engine is searching: a game is in flight.
    async fn searching(&self) {
        let searched = |log: String| {
            log.lines().any(|line| {
                line.split_once(' ')
                    .is_some_and(|(_, command)| command.starts_with("go "))
            })
        };
        while !searched(std::fs::read_to_string(self.command_log()).unwrap_or_default()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// What a failure needs to explain itself: the run's own log and every
    /// command the engines were sent.
    fn logs(&self, run: &Path) -> String {
        let read = |path: PathBuf| {
            std::fs::read_to_string(&path)
                .unwrap_or_else(|error| format!("<{} unreadable: {error}>", path.display()))
        };
        format!(
            "run.log:\n{}\ncommands.log:\n{}",
            read(run.join("run.log")),
            read(self.command_log())
        )
    }
}

fn read_json(path: PathBuf) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn driver_report(run: &Path) -> Value {
    read_json(run.join("result.json"))["driver"].clone()
}

/// The game numbers in the journal, in the order they were committed.
fn journalled(run: &Path) -> Vec<u32> {
    std::fs::read(run.join("games.jsonl"))
        .map(|bytes| {
            crate::journal::read_journal_bytes(&bytes)
                .iter()
                .map(|record| record.number)
                .collect()
        })
        .unwrap_or_default()
}

/// Commit `committed` iterations, abandon the next one's mini-match with
/// `interrupt` while its games are in flight, and resume to the end. Returns
/// how long the run took to end once interrupted.
async fn abandon_after(
    committed: u32,
    cancellation: Cancellation,
    interrupt: impl Fn(&Cancellation),
) -> Duration {
    let tune = Tune::new();
    let whole = tune.run("whole");
    let code = tune.play(&whole, true, Cancellation::inactive()).await;
    assert_eq!(code, ExitCode::SUCCESS);
    let expected = driver_report(&whole);
    let centers = |iteration: &Value| iteration["centers_after"][0].as_f64().unwrap();
    assert!(
        expected["completed_iterations"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|pair| centers(&pair[0]) != centers(&pair[1])),
        "the tune never moves, so where it ends says nothing: {expected}"
    );

    let run = tune.run("stopped");
    if committed > 0 {
        let budget = Cancellation::inactive().with_unit_budget(u64::from(committed));
        let code = tune.play(&run, true, budget).await;
        assert_eq!(code, ExitCode::from(CANCELLED_EXIT_CODE));
    }
    let kept = (1..=committed * GAMES_PER_ITERATION).collect::<Vec<_>>();
    assert_eq!(journalled(&run), kept);

    // The run plays while the test watches for its first search; it is not
    // timed until the interrupt.
    let mut play = Box::pin(tune.play(&run, false, cancellation.clone()));
    tokio::select! {
        code = &mut play => panic!(
            "the run ended with {code:?} before any engine was sent a search\n{}",
            tune.logs(&run)
        ),
        reached = tokio::time::timeout(HANG_GUARD, tune.searching()) => {
            if reached.is_err() {
                panic!(
                    "no engine was sent a search within {HANG_GUARD:?}: the run hung\n{}",
                    tune.logs(&run)
                );
            }
        }
    }
    interrupt(&cancellation);
    let since = Instant::now();
    let Ok(code) = tokio::time::timeout(ABANDONED_WITHIN, play).await else {
        panic!(
            "the run did not end within {ABANDONED_WITHIN:?} of the interrupt: it waited for its mini-match\n{}",
            tune.logs(&run)
        );
    };
    let took = since.elapsed();

    assert_eq!(code, ExitCode::from(CANCELLED_EXIT_CODE));
    assert_eq!(
        read_json(run.join("run-record.json"))["status"],
        "cancelled"
    );
    assert_eq!(
        journalled(&run),
        kept,
        "a game of the abandoned mini-match was committed"
    );
    let stopped = driver_report(&run);
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        stopped["completed_iterations"].as_array().unwrap()[..],
        expected["completed_iterations"].as_array().unwrap()[..committed as usize]
    );

    let code = tune.play(&run, true, Cancellation::inactive()).await;
    assert_eq!(code, ExitCode::SUCCESS);
    let resumed = driver_report(&run);
    assert_eq!(resumed["final_centers"], expected["final_centers"]);
    assert_eq!(
        resumed["completed_iterations"],
        expected["completed_iterations"]
    );
    assert_eq!(
        journalled(&run),
        (1..=ITERATIONS * GAMES_PER_ITERATION).collect::<Vec<_>>()
    );
    took
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_end_of_the_grace_period_abandons_the_mini_match() {
    let grace = Duration::from_secs(1);
    let took = abandon_after(2, Cancellation::new(grace), Cancellation::request_stop).await;
    assert!(
        took >= grace.mul_f64(0.9),
        "the run ended {took:?} after the interrupt, with a grace period of {grace:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_interrupt_abandons_the_mini_match_at_once() {
    let interrupt_twice = |cancellation: &Cancellation| {
        cancellation.request_stop();
        cancellation.request_abandon();
    };
    // A grace period longer than the fixture's move: ending within
    // `ABANDONED_WITHIN` shows the second interrupt waited for neither.
    let took = abandon_after(2, Cancellation::new(2 * THINKING), interrupt_twice).await;
    assert!(
        took < ABANDONED_WITHIN,
        "the run ended {took:?} after the interrupt"
    );
}

/// With no iteration committed there are no tuned values to report, and the
/// run is cancelled and resumable all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_mini_match_is_abandoned_like_any_other() {
    let cancellation = Cancellation::new(2 * THINKING);
    let took = abandon_after(0, cancellation, Cancellation::request_abandon).await;
    assert!(
        took < ABANDONED_WITHIN,
        "the run ended {took:?} after the interrupt"
    );
}
