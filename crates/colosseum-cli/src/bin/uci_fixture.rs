//! Fixture UCI engine whose options make it slow, crash, hang or play a script.

use std::io::{BufRead, Write};
use std::time::Duration;

#[derive(Debug, Default)]
struct FixtureArgs {
    sleep_ms: u64,
    /// Busy-wait this long on each `go`, using CPU as a search does.
    busy_ms: u64,
    crash_on_go: bool,
    hang_on_go: bool,
    legal_sequence: bool,
    append_pid_file: bool,
    pid_file: Option<std::path::PathBuf>,
    /// Delay before answering `uci`: a slow start-up.
    uciok_after_ms: u64,
    /// Append every command received here, after this process's identifier.
    log_commands: Option<std::path::PathBuf>,
    /// Live on for ten minutes after the input closes without a `quit`.
    ignore_closed_input: bool,
    /// Delay between `quit` and the exit: a slow shutdown.
    exit_after_quit_ms: u64,
    /// A search in timed phases. Each line is flushed as it is written, so each
    /// delay falls in exactly one round-trip phase.
    phases: Option<Phases>,
    /// Scripted games, one per line as `START | MOVE MOVE …`, where START is a
    /// FEN or `startpos`. The fixture plays the script's next move.
    script: Option<std::path::PathBuf>,
    /// The replies a scripted engine predicts, as a script of the same form:
    /// after each move it names this script's next one. It then ponders until
    /// `ponderhit` or `stop`.
    hints: Option<std::path::PathBuf>,
    /// Answer `go ponder` at once, then add a line to this file.
    early_bestmove: Option<std::path::PathBuf>,
    /// Make the n-th answer only when the file of `early_bestmove` has n lines,
    /// so the opponent's early `bestmove` is out before this engine moves.
    after_early_bestmove: Option<std::path::PathBuf>,
    /// The node count a scripted or legal-sequence search reports, whatever its
    /// `go` allowed; one by default.
    reported_nodes: Option<u64>,
    /// Be a planted load instead of an engine: spin this long, on `spin_cpu`
    /// where the platform pins, then exit.
    spin_ms: Option<u64>,
    spin_cpu: Option<u32>,
    /// On a position whose command contains this text, each search reports a
    /// different node count and every other search a different move: a
    /// nondeterministic engine.
    vary_on: Option<String>,
    no_info: bool,
}

#[derive(Debug, Default, Clone, Copy)]
struct Phases {
    first_info_ms: u64,
    between_info_ms: u64,
    bestmove_after_info_ms: u64,
    report_time_ms: u64,
    /// Write a line over the protocol's length limit just before `bestmove`.
    overlong_before_bestmove: bool,
}

fn arguments() -> FixtureArgs {
    let mut parsed = FixtureArgs::default();
    for argument in std::env::args().skip(1) {
        if let Some(value) = argument.strip_prefix("--sleep-ms=") {
            parsed.sleep_ms = value.parse().expect("--sleep-ms needs an integer");
        } else if let Some(value) = argument.strip_prefix("--busy-ms=") {
            parsed.busy_ms = value.parse().expect("--busy-ms needs an integer");
        } else if argument == "--crash-on-go" {
            parsed.crash_on_go = true;
        } else if argument == "--hang-on-go" {
            parsed.hang_on_go = true;
        } else if argument == "--ignore-closed-input" {
            parsed.ignore_closed_input = true;
        } else if argument == "--legal-sequence" {
            parsed.legal_sequence = true;
        } else if argument == "--overlong-before-bestmove" {
            parsed
                .phases
                .get_or_insert_with(Phases::default)
                .overlong_before_bestmove = true;
        } else if argument == "--append-pid-file" {
            parsed.append_pid_file = true;
        } else if let Some(value) = argument.strip_prefix("--pid-file=") {
            parsed.pid_file = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--script=") {
            parsed.script = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--hints=") {
            parsed.hints = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--early-bestmove=") {
            parsed.early_bestmove = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--after-early-bestmove=") {
            parsed.after_early_bestmove = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--reported-nodes=") {
            parsed.reported_nodes = Some(value.parse().expect("--reported-nodes needs an integer"));
        } else if let Some(value) = argument.strip_prefix("--spin-ms=") {
            parsed.spin_ms = Some(value.parse().expect("--spin-ms needs an integer"));
        } else if let Some(value) = argument.strip_prefix("--spin-cpu=") {
            parsed.spin_cpu = Some(value.parse().expect("--spin-cpu needs an integer"));
        } else if let Some(value) = argument.strip_prefix("--vary-on=") {
            parsed.vary_on = Some(value.to_owned());
        } else if argument == "--no-info" {
            parsed.no_info = true;
        } else if argument == "__uci-stub" {
            // The CLI's own stub needs this argument, so a run made with the
            // stub can start the fixture in its place.
        } else if let Some(value) = argument.strip_prefix("--log-commands=") {
            parsed.log_commands = Some(value.into());
        } else if let Some(value) = argument.strip_prefix("--uciok-after-ms=") {
            parsed.uciok_after_ms = value.parse().expect("--uciok-after-ms needs an integer");
        } else if let Some(value) = argument.strip_prefix("--exit-after-quit-ms=") {
            parsed.exit_after_quit_ms = value
                .parse()
                .expect("--exit-after-quit-ms needs an integer");
        } else if let Some((name, value)) = argument
            .strip_prefix("--")
            .and_then(|rest| rest.split_once('='))
            .filter(|(name, _)| {
                matches!(
                    *name,
                    "first-info-ms"
                        | "between-info-ms"
                        | "bestmove-after-info-ms"
                        | "report-time-ms"
                )
            })
        {
            let value = value.parse().expect("a phase delay needs an integer");
            let phases = parsed.phases.get_or_insert_with(Phases::default);
            match name {
                "first-info-ms" => phases.first_info_ms = value,
                "between-info-ms" => phases.between_info_ms = value,
                "bestmove-after-info-ms" => phases.bestmove_after_info_ms = value,
                _ => phases.report_time_ms = value,
            }
        } else {
            panic!("unknown fixture argument: {argument}");
        }
    }
    parsed
}

fn main() -> std::io::Result<()> {
    let arguments = arguments();
    if let Some(millis) = arguments.spin_ms {
        if let Some(cpu) = arguments.spin_cpu
            && cfg!(any(windows, target_os = "linux"))
        {
            colosseum_engine::apply_process_affinity(
                std::process::id(),
                &colosseum_application::CpuAllocation::Enforced(vec![cpu.into()]),
            )
            .map_err(std::io::Error::other)?;
        }
        let until = std::time::Instant::now() + Duration::from_millis(millis);
        while std::time::Instant::now() < until {
            std::hint::spin_loop();
        }
        return Ok(());
    }
    if let Some(path) = &arguments.pid_file {
        if arguments.append_pid_file {
            use std::fs::OpenOptions;
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            writeln!(file, "{}", std::process::id())?;
        } else {
            std::fs::write(path, std::process::id().to_string())?;
        }
    }
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut searching = false;
    let mut pondering = false;
    let mut position = String::from("position startpos");
    let mut command_log = match &arguments.log_commands {
        Some(path) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?,
        ),
        None => None,
    };
    let mut searches = 0_u64;
    let script = match &arguments.script {
        Some(path) => read_script(path)?,
        None => Vec::new(),
    };
    let hints = match &arguments.hints {
        Some(path) => read_script(path)?,
        None => Vec::new(),
    };
    for line in stdin.lock().lines() {
        let line = line?;
        let line = line.trim();
        if let Some(log) = command_log.as_mut() {
            // One write per line: engines of several slots append to one log,
            // and partial writes would interleave.
            log.write_all(format!("{} {line}\n", std::process::id()).as_bytes())?;
        }
        match line {
            "uci" => {
                std::thread::sleep(Duration::from_millis(arguments.uciok_after_ms));
                writeln!(stdout, "id name Colosseum path-only fixture")?;
                writeln!(stdout, "id author Colosseum")?;
                writeln!(
                    stdout,
                    "option name Hash type spin default 16 min 1 max 1024"
                )?;
                writeln!(stdout, "uciok")?;
            }
            "isready" => writeln!(stdout, "readyok")?,
            "quit" => {
                std::thread::sleep(Duration::from_millis(arguments.exit_after_quit_ms));
                return Ok(());
            }
            "stop" if searching => {
                writeln!(stdout, "bestmove e2e4")?;
                searching = false;
            }
            "stop" | "ponderhit" if pondering => {
                pondering = false;
                searches += 1;
                write_scripted_bestmove(
                    &mut stdout,
                    &arguments,
                    [&script, &hints],
                    &position,
                    searches,
                )?;
            }
            _ if line.starts_with("go ponder ") => match &arguments.early_bestmove {
                Some(path) => {
                    searches += 1;
                    write_scripted_bestmove(
                        &mut stdout,
                        &arguments,
                        [&script, &hints],
                        &position,
                        searches,
                    )?;
                    stdout.flush()?;
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)?;
                    file.write_all(b"early\n")?;
                }
                None => pondering = true,
            },
            _ if line.starts_with("position ") => position = line.to_owned(),
            _ if line.starts_with("go ") && line.contains("movetime 10000") => {
                searching = true;
            }
            _ if line.starts_with("go ") => {
                if arguments.crash_on_go {
                    std::process::exit(19);
                }
                if arguments.hang_on_go {
                    searching = true;
                    continue;
                }
                std::thread::sleep(Duration::from_millis(arguments.sleep_ms));
                let spin = std::time::Instant::now();
                while spin.elapsed() < Duration::from_millis(arguments.busy_ms) {
                    std::hint::spin_loop();
                }
                if let Some(phases) = arguments.phases {
                    write_timed_search(&mut stdout, phases)?;
                }
                searches += 1;
                let varies = arguments
                    .vary_on
                    .as_deref()
                    .is_some_and(|text| position.contains(text));
                let nodes =
                    arguments.reported_nodes.unwrap_or(1) + if varies { searches } else { 0 };
                if varies && searches.is_multiple_of(2) {
                    writeln!(stdout, "info depth 1 nodes {nodes} score cp 0")?;
                    writeln!(stdout, "bestmove d2d4")?;
                } else if arguments.no_info {
                    writeln!(stdout, "bestmove e2e4")?;
                } else if arguments.script.is_some() {
                    write_scripted_bestmove(
                        &mut stdout,
                        &arguments,
                        [&script, &hints],
                        &position,
                        searches,
                    )?;
                } else if arguments.legal_sequence {
                    write_legal_bestmove(
                        &mut stdout,
                        &position,
                        arguments.phases.is_none().then_some(nodes),
                    )?;
                } else {
                    writeln!(stdout, "bestmove e2e4")?;
                }
            }
            _ => {}
        }
        stdout.flush()?;
    }
    if arguments.ignore_closed_input {
        std::thread::sleep(Duration::from_secs(600));
    }
    Ok(())
}

fn write_timed_search(output: &mut impl Write, phases: Phases) -> std::io::Result<()> {
    std::thread::sleep(Duration::from_millis(phases.first_info_ms));
    writeln!(output, "info depth 1 time 0 nodes 1 score cp 0")?;
    output.flush()?;
    std::thread::sleep(Duration::from_millis(phases.between_info_ms));
    writeln!(
        output,
        "info depth 2 time {} nodes 2 score cp 0",
        phases.report_time_ms
    )?;
    output.flush()?;
    std::thread::sleep(Duration::from_millis(phases.bestmove_after_info_ms));
    if phases.overlong_before_bestmove {
        writeln!(output, "info string {}", "x".repeat(70 * 1024))?;
    }
    Ok(())
}

/// The next move of a fixed legal line, after an `info` with `nodes` if given.
fn write_legal_bestmove(
    output: &mut impl Write,
    position: &str,
    info_nodes: Option<u64>,
) -> std::io::Result<()> {
    let moves = position
        .split_once(" moves ")
        .map_or(0, |(_, moves)| moves.split_whitespace().count());
    let best = ["e2e4", "e7e5", "g1f3", "b8c6", "f1b5"]
        .get(moves)
        .copied()
        .unwrap_or("0000");
    if let Some(nodes) = info_nodes {
        writeln!(output, "info depth 1 nodes {nodes} score cp 0")?;
    }
    writeln!(output, "bestmove {best}")
}

/// A scripted game: its start, as [`script_start`] gives it, and its moves.
type ScriptedGame = (String, Vec<String>);

fn read_script(path: &std::path::Path) -> std::io::Result<Vec<ScriptedGame>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .filter_map(|line| line.split_once('|'))
        .map(|(start, moves)| {
            (
                script_start(start),
                moves.split_whitespace().map(str::to_owned).collect(),
            )
        })
        .collect())
}

/// The form start positions are compared in: placement, side, castling and en
/// passant, without the move counters.
fn script_start(start: &str) -> String {
    start
        .split_whitespace()
        .take(4)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The script's next move, and the hint after it if there are hints. `answers`
/// counts this one, for the wait of `after_early_bestmove`.
fn write_scripted_bestmove(
    output: &mut impl Write,
    arguments: &FixtureArgs,
    [script, hints]: [&[ScriptedGame]; 2],
    position: &str,
    answers: u64,
) -> std::io::Result<()> {
    if let Some(path) = &arguments.after_early_bestmove {
        while std::fs::read_to_string(path).map_or(0, |text| text.lines().count() as u64) < answers
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The early answer is in the pipe. A busy harness still needs a moment
        // to read it before this answer makes it send the next command.
        std::thread::sleep(Duration::from_millis(50));
    }
    let nodes = arguments.reported_nodes.unwrap_or(1);
    writeln!(output, "info depth 1 nodes {nodes} score cp 0")?;
    let best = scripted_move(script, position, 0);
    if arguments.hints.is_some() {
        writeln!(
            output,
            "bestmove {best} ponder {}",
            scripted_move(hints, position, 1)
        )
    } else {
        writeln!(output, "bestmove {best}")
    }
}

/// The scripted move `ahead` half-moves after the next one.
fn scripted_move(script: &[ScriptedGame], position: &str, ahead: usize) -> String {
    let rest = position.strip_prefix("position ").unwrap_or(position);
    let (start, moves) = rest.split_once(" moves ").unwrap_or((rest, ""));
    let start = script_start(start.strip_prefix("fen ").unwrap_or(start));
    let played = moves.split_whitespace().count();
    script
        .iter()
        .find(|(scripted, _)| *scripted == start)
        .and_then(|(_, moves)| moves.get(played + ahead).cloned())
        .unwrap_or_else(|| "0000".into())
}
