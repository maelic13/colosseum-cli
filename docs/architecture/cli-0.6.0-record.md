# Colosseum CLI 0.6.0 record: requests 1–22

The requests plan's steps 1–22, finished and published as CLI 0.6.0
(2026-12-16) with the requests 12.5–12.11 that were on `master` beside them
([record](requests-record.md)), moved here verbatim from
[`PLAN.md`](../../PLAN.md) §S8 when the release was prepared. A step keeps
its number; 10, 11 and 12 were refused. A reference to a plan section is to
the plan of its time: its §S5, the command specifications, is now
[`specification.md`](specification.md), with the same numbers.

## The adoption review

Before the release the maintainer asked the two validation projects to check
0.6.0 against what they run (2026-12-16), read-only, on a release build of
`616b6f3`; no engine was started.

- **Rarog approved 0.6.0 as it is.** Its approval of the bytes waits on the
  release candidate passing its planned re-check, about 40 minutes: its
  guards suite and wrapper smokes with their recounts, the interrupt tests,
  the period clock, `c=` checked against `t=` and the increment,
  `outside_share_max` in `games.jsonl`, and a four-thread dry run resolving
  one logical CPU per core. `spsa read` matched its own reader on RAR-S149
  (every `z` within 5·10⁻⁵); all 13 of its run files resolve; `status` and
  `stats` read a 0.5.0 run directory and leave it unchanged. It can retire
  its fastchess gauntlet and console filter, its nodes-per-move script and
  the measuring half of `spsa_read.py`; `nps_read.py`'s positions read after
  one parity read; its busy-host measure once its wrapper reads the CLI's
  figures.
- **Basilisk approved 0.6.0 as it is**, with no condition on the CLI. Its
  adoption pins the tagged archive and its SHA-256, updates three PGN
  readers for the standard `TimeControl` tag, and drops its wrapper's 0.5.0
  pin and its refusal of `auto` placement for multi-thread engines. `spsa
  read` matched its reference on two tunes at the reference's rounding. It
  can retire `nps_ab.ps1`, its idle guard's measuring half, its
  sibling-free CPU list and its fastchess movestogo launcher.

Their requests, as decided:

| Request | Decision |
|---|---|
| Rarog: a dry run or a refused resume names the differing fields and says resume, extend or refused | Step 20, in 0.6.0 |
| Rarog: the source commit and a dirty flag in `--version`, `capabilities` and the run record | Step 21, in 0.6.0 |
| Basilisk C1: `spsa plan` takes the tune's run file | Step 22, in 0.6.0 |
| Basilisk C2: the cores an engine kept busy | Open: step 23 |
| Basilisk C3: more than two NPS arms; a loaded read timed by process CPU time; raised priority | Open: steps 24, 25 and 26 |
| Basilisk C4: whether a ponder forfeit's `bestmove` came late | Already there: every forfeit's forensic waits up to 1 s and prints a late `bestmove` marked `!`, or `never` |
| Basilisk E: a recorded overlapped tune as a CLI fixture | Declined: a few-minute smoke tune with the project's own engine checks its reader better |

A finding of the same review is open as step 27: a multi-thread engine in a
slot with fewer logical CPUs than threads gets no warning.

Runs owed, the maintainer's to schedule: Rarog's re-check of the candidate
(before the tag), its NPS parity read against `nps_read.py` (before it
retires that script's measuring half) and an optional four-thread to
one-thread speed check; Basilisk's null pair after the runner change, a
data-generation pilot of about 2,000 games on each runner and a short
overlapped smoke tune. What stays in both projects is theirs by agreement:
thresholds and verdicts, waiting for an idle host, build pools and
fingerprints, provenance guards, independent recounts, PGN analyses and
experiment launchers.

## Steps

- **1 Keep the CLI general — `R2`, then `I1`, DONE 2026-11-20.** The
  maintainer's request of 2026-11-20: keep only what is general to any
  engine project, and for anything specific to one give the figures, so the
  project computes its own verdict and sets its own thresholds (S3,
  *Numbers, not verdicts*). Done:
  - `sprt --preset gainer|simplify` removed: a test states its model, both
    hypotheses and both error rates. The design keeps a `bundle` field that
    is always `null`, so a design without a preset hashes as it did before
    and its interrupted run still resumes (a dry run's configuration hash
    equals `master`'s before the change); a run started with a preset is
    refused on resume.
  - `spsa status` reports figures in place of its four heuristics (20%
    bound contact, 1% movement, 1% stability, the 0.5 perturbation flag):
    the bound-contact share, and the net movement and the latest third's
    span as shares of the range (status schema 2).
  - `spsa read`, unreleased, reports figures only: `live`, `over_line`,
    `familywise_line`, the rails, `clamped_over_one_percent`, the floors
    and the forecast are removed, with `--family-alpha`, `--excess-sd` and
    `--forecast-span`; each knob's outward `z` points toward its nearer
    bound, and the standard error is reported at the top level. The
    agreement test applies the reference's own lines to the figures and
    reaches its verdicts on all five recorded tunes. AS 241, used only for
    the line, is removed.
  - Code with no caller removed: the openings preview and
    `is_tablebase_option`. The runner's live-game state and
    `performance_rating` stay until `PLAN_GUI.md` step A decides.
  - Planned work: Rarog request 8 (12.17) refused as 10; 12.15's wait
    refused as 12 and its measurement kept as 6.
  - Documents: the plan split into this requests plan and `PLAN_GUI.md`
    with `GUIDE_GUI.md`, both renumbered; `tools/guide_board.py` generates
    both boards; the finished requests moved to `requests-record.md`; the
    architecture documents describing the repository before the split
    removed (in history at `56cbd00`).

  Checks: the full suite (602 tests), clippy, `colosseum-docs --check` and
  both boards current; `spsa read` on Basilisk's b54 run directory gives
  the same figures as before. Nothing changes how a game is played, so no
  oracle replay or parity check applies.
- **2 Refactor and simplify `colosseum-cli` — `R2`, then `I2`, DONE
  2026-11-22.** The maintainer's request of 2026-11-20, taken while the CLI's
  functions are simplified and generalised. The crate is about 28,000 of the
  workspace's 53,000 lines: `composition/spsa.rs` alone is 3,100,
  `match_runner.rs` 2,000 and `stats_replay.rs` 1,800, and `match`, `sprt`,
  `calibrate`, `spsa` and `tournament` each resolve the same engine, clock,
  adjudication, placement and book conditions and drive the same launch,
  slot, journal and progress machinery in their own way. The `R2` part
  measures — module sizes, duplicated paths, what each driver shares — and
  proposes slices, each a behaviour-preserving refactor in its own commit:
  no output, flag, run-file key, run-directory byte, statistic or exit code
  changes. Candidates: one resolver for the per-side conditions every
  game-playing command shares; one durable-run skeleton (directory, record,
  journal, checkpoint, progress, stop) for the four drivers;
  `composition/spsa.rs` split by concern; duplicated helpers and dead code
  removed. The `I2` part implements the slices the maintainer accepts.
  **Exit:** the accepted slices landed, with before-and-after sizes recorded
  here; the required suite, `colosseum-docs --check`, the oracle replay and
  the parity matrix unchanged.

  **The `R2` part, 2026-11-22: measured, and slices proposed; the
  maintainer accepted all nine the same day**, with fastchess and cutechess,
  which solve the same problems, to be read for reference. The three
  findings below the maintainer took as steps 13–15 the same day.

  *Sizes before* (lines in `src/`, inline unit tests included): the
  workspace 52,691 — `colosseum-cli` 27,788, `colosseum-engine` 8,951,
  `colosseum-core` 6,641, `colosseum-application` 6,603, `colosseum-uci`
  2,708 — and `colosseum-cli`'s integration tests 10,169. The largest CLI
  files: `composition/spsa.rs` 3,108 (`run_spsa_command` alone 738),
  `match_runner.rs` 2,016, `stats_replay.rs` 1,799, `composition/sprt.rs`
  1,292 (`run_sprt` 525), `composition/tournament.rs` 1,288
  (`run_tournament_command` 557), `spsa_driver.rs` 1,155,
  `pgn_telemetry.rs` 1,007, `composition/shared.rs` 977, `config.rs` 961,
  `composition/match_command.rs` 828 (`run_match` 421). The required suite:
  602 passed.

  *What is shared already.* The run file is expanded into the command line
  before parsing, once for every command (`run_file::expand_arguments`);
  every game goes through `match_runner`'s slot pool, kept-engine store and
  `play_game`, and the runner alone decides which engines are kept; every
  durable write goes through `RunWriter`'s one queue. The driver layer is
  mostly shared. The duplication sits one layer up, in the five command
  functions and their four durable observers:
  - Conditions: the "book order/start/plies require --book" guard, the
    master-seed resume, the `OpeningBook` and openings, placement and the
    execution plan, five copies each; the paired time controls and the
    two-engine resolution, three; adjudication, a shared helper copied
    again in `spsa` and `tournament`. About 480 lines, with 79 arms of
    `configuration error: …` and exit 2.
  - The durable run: four observers (about 660 lines) repeating the append,
    the checkpoint cadence and the finish; five progress loops; four
    prologues (directory, journal, writer, incidents, recorder); four
    slot loops of about 30 lines each.
  - Small helpers: hex encoding four times and inline three more; the
    result seen from engine A three times, White's outcome and its
    inversion three more; the engine display name three times identically,
    and twice more differing on an empty file stem.
  - Dead code: `master_seed.rs`'s production half (`ensure_master_seed` and
    its types, superseded by `shared.rs`'s seed resolution) with
    `config.rs`'s seed helpers, about 190 lines; three methods with no
    caller; four helpers only unit tests use; 25 re-exports in `lib.rs`
    nobody uses. Every module is `pub`, so the compiler cannot report any
    of it.

  *What every slice keeps.* The resolved configuration and its hash: each
  command's keys and values (they are sorted — serde_json has no
  `preserve_order` here — so insertion order never mattered, but a renamed
  or added key changes the hash and refuses existing run directories on
  resume). Each command's own argument structs, because their help texts
  differ and the command reference is generated from them. Each command's
  order of checks, which decides the error a user sees first, and its error
  texts. The exit codes (an invalid run is 1 for `match` and `tournament`,
  5 for `sprt`, `spsa` and `calibrate`). The order of the journal and the
  PGN (completion order for `match` and `tournament`, pair order for
  `sprt`, the iteration's batch for `spsa`), each command's PGN tags, the
  order of the final writes (`tournament` writes its results before it
  finishes, the others after) and the stop count logged. Incident file
  names (a tournament game is a nested one-game match, round 1).

  *The slices proposed*, in order, one commit each:
  1. **Pin the bytes first** (tests only). Nothing pins a resolved
     configuration or its hash today. Golden `--dry-run --json` resolved
     configurations and hashes for `match`, `sprt`, `calibrate`, `spsa`,
     `tournament` and the gauntlet plan, with run-file and relative
     working-directory cases; and per driver, a run directory from the
     fixture engine reduced to what must not move — journal records in
     order, PGN tag sets, `run.log` events, the files written and the
     order of the final writes — with times removed. Every later slice
     leaves both unchanged.
  2. **Dead code and visibility.** The dead seed path, the methods with no
     caller and the unused re-exports removed; helpers only tests use moved
     into the tests; `lib.rs`'s modules made `pub(crate)`, with public only
     what `main.rs`, `tools/docs` and the integration tests use, so that
     the compiler reports dead code from then on; stale module comments
     (`spsa_driver.rs`, `match_runner.rs`) corrected. About 250 lines.
  3. **Small shared helpers.** One hex encoder, one result from engine A's
     view (in core: a pair result from White's), one engine display name
     for the three identical copies; the two that differ on an empty stem
     keep their behaviour. About 80 lines.
  4. **One resolver for the shared conditions.** A view of the common flags
     taken from each command's arguments, which stay as they are; one
     function each for the book guard, the seed, one side's time control,
     placement and the plan, the openings and the book, adjudication; and
     a resolved value that writes the seven keys every command names
     alike. Each command gets a `prepare_*` returning `Result<_, String>`,
     as `calibrate` does, printed once as `configuration error: …` with
     exit 2, keeping its order of checks, its notices during resolution
     (`spsa`'s stored horizon, `sprt`'s hash warning), `calibrate`'s missing
     shared-name note, the time-control labels and `spsa`'s `resume
     failed:`. `resolve_match_engine`'s eight arguments become the
     conditions and a side. About 350–400 lines net.
  5. **One durable session and one progress loop.** A session that opens
     the directory, archives on restart, opens the journal and the writer,
     sets the incidents directory, begins or resumes the record and returns
     the resume facts, for `match`, `calibrate`, `sprt` and `tournament`;
     `spsa` keeps its own prologue, whose order differs for a reason (the
     record begins before the journal, the schedule is persisted between).
     One progress loop for all five. About 250 lines.
  6. **One commit path for the observers.** Append (the fault logged, then
     the game), advance (the aggregate, then the checkpoint cadence) and
     finish (checkpoint, extra files, `result.json`, the event) written
     once; the PGN tags and the unit stay each command's. About 100–150
     lines.
  7. **One slot loop.** One function in place of the four task-set
     scaffolds: a unit taken only when a slot is free, results handled on
     the loop task in the order they are joined, abandoning optional
     (`spsa` passes none, as now). About 80 lines; its value is one place
     for the slot and abandon rules. It touches how games are launched, so
     the oracle replay and the parity matrix repeat after it.
  8. **`composition/spsa.rs` split by concern**, after 4–6 have shrunk
     `run_spsa_command`: into `composition/spsa/` — arguments, plan,
     inspection, status, history, seed, arms, trajectory, output, report,
     run — moved verbatim behind re-exports, so no caller changes; then
     `run_spsa_command` in phase functions. No line saving: one 3,100-line
     file becomes files of 100–340.
  9. **Optional.** `match_runner.rs` (openings, execution planning, slots
     and engines, faults, the match) and `stats_replay.rs` (results,
     phases, replay, parsers, report) split the same way behind
     re-exports; the composition modules' glob imports replaced by named
     ones, which breaks three cycles (`match_command` ↔ `calibrate`,
     `spsa` ↔ `spsa_read_command`, `durable` ↔ `stats`); and, outside this
     crate, `colosseum-application`'s nine ports with no implementation
     (`GameExecutor`, `ExecutionPool`, …) removed.

  *Not proposed.* One skeleton for all five commands: it would carry
  `spsa`'s prologue order, the tournament's results before its finish,
  `calibrate`'s early exit and each command's stop as hooks — high risk for
  little. Merged argument structs: the help would change. The suite in the
  skeleton: it shares none of it. Look-alikes that differ in output: the
  two table renderers, `elo_text` against `progress::signed` (`-0.0`
  against `+0.0`), the two pentanomial pairing rules, the atomic writes'
  wording and Windows write-through (their mechanism could be shared later,
  their words kept).

  *Found, and outside a behaviour-preserving refactor* — each a fix of its
  own, taken as steps 13–15 (2026-11-22):
  - `spsa` never abandons its games in flight: `play_mini_match` waits on
    them without the abandon signal, so neither the grace period nor a
    second interrupt ends them, although the CLI prints that it is
    abandoning them and `--stop-grace-secs` documents both.
  - A tournament stopped while its last game is being joined reports
    Cancelled although every game was played; `match` and `sprt` report
    Completed (`match_status`'s guard).
  - `spsa`'s observer adds up faults field by field and leaves out the
    infrastructure count `MatchFaultCounts::absorb` includes. A mini-match
    with an infrastructure fault never commits, so it is probably never
    seen.

  *Landed*, one commit each:
  - Slice 1, 2026-11-22: `tests/cli/golden.rs` (854 lines) with 42 dry-run
    and 6 run-directory golden files under `tests/cli/golden/`. A dry run
    keeps its resolved configuration with the temporary paths replaced, and
    its hash is checked to be the SHA-256 of the configuration's canonical
    bytes, which pins it for any directory; the errors are pinned singly and
    in pairs, so the order of checks is too. A run keeps every file of its
    directory with times, durations, timing-derived figures (speed, harness
    overhead, rates, forecasts), byte offsets and hashes over time-bearing
    bytes removed; a scripted fixture plays legal games (checkmates both
    ways, move-limit draws), and the match keeps the fault path. Stable over
    repeated full-suite runs under parallel load; `docs/DEVELOPMENT.md`
    *Tests* names the bless switch. Suite: 612 passed.
  - Slice 2, 2026-11-22: every module of `colosseum-cli`'s library is
    private; public are only `run` and `command_spec` (the binary and
    `tools/docs`) and the six names the integration tests use
    (`ResolvedConfig`, `built_in_defaults`, `resolve_config`,
    `RunDirectory`, `RunRecorder`, `RunStatus`), so the compiler reports
    dead code from now on. Removed: `master_seed.rs` (superseded by the
    shared seed resolution; its three unit tests with it), `config.rs`'s
    seed helpers and the error only they built, `Participants::key_of`,
    `RunRecorder::record`, `RunWriter::clock` and 25 re-exports; test-only
    accessors (`canonical_json`, `resolve_path`, `append_log`,
    `add_anomaly`) compiled for tests only. The module comments of
    `spsa_driver.rs` and `match_runner.rs` say what the modules do now.
    `src/` 27,788 → 27,576 lines; goldens unchanged; suite 609 passed.
  - Slice 3, 2026-11-22: one hex encoder (`digest::hex`) in place of four
    copies and three inline `{:x}` formats; core's `PairGameResult` reads a
    result from White (`for_white`) and from the other side (`reversed`),
    and `MatchGame::result_for_a` gives engine A's, in place of
    `result_for_engine_a`, `result_for_a`, `result_for_plus` and two copies
    each of `white_outcome` and `invert`; `EngineLaunchSpec::display_name`
    in place of four copies (CLI and application). The two names that keep
    an empty file stem (`sprt.rs`, `spsa_driver.rs`) keep their behaviour.
    CLI `src/` 27,576 → 27,484; goldens unchanged; suite 611 passed.
  - Slice 4, 2026-11-22: `composition/conditions.rs` resolves what the
    game-playing commands share — the book guard, the master seed,
    adjudication, placement with the execution plan, the openings, the
    current directory and the paired path pointers — from a borrowed view
    of each command's own arguments (`SharedFlags`, built by one macro, as
    the five argument structs name the flags alike and keep their own help);
    `MatchConditions` resolves both clocks with pondering, one side's
    engine, and both engines with pondering. `match`, `sprt` and
    `tournament run` resolve in a `prepare_*` returning `Result<_, String>`,
    printed once as `configuration error: …` with exit 2, as `calibrate`
    already did; `spsa` uses the resolvers in place, its phase functions
    waiting for slice 8. Each command keeps its order of checks, notices and
    texts; `resolve_adjudication`, `resolve_match_engine` (and its lint
    allowance) are gone. CLI `src/` 27,484 → 27,266; `match_command.rs`
    828 → 736, `sprt.rs` 1,292 → 1,180, `calibrate.rs` 708 → 604,
    `tournament.rs` 1,288 → 1,200; goldens and the command reference
    unchanged; suite 611 passed.
  - Slice 5, 2026-11-22: `durable.rs` opens a durable run once
    (`open_run`: the directory, the archive notice, the journal) and starts
    it once (`OpenedRun::start`: the writer on the run's clock, failed-game
    incidents, the run record begun or resumed through the writer, the
    workflow), for `match`, `calibrate`, `sprt` and `tournament run`; each
    keeps its own journal step between the two, and builds its observer
    after them (building one writes nothing). `spsa` keeps its own
    prologue, as proposed. One progress loop (`with_progress`) and one
    final-block step (`publish_final`) for all five. Every message and exit
    code is the one it was (string literals compared before and after).
    `with_progress` borrows the run future its caller pinned: taken by
    value, it overflowed the debug build's main-thread stack on Windows.
    Measured: every command needs 898 KB of stack in a Windows debug build,
    before this slice and after, so headroom on the 1 MB main thread is
    about 126 KB; a command's future is 15–19 KB, about 1 KB more after this
    slice. Lines: the commands lose about 115, the session and loop add
    about 160 with their documentation, so CLI `src/` 27,266 → 27,311 — less
    than proposed; the gain is one start-up order instead of four. Goldens
    unchanged; suite 611 passed.
  - Slice 6, 2026-11-22: `DurableOutput<A>` in `durable.rs` is the commit
    path of all four observers (`match` and `calibrate`, `sprt`,
    `tournament`, `spsa`): `append` (the fault in `run.log`, then the
    journal line and the PGN game), `advance` (the aggregate, then a
    checkpoint when the cadence says so), `advance_and_checkpoint` (an
    invalid SPSA iteration, recorded at once), `finish` (the checkpoint, the
    command's own result files through a closure that keeps their order,
    then the last event), and reads of the aggregate for progress. Each
    command keeps its aggregate and checkpoint payload (`RunAggregate`), its
    unit, its PGN tags and its final files; the tournament checks for a
    duplicate game before writing, as it did; SPSA keeps its run record.
    The lock errors read as they did. CLI `src/` 27,311 → 27,343: the
    commit path with its documentation is about 110 lines, the observers
    lose about 80; the gain is one commit order instead of four. Goldens
    unchanged; suite 611 passed.
  - Slice 7, 2026-11-22: `match_runner::run_on_slots` is the slot loop of
    all four drivers, after the hook shape cutechess's `Tournament` and
    fastchess's `BaseTournament` share: `next` is asked for a unit only
    when a slot is free (`None`: stopping, spent, or the driver's rule —
    the SPRT boundary, a tournament's infrastructure fault), `launch` turns
    it into work on the lowest free slot, and `done` handles each finished
    unit on the loop task in join order, after its slot is given back. It
    ends drained, or abandoned when the run's cancellation abandons the
    units in flight; `spsa` passes no cancellation and keeps playing its
    mini-match out, as before (the defect found above stays open). The loop
    returns on an empty task set before it looks at the abandon signal, as
    the four loops did. The drivers keep their units (games, pairs, a
    mini-match's games, a tournament's games), their commit order and their
    status rules; only the three panic texts of an impossible slot
    exhaustion became one. Stack need unchanged (898 KB). CLI `src/`
    27,343 → 27,429: the shared loop and its documentation outweigh the
    four scaffolds; its value is one place for the slot and abandon rules.
    Oracle replay (the suite's statistics fixtures) and goldens unchanged;
    suite 611 passed. The parity matrix, a reference-host run, is owed on
    the final state of this step.
  - Slice 8, 2026-11-22: `composition/spsa.rs` (3,050 lines) is split by
    concern into `composition/spsa/` — `args` 283, `plan` 149, `inspect`
    104, `status` 224, `seed` 105, `arms` 107, `history` 192, `horizon` 117,
    `trajectory` 280, `output` 255, `report` 349, `run_command` 705 — with
    `spsa.rs` keeping the declarations, the re-exports and the unit tests
    (248). Items moved verbatim by `tools/split_module.py`, which refuses an
    item its plan does not place; a moved private item became
    `pub(super)`, and the four fields the tests build were widened the same
    way. `run_spsa_command` then resolves through two phase functions like
    the other commands: `spsa_horizon` (the stored horizon of a resumed run,
    said so, or a new one; it prints its own refusals) and `prepare_spsa`
    (`Result<_, String>`, printed once as `configuration error: …` with
    exit 2), so it is 738 → about 470 lines. String literals unchanged but
    for three that lost the prefix they now get at the one print; command
    reference and goldens unchanged; suite 611 passed. CLI `src/` 27,429 →
    27,512 (module headers and the phase structs).

  - Slice 9, 2026-11-22, in four commits. `colosseum-application`'s ten
    ports with no implementation or caller (`GameExecutor`,
    `ExecutionPool`, `ArtifactSink`, `OpeningSource`, `CpuPlacement`,
    `Clock`, `IdGenerator`, `MasterSeedSource`, `Cancellation`,
    `EngineExecutableResolver`) removed, with an amendment to ADR-0003; the
    desktop repository keeps its own copy of the crate and is untouched. The
    three cycles between composition modules broken: `finish_calibration`
    moved to `calibrate.rs`, `spsa read` became `spsa/read.rs`, and
    `RESULTS_FILE` moved to `stats.rs`. `match_runner.rs` (2,092 lines)
    split into `match_runner/` — `time_control` 45, `slots` 230, `game` 456,
    `faults` 150, `openings` 187, `execution` 197, `fixed` 359, with its
    tests (508) in the parent — and `stats_replay.rs` (1,799) into
    `stats_replay/` — `report` 275, `results` 238, `phases` 102, `replay`
    374, `sources` 312, `pgn` 180, tests 341 — behind re-exports, so no
    caller changed. Every composition module's `use super::*;` replaced by
    named imports from where each name is defined, grouped `std`, external,
    `crate`; `composition.rs` keeps only what it uses itself (its 65 lines of
    pass-through imports gone, 455 → 415). No module of `composition` is
    reached by a glob any more but for `spsa.rs`'s re-exports of its own
    children. The import lists cost about 400 lines. String literals,
    goldens and the command reference unchanged; suite 611 passed.

  *Sizes after* (lines in `src/`, inline unit tests included; before in
  brackets): `colosseum-cli` 28,001 (27,788), `colosseum-application`
  6,538 (6,603), `colosseum-core` 6,681 (6,641), `colosseum-engine` 8,951
  and `colosseum-uci` 2,708 (unchanged); `colosseum-cli`'s integration
  tests 11,024 (10,169), the golden tests. The CLI crate is about the
  size it was: some 470 lines of dead and duplicated code left it, and the
  shared machinery with its documentation, the module headers of the
  splits and the explicit imports came in. What changed is its shape. The
  largest file is 1,196 lines (`composition/tournament.rs`; was 3,108,
  `composition/spsa.rs`), and no file is over 1,500 (three were). The
  longest functions: `run_spsa_command` 443 (738), `run_sprt` 271 (525),
  `run_calibration` 270 (300), `run_tournament_command` 259 (557),
  `run_match` 230 (421). Conditions resolve in one module, durable runs
  start, commit and report progress through one session, one commit path
  and one progress loop, and every driver runs its units through one slot
  loop.

  Checks: the required suite (611 passed, 610 in `ci-release`), clippy,
  `colosseum-docs --check` and both boards current; the oracle replay (the
  suite's statistics fixtures) passes, and the goldens show no run
  directory, configuration or output byte moved. The parity matrix was
  repeated on the final state on the maintainer's development machine
  (`docs/architecture/phase-8-parity.md`, 2026-11-22). That machine has
  FastChess but not Cute Chess or the recorded Rarog build, so every arm
  used Rarog 2.3.2. The FastChess transcript is the recorded one. The
  Colosseum arm, built before the refactor (`56f14ea`) and after it, gives
  the recorded observation both times, with run directories identical but
  for timing. The recorded Colosseum command named `--preset gainer`, which
  step 1 removed, so the record now gives a repeat command with the design
  written out.

  Review before the pull request, 2026-12-14: the goldens, recorded on
  Windows, failed on Linux, where an engine process's held time, kernel
  time and page faults are not read. They also kept two things a busy host
  changes: the counts of searches held over 10 and 25 ms, and the PGN's
  line breaks, which move with a search time's digits. The comparison now
  leaves these out; nothing the CLI writes changed. The tests of kept
  engines count handshakes instead of process identifiers, and seven doc
  comments the import rewrite had left above a `use` line are back on
  their items. The suite passes on Windows and on Linux (Ubuntu 24.04),
  debug and `ci-release`; macOS first runs in the pull request.
- **3 Moves-per-period time controls — `I2`, DONE 2026-12-14.** Rarog
  request 4 (was 12.12).
  Per side, N moves in T, repeating, with an optional increment. A second
  request for it came on 2026-11-30, from a project whose engine has never
  played at CCRL's 40/15, which sends `movestogo`. Stockfish fixed time
  losses at cyclic controls in 2026-09 (its commit `4d65257b`, 557 timeouts
  at 40/1 before the fix, by the request's account), so the mode needs its
  own testing; the project runs these reads on FastChess (`tc=40/10`)
  meanwhile. It is the one experiment family an engine cannot run through
  the CLI today.
  - *Options.* `--a-moves-per-period 40 --a-base-ms 10000`, with
    `--a-increment-ms` if wanted, and the same for B; `--moves-per-period`
    where a command has one clock (`spsa`, `tournament run`, the gauntlet).
    Run files take the same keys. Every game-playing command — `match`,
    `sprt`, `calibrate`, `spsa`, `tournament run` and the gauntlet — takes
    it through the one clock resolver step 2 left.
  - *The clock.* When a side completes a period, the period's time is added
    to what it has left, so unused time carries over; an increment is added
    after every move. The mover's `go` carries `wtime` and `btime` (with
    `winc` and `binc`) and `movestogo`, its own moves left in its current
    period. FastChess 1.8.0-alpha counts it so (checked 2026-11-30 at
    `4/1+0.05`: each side's `movestogo` runs 4 down to 1, then the period's
    second is added to what it had left).
  - *What shows it.* The resolved configuration and `--dry-run --json`
    carry the control as a new time-control variant (the moves, the
    period's time, the increment), added after the existing variants so
    every existing configuration keeps its bytes and hash and its
    interrupted run still resumes. The PGN `TimeControl` tag gives the
    standard form in seconds, as FastChess writes it (`40/10`,
    `40/10+0.1`). A forfeit's forensic in `failed-games/` shows each
    search's `movestogo` beside its clock and deadline.
  - *Settled with the maintainer, 2026-12-14.* The `TimeControl` tag takes
    the standard form for every control, not only the new one, and two
    sides whose controls differ get `WhiteTimeControl` and
    `BlackTimeControl`, as FastChess writes them. A fixed time per move is
    FastChess's `0.1/move`; nodes and depth are `-`, with the depth in tags
    of its own beside the node budget's. A cyclic side may face a
    non-cyclic one. Outside this step: FastChess gives each side one increment
    before its first move (`wtime 1050` at `4/1+0.05`) and Colosseum does
    not, for every incremental control.

  Tests: at `10/5` each side receives `movestogo 10` on its first move and
  `1` on its tenth, and on its eleventh `movestogo 10` with what it had
  left plus 5 s; a side that runs out on the move completing a period
  forfeits, the period's time not yet added; an existing run file's dry
  run keeps its hash. Check: a fixture engine logging its `go` lines gets
  the same `movestogo` sequence from Colosseum as from FastChess at the
  same control, and the games carry the same `TimeControl` tag.

  Done. `TimeControl::MovesPerPeriod` holds the rules (`moves_to_go`,
  `credit_after`, `pgn_value`), the runner's clocks count each side's
  accepted moves, and `resolve_time_control` takes one struct of flags.
  - Tests: the count, the carry-over and the forfeit on a period's last
    move in `time.rs` and `runner.rs`; `tests/cli/moves_per_period.rs` reads
    every `go` from the engines' logs at `10/5`, plays a cyclic side against
    an incremental one in both colours, forfeits a period's last move and
    reads its forensic, and takes the flags in every game-playing command
    and a run file.
  - Existing configurations: the golden dry runs, hashes included, are
    unchanged. The golden run directories differ only in the `TimeControl`
    tag and the new depth tags.
  - FastChess 1.8.0-alpha, the fixture logging its `go` lines, twelve moves
    a side at `10/5`, `40/10+0.1` and `4/1+0.05`: both engines' `movestogo`
    sequences and the games' `TimeControl` tags are the same. The clocks
    differ by the increment FastChess gives before the first move, as noted
    above.
  - The `go` of every existing control is unchanged, so the parity matrix,
    which plays depth 1, has nothing new to compare; the oracle replay is
    the required suite's statistics fixtures.
  - Outside this repository: Basilisk's `replay_games.py` parses only the
    old tag and needs the new form before it reads a 0.6.0 PGN. Its
    `loss_by_cell.py` and Rarog's `loss_table.py` read both forms, but not
    sides with different controls.
- **4 SPSA without an iteration barrier — `R3`, then `I2`, DONE 2026-12-15.** Rarog request 1
  (was 12.13). Reopens 10.9t
  ([record](phase-10-record.md), item (ad)) on Rarog's
  evidence (RAR-M88): tunes filled 80% of their slots against 98% for
  matches on the same slots, engine and clock, because an iteration lasts as
  long as its slowest slot; about 1.24× the games per hour are available.
  The research part, raised to `R3` by the maintainer (2026-12-15), chooses
  between (ad)'s overlapped iterations (one update
  stale, applied strictly in order) and a per-pair update as results arrive,
  and records it. Whatever is chosen keeps exact replay — the journal
  records for each unit the perturbation it played, the centre it was played
  at, and the order updates were applied — resume from the run directory,
  the gain schedule stated per update (scaled in the run file if the unit
  changes), the synchronous mode, unchanged, as an option, and the SPSA
  reads (`spsa read`, record 12.11), with the unit stated. (ad)'s
  fit-quality evidence is required before it becomes the default. Check:
  under RAR-M88's conditions slot fill above 95% and at least 1.15× its
  games per hour; a synchronous run identical to 0.5.0's. 10.9p stays
  deferred behind it.

  **Decided (`R3`, 2026-12-15):** overlapped iterations at a fixed lag,
  `--overlap L`, default 0 (by rule since step 17). Iteration `k`'s arms stand on
  the centre after
  `max(0, k − L)` updates, a function of `k` and `L` alone; updates are
  applied in iteration order from whole mini-matches; a game of iteration
  `k` is launched once iteration `k − L − 1` is committed, in game-number
  order. The iteration stays the unit of the schedule, the journal, the
  reads and every stop. A per-pair update is this mechanism at two games an
  iteration, and applying results as they arrive is declined: the same
  staleness, no slot time gained, and a tune that results alone no longer
  rebuild. The definitions, the reasons and the evidence are in
  [`spsa-overlap-decision.md`](spsa-overlap-decision.md):
  on a recorded 1,529-iteration tune one update moves a centre by 0.67% of
  its perturbation in the mean; the zero-game study (item (ad)'s first
  requirement) finds no cost at lags 1 to 4 on five surfaces, the largest
  difference a hundredth of the spread between seeds; and that tune's own
  game spans, laid out under the rule, read 5,957 games an hour against
  4,726 (1.26×) at full slots. The implementation (`I2`) follows that
  document, and its *Verification* list is this step's exit evidence; items
  6 and 7 are real-machine runs. Item (ad)'s recovery tune is still owed
  before the default may change.

  **Implementation evidence (`I2`, 2026-12-15, branch
  `spsa-without-barrier`; items 6 and 7 owed):** `SpsaRunSettings` carries
  `overlap`, serialized only when non-zero, so the constructors and every
  synchronous artifact mean and read as before. `SpsaTuningState` keeps the
  newest `L + 1` centres, prepares any iteration up to `L` ahead on
  `θ[b(k)]` (`prepare`), and commits strictly in order, refusing an
  out-of-order commit, an iteration already committed and one beyond the
  window, and recomputing each commit's prepared arms. `run_spsa` is one
  slot loop over the tune: its `next` launches the lowest unlaunched game the
  rule allows, its `done` reassembles pairs per iteration and commits each
  whole iteration once every earlier one has; `run_on_slots` now aborts and
  awaits the units in flight on any early end, so a void tune or a failed
  write leaves no game alive. The resolved configuration takes `--overlap`
  (run-file key `overlap`); a resume uses the stored one, says so, and
  refuses an explicit other one naming both. The replay refuses a journal
  whose `center_updates` disagree with the rule. Clamp counts and
  `clamp_share` rebuild the arms on `θ[b(k)]`; `spsa status`, `history`,
  `read` and the report state a non-zero overlap; `spsa plan --overlap` and
  the dry run give `L + 1`, `(L + 1) × G`, whether that is twice the slots,
  the smallest overlap (at least 1) that is, and at such an overlap a wall
  time of games × seconds over slots, in place of the wave shape.
  Verification 1–5: the whole suite passes with no assertion, expected value
  or golden file changed; a synchronous run's files, configuration and hash
  carry no trace of the overlap (`spsa_overlap.rs`); driver tests on a
  paused clock with games whose results depend on their arms check, over
  adversarial and randomised completion orders, the recurrence computed from
  the kernel alone, at most `L + 1` iterations in flight, launches in number
  order, one game per slot and whole iterations journalled in order once;
  staged stop, interrupt, unit budget, grace expiry, second interrupt and a
  journal cut by a kill each resume to the uninterrupted tune; a void tune
  journals its invalid iteration and nothing behind it, with no game alive;
  a wrong `center_updates` is refused. Item 6's mechanism shows in a
  fixture-engine run at overlap 1: iterations begin before the previous one
  ends, no slot holds two games, and slot fill exceeds overlap 0's. On two
  stub-engine tunes of 72 uneven games (6 an iteration, 4 slots)
  `tools/spsa_slot_fill.py` measured a slot fill of 0.721 at overlap 0 and
  0.976 at overlap 1, and each run's replay of its own spans under its own
  rule gives 0.724 and 0.978: the driver launches as the rule the study
  replayed.

  **Exit evidence (2026-12-15, the review and items 6 and 7;
  [results](spsa-overlap-decision.md)):** on Rarog's
  prepared `e17fit` tune (15 slots, `3+0.03`, 30 games an iteration, 510
  games a run, four runs alternated) overlap 1 filled 97.0% and 98.3% of its
  slots against 79.0% and 80.7%, and played 5,601 and 5,749 games an hour
  against 4,502 and 4,679: 1.244 and 1.229 times the synchronous run before
  it, with no fault and no time loss in 2,040 games. Against RAR-M88's
  4,864, measured on another binary, that is 1.152 and 1.182 by game spans,
  and 1.150 and 1.180 by a stopwatch round the whole process: the first run
  on the 1.15 line, the second past it. A synchronous tune from this build
  equals `master`'s in its configuration hash and every artifact but clock
  and slot fields, and on a copy of a recorded 0.5.0 tune of 1,529
  iterations `spsa history --csv` equals the 0.5.0 build's byte for byte.
  From outside the code, a logging engine was sent exactly the arms on
  `θ[b(k)]` in every game at overlap 0, 1, 2 and 5, and a tune killed three
  times and resumed ended as the uninterrupted one. The default stayed 0
  at this step; step 17 changed it.
- **5 Placement for engines with more than one thread — `I2`, DONE
  2026-12-15.** Rarog
  request 5 (was 12.14). An automatic slot holds both SMT siblings of its
  cores, and Windows packs a four-thread engine onto two or three cores'
  siblings in it (Rarog's 4T/1T ratio read 2.5–2.7 against 4.03
  sibling-free). When any engine in a slot runs more than one thread,
  `--placement auto` gives the slot one logical CPU per physical core and no
  sibling; the resolved configuration names the policy applied. Tests on
  synthetic topologies; Rarog's 4T/1T ratio near 4 is the field check. 10.9h
  stays deferred.

  Done. `CpuPlacementPolicy::Auto` carries a `SiblingPolicy`; with
  `one-logical-cpu-per-core` each selected core keeps its lowest-numbered
  allowed logical CPU, the sibling an explicit sibling-free list names, while
  the headroom stays whole cores. `placement_for_engines` sets it when any
  hosted engine's thread option (`is_thread_option`) is set above 1: both
  engines of a `match`, `sprt` or `calibrate`, every participant of a
  tournament or gauntlet, and an `spsa` engine planned with a tuned thread
  count at its maximum, as a tuned Hash already was. Off and explicit lists
  are unchanged. An engine with the option unset counts as one thread: its
  default is the engine's, unknown to the harness.
  - Tests: `placement.rs` on synthetic SMT topologies, shared and disjoint,
    a restricted allowed set keeping the upper sibling, a host without SMT
    unchanged, and the policy's serialization; `match_runner.rs` through
    `plan_execution_on` on a 16-core SMT host for either engine at four
    threads, a string count, unset and one-thread options, an explicit list
    kept, and a tournament's participants.
  - Existing configurations: the policy is written only when it applies
    (`siblings`, skipped when `all-siblings`), so every one-thread
    configuration keeps its bytes and hash; the golden dry runs and run
    directories are unchanged. A multi-thread `auto` run started earlier is
    refused on resume, as its CPUs change.
  - This host (5950X, 16 cores, 32 logical CPUs): the dry run of a 1T against
    4T `match` at `--concurrency 3 --cores-per-game 4 --placement auto`
    resolves to slots 2,4,6,8 / 16,18,20,22 / 24,26,28,30, RAR-M82's own
    explicit list; at 1T against 1T to the same cores with both siblings.
  - Field check here, 2026-12-15, idle host: Rarog `e164-pext-pgo` at one
    thread against itself at four, Hash 256 each, `10+0.1`, six games,
    `--concurrency 3 --cores-per-game 4 --placement auto`, seed 101, NPS as
    each side's nodes over its search time from the PGN comments. This
    branch, sibling-free: 4T/1T **4.04** (2.80 and 11.34 Mnps). The `master`
    build at `566cca9`, with siblings: 4.00 (2.92 and 11.66 Mnps), so six
    games on this binary did not reproduce RAR-M81's packing; the change is
    read on its placement, and Rarog's longer read in its own harness stays
    the field check of record.
  - What an engine receives and every one-thread allocation are unchanged,
    so the parity matrix has nothing new to compare; the oracle replay is
    the required suite's statistics fixtures. The `nps --scale-threads`
    sweep pins whole cores with their siblings on its own path and is not
    `--placement auto`; it is outside this step.
- **6 Host load, measured and reported — `R2`, then `I2`, DONE
  2026-12-16.** Rarog requests
  6 and 10, one sampler (was 12.15). The CLI alone knows the run's game
  CPUs and has the per-platform adapters, so the measurement is the CLI's.
  Whether a busy host is worth waiting for, or a game worth discarding, is
  the client's, so the CLI keeps no threshold (S3, *Numbers, not
  verdicts*); the wait is refused as 12. The definitions, the evidence and
  each platform's sources are in
  [`host-load-measurement.md`](host-load-measurement.md).
  - *One sampler.* Off the game path, every 500 ms, each logical CPU's busy
    time and the CPU time of the run's engine processes and of every
    process they start. A slot's share outside the run over an interval is
    its covered CPUs' busy time less its engines' time, over the covered
    CPUs' time; a slot covers its CPUs and every SMT sibling of them that is
    in no slot, which carries no engine of the run. With placement off, and
    on macOS, where engines are not confined, the one group is every allowed
    CPU and every engine. Windows, Linux and macOS each have an adapter.
  - *A query.* `colosseum-cli host-load [--window S] [--cpus <list>]
    [--json]` is read-only. It reads each logical CPU's busy share over the
    window, the mean and the highest 500 ms interval, and with a run file or
    command line each slot's covered CPUs and their figures. A client can
    decide before it launches anything, and no client needs its own per-OS
    sampler.
  - *The start reading.* Before the first game, every run reads its covered
    CPUs over `--idle-window` (default 3 s, long enough to absorb a desktop
    application's bursts): each CPU's busy share, which is its share outside
    the run because nothing of the run runs yet, and each slot's, the mean
    and the highest interval, in the run record and the `--json` output, so
    a start is never unrecorded.
  - *During the run.* Each game's journal record carries the highest share
    outside the run its slot reached in any interval overlapping the game,
    and the run record and `status` keep each slot's figures over the run
    (time-weighted mean, 95th percentile, maximum). A client flags or
    discards games by its own threshold. A run never changes its own pace,
    so its timing stays comparable.
  - Run files take the same keys; none of them is part of the run's
    identity.

  **The `R2` part, 2026-12-15: measured; the maintainer accepted the
  contract above on 2026-12-16.** No platform splits a process's CPU time
  per CPU without privileged kernel tracing, and the scheduler moves an
  engine's threads within its slot (79/26% then 61/45% of two siblings in
  successive half-seconds), so the first text's figure per game CPU during
  the run does not exist. A slot's share outside the run is exact where
  engines are confined: in real games with planted loads, Windows read
  49.3–53.1% for an expected 50% and 24.8–25.1% for 25%, and a 5% burst
  never below 5.0%; Linux, in WSL 2, 49–51% and 24–26%. A free sibling's
  load is invisible to the slot's own CPUs (0.0–0.7% while it was 100%
  busy) yet cost a one-thread engine 32% of its speed, hence the covered
  CPUs. At 500 ms the quiet floor of this host in use was p95 7.3% and at
  most 11.0%, against 24.1% at 100 ms, and one reading of every CPU and
  eight engines costs 0.15 ms. The CLI's own process is not confined and
  counts as outside the run, 1.3–1.6% of one CPU. Evidence:
  [`host-load-measurement.md`](host-load-measurement.md),
  reproduced by `tools/host_load_study.py`.
  Tests: a CPU-bound process started on one game CPU partway through shows
  in that slot's figures and in the games it overlapped, one on a free
  sibling in its slot's, and an undisturbed run's figures stay near zero;
  `host-load --json` reports a planted busy CPU.

  Done (`I2`, 2026-12-16). `colosseum-engine`'s `host_load` holds the
  sampler: a thread of its own, pinned with `--placement auto` to the CPUs
  no slot covers, reading every 500 ms each covered CPU and the run's engine
  processes, which the runner registers as it spawns them (with their job
  object on Windows, so a process an engine starts counts as the run's);
  per-platform readers on Windows (TSC cycles on x64, ticks on Arm64),
  Linux and macOS, a process's last moments recovered from a held handle or
  the CLI's reaped-children totals. The CLI's `host_load` builds the groups
  from the execution plan, reads the start window, keeps every write of the
  run record carrying the figures (schema 7; 5 and 6 still read), merges a
  resumed run's earlier figures when its groups are the same, and gives each
  game its `slot.outside_share_max`; `--json` output, `status` and the new
  `host-load` command (`-- <command>` reads that run's slots through its own
  dry run; a run file after `--` is the command's) report them.
  `--idle-window` (default 3, 0 skips) and `COLOSSEUM_IDLE_WINDOW` are in
  every game-playing command, outside the run's identity. Evidence:
  - The sampler's logic against scripted counters: a slot's figure shows a
    process taking part of its engine's CPU (12.5% for half a CPU of four)
    and one on its free sibling (25%), and not the run's own engines (0%),
    nor work on a CPU in no slot; a game's figure is its intervals'; the
    run's figures count only intervals in which a slot held a game; one
    group takes every engine when they are not confined; figures merge and
    their p95 is the nearest-rank step. Group building on synthetic
    topologies, the window parser, CPU ranges.
  - The real host, on Windows here and on Linux in WSL 2 (the CI's macOS
    cell runs the same tests): a spinner pinned to one CPU reads at least
    80% busy over a window, and once registered as the run reads below 50%
    outside its group while it spins, exits and is reaped; the tick-based
    Windows counters read. That test found the one defect: a busy count
    stepping back by a fraction of a millisecond on an idle CPU read as a
    wholly busy interval, now differenced as a signed amount.
  - The CLI (`tests/cli/host_load.rs`): a run of CPU-burning fixture games
    keeps a start reading of every covered CPU, one group of both slots with
    `--placement off`, figures within their definitions, every game longer
    than an interval with its share, the same `host_load` in the run record
    and `status`; a resumed run keeps two starts and more intervals;
    `host-load --json` reads a planted spinner's CPU at least 80% busy; a
    command line's and a run file's slots after `--`; a command that places
    no games refused.
  - Field, this host in use, release build, Rarog 2.8.0 against 2.7.0 at
    10+0.1: one-thread slots with a spinner on CPU 6 for 20 s, slot 2's
    overlapping games 51.4% and 49.7% (expected 50%), its next 2.5%;
    sibling-free two-thread slots with a spinner on CPU 3, slot 0 (CPUs 2–5)
    28.0% and 28.7% (one CPU of four and core 2's own load), its next 6.8%,
    every game within 0.2–1.2 points of the study tool sampling the same run
    ([`host-load-measurement.md`](host-load-measurement.md),
    *As built*).
  - The golden runs mask `host_load` and `outside_share_max` with the host
    and the clock; nothing else in them changed but the record's schema.
    What an engine receives and how a game is played are unchanged, so the
    parity matrix has nothing new to compare.
- **7 The clock left on every move — `I1`, DONE 2026-12-15.** Rarog
  request 7 (was 12.16).
  The mover's clock after the move, in milliseconds, in each PGN move
  comment, with the annotation writer's version bumped. A test asserts each
  move's clock equals that side's previous one minus `t` plus the increment.

  Done. Each engine move's comment ends `c=<ms>ms`, the mover's clock after
  the charge, the increment and any period's time, which is the clock its
  next `go` is sent; the writer is `colosseum-move-comment/4`. A side off a
  clock (time per move, nodes, depth) and a forfeit carry no `c`. Evidence:
  - `every_move_comment_carries_the_mover_clock_after_the_move` plays a
    scripted game with 4 moves per 3 s + 0.05 s against 3 s + 0.03 s:
    every move's `c` is the previous one minus `t` plus the increment, and
    3 s more on each fourth move of the periodic side, within the 1 ms of
    both being rounded down; and each equals, exactly, the clock that
    side's next `go` was sent. `a_move_off_the_clock_carries_no_clock`
    covers time per move against depth; the writer's form is unit-tested,
    and `stats` telemetry passes over `c` (its unit test now carries one).
  - The golden runs mask `c` as they mask `t` and `h`; nothing else in
    them changed but the writer's name. What an engine receives and how a
    game is played are unchanged, so the parity matrix has nothing new to
    compare.
- **8 Release builds for Linux ARM64 and Intel macOS — `M`, DONE
  2026-12-15.** Rarog request
  3 (was 12.18). `aarch64-unknown-linux-gnu` and `x86_64-apple-darwin` in
  the release matrix if the maintainer wants those platforms, each asset
  smoked with `--version` and a short `match`; declaring them supported
  follows the recurring procedure.

  Done; the maintainer wanted both (2026-12-15). `release.yml` builds
  `linux-arm64` on `ubuntu-24.04-arm` and `macos-x64` on `macos-15-intel`,
  each natively so that its own executable is smoked, and the collect job
  checks six archives by name and count. The staging tool takes every
  operating system with both architectures (a test stages all six). The
  archive smoke gained a two-game `match` with the archive's executable as
  both engines through its hidden stub, which must complete with no fault,
  so every archive, not only the new two, now plays games before release.
  Evidence: the local Windows x64 archive passed the extended smoke, and
  the new platforms' evidence is the pull request's release candidate, a
  required check that builds and smokes all six before the merge. Like Windows ARM64, the two have no CI test cells; declaring them
  supported stays the recurring procedure.
- **9 Release CLI 0.6.0 — `M`, DONE 2026-12-16.** Every request on
  `master` since 0.5.0 — record 12.5–12.11, steps 1–8 and 13–22 — taken
  first, as the maintainer decided (2026-11-20), then released through
  pull-request delivery for the first time: the release pull request
  "Release 0.6.0" from the branch `release-0.6.0` off `master`, which also
  carries steps 20–22 from the adoption review; the version, `Cargo.lock`
  and the changelog dated; `cargo xtask release-check v0.6.0` passing; the
  plan pruned to its open steps and this record written. The annotated
  `v0.6.0` tag on the merged `master` is the maintainer's
  (`docs/DEVELOPMENT.md` *Releases*). The changelog names what refuses a
  resume: an interrupted run an earlier version started from an EPD book,
  with a multi-thread engine under `auto`, or with an SPRT preset.
  **Exit:** the release published from `master`, its archives smoked.

  **Rarog's pre-release check, 2026-12-16: passed** (RAR-M98: Rarog's
  `docs/experiments/RAR-M98.md` at `8e662c7` and
  `analysis/colosseum_cli_060_2026-12-15.md`, run directories under
  `local/tools/results/cli060-preview/`). Build: `master` at `566cca9`,
  `colosseum-cli.exe` SHA-256 `D2362DBCE8000DE683FBA4F043EBFF73310A94E21315CAD5B253FEBA1BC6D0BB`;
  idle host, 15 slots, 3+0.03, one thread.
  - Slot check: `spsa`, 8 games an iteration at overlap 4, 120 iterations,
    960 games. No fault, journal rule clean, slot fill 0.995, 6,271 games
    an hour.
  - The Phase 10 qualification's recovery tune (section 4b), only the
    runner changed: 30 games an iteration at overlap 1, 1,500 iterations,
    45,000 games, seed 47. No fault, time loss, rail or clamp; every game's
    `center_updates` is `max(0, k − 1)`, at most two iterations in flight;
    slot fill 0.9998; 6,154 games an hour against the synchronous run's
    4,913 (1.25×). `spsa read` agrees with the checkpoint, `result.json`
    and Rarog's own reader (worst deviation 0.0).
  - Its gate as section 4c, `sprt --apply`, nElo [0, 10], seed 49: H1 at
    289 pairs, +45.9 ± 18.8 Elo (nElo +70.0 ± 28.3), pentanomial
    [8, 47, 119, 91, 24], no fault. The synchronous control accepted at
    252 pairs, +57.7 ± 22.4; the two cannot be ranked.

  The recovery tune found no cost, so step 17's overlap default stands
  ([`spsa-overlap-decision.md`](spsa-overlap-decision.md),
  *The default*). Not covered: everything after `566cca9` (steps 5–8, 18
  and 19 on `master`, 6 and 16 open), and the tuned values against the
  engine's defaults, the full recovery of the detune's −56.2 ± 10.2 Elo,
  which is the project's to show. Before the tag, Rarog is given the
  release candidate's revision and repeats its cheap checks and the
  10-minute slot check (about 40 minutes); its 7-hour tune is repeated only
  if the candidate changes the SPSA scheduler or the journal. Nothing after
  `566cca9` touches the scheduler; step 6 adds one optional field to each
  game's journal record (`slot.outside_share_max`) and the run record's
  `host_load` (schema 7), which Rarog is told with the revision. Rarog's two
  notes: `execution.hash_memory.formula`'s ASCII `x` is intended and dates
  from 0.4.0 (2026-10-22), not this release; the EPD-book resume refusal is
  in the changelog already.

  The adoption review of 2026-12-16 (above) kept the candidate re-check as
  the condition of Rarog's approval of the bytes and added steps 20–22.
- **13 `spsa` abandons its mini-match when asked — `I2`, DONE
  2026-12-14.** Found in step 2,
  taken by the maintainer on 2026-11-22. A stopped tune plays its
  mini-match to the end: `play_mini_match` runs its games through the slot
  loop without the run's cancellation, so neither the end of
  `--stop-grace-secs` nor a second interrupt ends them, although the CLI
  prints that it is abandoning them and `docs/cli/run-directories.md` says
  every command stops the same way. The mini-match takes the cancellation
  the other drivers pass to the slot loop; an abandoned one commits nothing,
  the run records itself `cancelled` and exits 6, and a resume plays that
  iteration again from its start, as `docs/cli/spsa.md` already says. Tests,
  on the driver with a slow fixture engine: the grace period ending, and a
  second interrupt, each end the run within the grace with none of the
  mini-match's games in the journal; the resumed run ends at the centres of
  an uninterrupted run with the same seed. Done:
  - `play_mini_match` passes the cancellation to the slot loop and returns
    nothing when it abandoned the games, which the driver reports as it
    reports a stop between iterations. All four drivers now pass one, so the
    loop's option of none is removed.
  - The first interrupt does not stop the launches within the mini-match:
    cutting them would doom it at once, so its remaining games are played
    and the grace period covers the whole of it, as
    `docs/cli/run-directories.md` now says.
  - Abandoning the first mini-match exposed a defect of its own: a tune
    stopped with no iteration committed, or before its final window, had no
    result to compute and exited 3, recorded `aborted`. It is `cancelled`
    without tuned values.
  - Evidence: `composition/spsa/abandon_tests.rs` runs the whole command on
    a real run directory, its abandoned mini-match played by the fixture
    engine at ten minutes a move: the grace period's end and a second
    interrupt, after two iterations, and an interrupt in the first. Each
    run is `cancelled`, exit 6, with only the committed iterations' games in
    the journal, and resumes to the uninterrupted run's iterations and
    centres, on synthetic games whose results move them.
- **14 A tournament stopped on its last game is `completed` — `I1`, DONE
  2026-12-14.** Found
  in step 2, taken by the maintainer on 2026-11-22. An interrupt that
  arrives while a tournament's last game is being joined reports it
  `cancelled`, with exit 6, although every game was played; `match` and
  `sprt` report `completed` then (`match_status`: a stop is a stop only
  when it left work undone). The tournament takes the same rule: `cancelled`
  only when games were abandoned or the stop left games of the schedule
  unplayed. Tests: the status rule on its own, every game played under a
  stop giving `completed` and one game short giving `cancelled`. Done:
  `tournament_status` in `tournament_driver.rs` holds the rule with its unit
  test, faults outranking a stop as in `match_status`; `stop_boundaries.rs`
  stops a whole tournament on its last game, which is `completed` with
  exit 0.
- **15 `spsa` totals every fault class — `I1`, DONE 2026-12-14.** Found in
  step 2, taken by
  the maintainer on 2026-11-22. The SPSA observer adds an iteration's
  faults to the run's field by field and leaves out `infrastructure`, which
  `MatchFaultCounts::absorb` includes. Nothing shows it today, because a
  mini-match with an infrastructure fault ends the run before it is
  committed, so the count left out is always zero; the observer uses
  `absorb`, so a fault class added later is not dropped. No output changes,
  so no changelog entry. Test: the observer's totals after a committed and
  an invalid iteration equal `absorb`'s. Small enough to share step 13's
  branch. Done: both of the observer's sums are `absorb`, and
  `composition/spsa.rs` commits an iteration and an invalid one holding
  every class, an infrastructure fault in each, to a real run directory and
  compares the totals.
- **16 Durable, extendable cohort NPS reads — `R2`, then `I2`, DONE
  2026-12-16.** An engine
  project's request of 2026-12-04. Projects keep their own NPS harnesses
  beside the CLI because `nps` cannot run their two-step workflow: a frozen
  cohort of positions (40 benchmark FENs, 200 sampled from games), a short
  first pass of interleaved cycles extended in the same run only when it is
  ambiguous, each cycle checked for host disturbance, and proof from
  standard UCI that repeats and arms searched the same trees. Today `nps`
  takes repeated `--positions` FENs, runs `--repetitions` complete
  schedules (the request's cycles) and reports per-build medians, the arm
  median with a bootstrap CI and the per-round B/A SD, but writes no run
  directory, so nothing resumes or extends. Every addition is a figure; the
  thresholds — the ±0.5% and ±0.9% decisions, rejecting a cycle more than
  1% off — stay in the project (S3, *Numbers, not verdicts*), as do `bench`
  commands, build pools and waiting for an idle host (12).
  - *Positions from a file.* `--positions-file` reads FENs from `.epd`,
    `.fen` or `.jsonl` (a `fen` field), as an alternative to repeating
    `--positions`, with the node budget per file or from `--nodes`. The
    resolved configuration and run record keep its path, position count
    and SHA-256, as for `--book`.
  - *A durable run.* `--dir` writes a run directory under the durable-run
    contract (5.11): the resolved configuration and its hash, a journal of
    raw samples, a checkpoint and the summary. An interrupted run resumes; a
    completed one is extended with more cycles (`--dir D --cycles 6` after
    2) without repeating any, so the cycle count is not part of the run's
    identity; `status` and `--json` recompute from the samples, read-only.
  - *Per-cycle figures.* Each cycle's arm rates and each cycle's relative
    deviation from its arm's median, so a project can drop a disturbed cycle
    by its own rule; with step 6, the start and per-cycle busy share of the
    run's CPUs outside the run in the run record and JSON. With more than
    one build per arm, the difference of the arms' means of per-build
    medians with its Student-t interval and degrees of freedom, beside the
    bootstrap CI and the B/A SD.
  - *Same trees, from standard UCI.* Each `(position, arm)` repeat records
    `bestmove`, the last `info nodes` and the depth if reported; the
    summary counts repeats within an arm that differ in move or nodes, and
    positions where the two arms differ.
  - *A cold start warmed before the clock.* `--cold-init-depth D` with
    `--state cold`: `ucinewgame`, `isready`, `go depth D`, `ucinewgame`,
    `isready` before the charged `go nodes`, so lazy tables and hash pages
    are touched outside the timed interval.

  **The `R2` part, 2026-12-16: the maintainer accepted the contract in
  [`nps-cohort-reads.md`](nps-cohort-reads.md), agreed
  with Rarog's and Basilisk's sessions.** It settles the questions this
  step left open. The journal holds every search, but only complete cycles
  count; an interrupted cycle is replayed whole, and `--warmup` passes (0
  allowed) rerun uncounted at each session. Each build searches each position
  once a cycle, in a rotation with strict A/B alternation and each cycle's
  order from its own stream; all pairs made a 4+4 cycle four times longer.
  `--cycles` replaces `--repetitions` and names the total, outside the
  identity. The identity covers builds by path and SHA-256 (checked at each
  session's start and end), per-arm options, positions by digest, nodes,
  state, warm-up, seed, deadline and the schedule's version; equal bytes
  within one arm are refused. A cycle's build rate is requested nodes over
  summed harness time; the estimate carries pooled and Welch t-intervals
  with exact quantiles, none with fewer than two builds an arm, and a paired
  difference when the arms hold the same bytes. The self pair's ±0.5%
  warning loses its default.

  The `R2` part also changed the step in three ways:
  - *The node check reports, never refuses.* Today `nps` refuses a search
    whose last `info nodes` is below the budget. Rarog, Basilisk, Ethereal,
    Berserk and Weiss report only completed iterations, so a probe found
    every one of their searches short of it while Stockfish, Reckless and
    Koivisto reached it. Every search's reported count is now a figure:
    searches that reached the budget, fell short or gave no count, and
    Σreported/Σrequested, per build and cycle, in every `nps` mode.
  - *A third state, `session`.* Basilisk prices the hash table as a game
    does: one fresh process per build per cycle, `ucinewgame` once, every
    position in the file's order with nothing cleared between them.
  - *A forward-compatible format.* The run directory stores arms as a list
    and contrasts as pairs, so more than two arms keeps the format.

  Later requests from the same answers, not step 16: more than two arms
  with named contrasts, a loaded read of many engines at once, and raised
  engine priority.

  Tests:
  - a planted file's digest and count are in the resolved configuration;
  - a run stopped mid-cycle resumes and replays that cycle whole;
  - a run extended from 2 to 6 cycles gives the same samples for cycles 1–2
    and the summary of all 6;
  - the schedule gives each build each position once a cycle, alternating,
    with unequal pools' unpaired builds rotating;
  - the t-intervals, the paired difference and per-cycle deviations match
    hand-computed fixtures;
  - a fixture engine that varies its `bestmove` or nodes on one position
    shows in the divergence counts;
  - one that reports short of the budget shows in the node figures and is
    not refused;
  - the cold warm search runs before the charged interval and never inside
    it;
  - `session` sends `ucinewgame` once a cycle and keeps the file's order.

  **Done 2026-12-16 (`I2`).** `nps --dir` keeps a read in a run directory
  (`searches.jsonl`, the checkpoint of complete cycles and sessions,
  `result.json`), resumes it replaying an interrupted cycle whole, and
  extends a completed one; `status` computes its figures from the journal.
  `colosseum-core` gained Student-t quantiles for any degrees of freedom;
  the host-load sampler measures overlapping groups and can count the CLI as
  the run. Evidence: `cargo test --workspace --all-targets`, 706 passed:
  - unit tests: the schedule (each build once a position a cycle, strict
    alternation, the rotation's partners, an unequal pool's unpaired build
    rotating, the file's order under `session`); published t quantiles;
    cycle rates, deviations, pooled, Welch and paired intervals against
    hand arithmetic; divergence and node counts; overlapping host-load
    groups;
  - CLI tests: a positions file's digest and count in the identity and its
    path not; equal bytes in one arm refused; a read stopped after five
    searches replays that cycle whole; 2 cycles extended to 6 keep the
    first two and `status` agrees; varying, short and missing node reports
    counted; the cold-init search before the charged one; one `ucinewgame`
    a session in the file's order.

  A real read: two byte-distinct copies of Rarog 2.8.0 an arm, arm B at
  `Hash=32`, four positions of Rarog's cohort at 50,000 nodes, `cold` with
  `--cold-init-depth 1`: every search's last count was short of the budget
  (reported over requested 0.547) and none was refused, no search diverged,
  the paired interval was given, and extending it from 2 to 3 cycles ran
  cycle 3 as session 2. The host was in use, so its rates are not a read.
- **17 `spsa` overlaps by default — `I1`, DONE 2026-12-15.**
  Maintainer decisions 2026-12-15, the day step 4 closed. *An overlap is the
  default of a new tune,* taken before item (ad)'s recovery tune, which
  step 4 and the Phase 10 record had required first: the lag's cost is nil
  in theory, in the zero-game study and on a recorded tune's update sizes,
  the mechanism is checked from outside the code, and a project that sees a
  problem passes `--overlap 0`. What that accepts: a fit that ended slightly
  worse would not show as a report, so the recovery tune is still run, after
  the change, with the projects' first overlapped tunes as further evidence;
  a cost found there returns the default to 0. *The default is chosen from
  the tune's shape, not fixed at 1:* there are two things a user wants, the
  synchronous tune or full slots, and a number that leaves slots idle at a
  small mini-match serves neither. `spsa_default_overlap` is
  `max(1, ⌈2 × slots / G⌉)`, the smallest overlap whose iterations ahead of
  the oldest hold twice the slots' games. On the recorded tune's spans it
  fills at least 99.7% of the slots at every one of 100 shapes (2 to 64
  games an iteration on 4 to 128 slots), where "twice the slots in flight"
  left a mini-match equal to the slot count at 96–98%; the study finds no
  cost at lags 8, 16 and 32
  ([`spsa-overlap-decision.md`](spsa-overlap-decision.md),
  *The default*). That the number follows the slot count was first held
  against it (the same command a different tune on another machine) and
  dropped: the concurrency is already part of a run's configuration, and
  real games do not repeat across machines. What keeps a run determinate is
  that the number is resolved once, at the start, recorded as
  `settings.overlap`, and never chosen again on a resume. Nothing else
  changed: 0 is still written nowhere, so a run directory without an overlap
  is a synchronous tune, resumes as one, and refuses an overlap named on its
  resume. `spsa plan` takes the same default for its `--concurrency`; the
  overlap shape gained `games_ahead` (`L × G`), and its smallest overlap and
  its twice-the-slots test are now on those games. Tests: the rule at nine
  shapes; a default tune resolves the configuration and hash of the number
  the rule gives (1 at 32 × 1, 4 at 8 × 15, 3 at 2 × 3) and of no other; a
  synchronous run resumed with no overlap named stays synchronous, file for
  file, and ends as the uninterrupted synchronous run; the synchronous
  golden files are unchanged but for `--overlap 0` in their commands,
  `spsa-defaults` shows the default, and `runs/spsa-overlap.json` pins a
  default tune stopped and resumed. The tests of the synchronous abandon and
  of the wave model name `--overlap 0`.
- **18 A sibling-free `nps` scaling sweep — `I1`, DONE 2026-12-15.** Found
  while closing step 5: `nps --scale-threads` pins an N-thread point to N
  whole physical cores with both SMT siblings, on its own path rather than
  `--placement auto`, so the operating system may put two of the engine's
  threads on one core and the speedup measures their placement. The
  maintainer asked for it at once (2026-12-15). Each point now holds the
  first N cores of the pool with one logical CPU each, through the same
  `SiblingPolicy` as step 5 (`scaling_placement_policy`,
  `scaling_point_cpus`); larger points still extend smaller ones, the pool
  still included CPU 0 (headroom 0, until step 19), and the report's
  `pinned_physical_cores` is unchanged. The sweep keeps no run directory,
  so no resume is affected; its resolved CPUs change, and speedups read
  before are not comparable, which the changelog says.
  - Tests: `nps.rs` on an eight-core SMT topology, the 1-, 4- and 8-thread
    points on CPUs 0, 0–3 and 0–7 and no sibling.
  - This host's dry run of `--scale-threads 1,2,4,8`: CPUs 0 / 0,2 /
    0,2,4,6 / 0,2,…,14.
  - This host, idle, Rarog `e164-pext-pgo`, `--scale-threads 1,4`, Hash
    256 fixed-total, 20 M nodes, five repetitions over startpos and a
    middlegame FEN: sibling-free 2.43 and 9.24 Mnps, speedup **3.81**; the
    `master` build at `566cca9`, with siblings, 2.41 and 9.22 Mnps, 3.83. A
    lone sweep on an idle host was not packed before either, as step 5's
    six games were not; the change removes the possibility rather than a
    loss measured here.
- **19 The `nps` scaling sweep keeps a free core — `I1`, DONE 2026-12-15.**
  Found while closing step 18: the sweep planned `auto` with headroom 0, so
  its one-thread point ran on CPU 0, where Windows services most interrupts
  and which game placement leaves free. The maintainer asked for it at once
  (2026-12-15). The sweep takes `--headroom-cores N`, the game commands'
  flag and default (1, `DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES`), accepted
  only with `--scale-threads`; the headroom is the lowest-numbered whole
  cores, as for game slots, and the resolved configuration records
  `headroom_cores`. A point with more threads than the cores left is
  refused, the headroom named; `--headroom-cores 0` is step 18's pool.
  - Tests: `nps.rs` on an eight-core SMT topology, headroom 1 putting the
    1-, 4- and 7-thread points on cores 1, 1–4 and 1–7, headroom 0 on all
    eight from core 0.
  - This host's dry run of `--scale-threads 1,2,4,8`: CPUs 2 / 2,4 /
    2,4,6,8 / 2,4,…,16; with `--headroom-cores 0`, 0 / 0,2 / … as before;
    `1,16` refused at 15 cores; `--headroom-cores` without a sweep refused
    by the parser. The command reference is regenerated.

**Exit criterion for each:** its tests pass, the command reference is
regenerated, `CHANGELOG.md` Unreleased names each change, and the run-file
schema, run-directory layout and every statistic are unchanged unless the
step says otherwise.
- **20 A refused resume names what changed — `I2`, DONE 2026-12-16.**
  Rarog's request in the adoption review: a dry run against an existing run
  directory says whether the run would resume, extend or be refused, and a
  refusal names the fields that differ. A dry run of Rarog's rar-s150-gate
  command against its 0.5.0 directory said nothing of the stored run, and
  the live refusal named only the two configuration hashes, where three
  fields under `openings.move_counters` differed; 0.6.0 itself brings such
  refusals (EPD books with move counters, multi-thread engines under
  `auto`). Done: `RunDirectoryError::ConfigMismatch` carries every field
  of the stored `resolved-config.json` that differs from the requested
  configuration, each as a JSON Pointer with both values (`config_diff`:
  objects field by field, arrays of equal length item by item, an array
  whose length changed as one field, long values summarised), and its
  message lists the first 20 and counts the rest. `RunDirectory::preview`
  answers without writing: `start`, `resume`, `restart` or `refused`, with
  the stored run's status, the reason and the differing fields; a durable
  `nps` read reads its checkpoint on top for `extend` and `report`. Every
  command's dry run with `--dir` carries it as `run_directory`, and without
  `--json` prints its summary on standard error. Tests: `config_diff` (3),
  `run_directory` (2), and `resume_preview`: start, resume after a stop, a
  changed option refused field by field, restart, the live refusal naming
  the same field, a completed run refused; the golden
  `match-changed-configuration` refusal names its three fields.
- **21 The build's commit in `--version`, `capabilities` and the run
  record — `I1`, DONE 2026-12-16.** Rarog's request in the adoption review:
  a pre-release build was identified only by its SHA-256 and by asking
  which commit it came from, as the check of `566cca9` had to. Done:
  `crates/colosseum-cli/build.rs` reads `git rev-parse HEAD`, and `git
  status` over the workspace manifest, lock and toolchain file and each
  crate's `Cargo.toml`, `build.rs` and `src/` for the dirty flag; it reruns
  when one of those, `HEAD`, its branch or the packed refs change, so a
  change to documentation or tests neither rebuilds the CLI nor marks it
  dirty. `--version` is `colosseum-cli X.Y.Z (<commit>)`, with `, dirty`
  when it applies, and the version alone without git. `capabilities`
  reports it as `build`; the run record keeps `product_revision` and
  `product_dirty` beside `product_version`, and a resume by another build
  adds a `build-changed` anomaly naming both. The archive smoke accepts the
  version with or without a commit and on CI requires a clean one. Tests:
  `build_info`, the run record's build and its `build-changed` note,
  capabilities' text and JSON, `--version` against the build's own text.
- **22 A plan reads the run file of the run it plans — `I1`, DONE
  2026-12-16.** Basilisk's request C1 in the adoption review: `spsa plan
  --run-file spsa-tune.toml` failed on the run file's first play-only key
  (`--base-ms`), as in 0.5.0, so a project restated games per iteration,
  concurrency and `r-end` by hand and a plan could drift from its tune.
  Done: `spsa plan`, `tournament plan` and `gauntlet` take from a run file
  only the options their parser has (read from the Clap model, the global
  options included) and name the rest on standard error. Run files are now
  expanded and the arguments parsed before the Tokio runtime starts:
  building the command tree inside `run`'s future overflowed the main
  thread's stack in a debug build. Tests: `planning_command`'s subsets, and
  a CLI test in which a tune's run file plans exactly what the explicit
  flags plan, a command-line flag still overrides it, and a tournament's
  run file plans a tournament.

  Rarog's re-check of the first candidate (`3f0adae`) found that `tournament
  run --format gauntlet` was taken for the `gauntlet` planner: the command
  was looked for as any word of the command line, and the format's value
  spelled it, so the run dropped its run file's book, concurrency and
  placement with only a note (its clock was the default anyway). The
  command is now the first word that names one and is not an option's value
  (`command_words`, which reads from the Clap model which options take a
  value), and the same rule decides whether the command line names a
  command at all, where a value such as `--format gauntlet` without a
  command counted as one before. Tests: the unit cases, and a CLI test in
  which a gauntlet-format run, its command on the command line or in the
  run file, keeps every run-file option.

## Refused

Requests the CLI does not take, each with what it offers instead.

- **10 The conversion read in `results.txt` — `I1`, REJECTED 2026-11-20.**
  Rarog request 8 (was 12.17): per engine, the draws and losses after it
  held at least a minor piece's material advantage for 12 plies, a lone
  minor excluded, per 1,000 games. The measure and both of its thresholds
  are one project's; every move of every game is in the PGN the CLI writes,
  which is all the measure needs.
- **11 SPSA stop verdicts and a checkpoint grid — `R2`, REJECTED
  2026-11-14.** The policy half of Rarog request 9: `spsa status` printing
  a checkpoint verdict and a run file registering checkpoints so a tune
  stops itself. A verdict read at a grid is a sequential decision whose
  error rates depend on the grid, and the ceiling and what a stop means are
  project process. The CLI gives `spsa read --json`; a project pauses a tune
  with `--stop-after-iteration` (record 12.11).
- **12 Waiting for an idle host — `I1`, REJECTED 2026-11-20.** The wait of
  Rarog requests 6 and 10 (part of 12.15): `--idle-wait`,
  `--idle-threshold` (20%), `--on-busy start|refuse` and
  `--disturbance-limit` (5%), with a progress line and a `results.txt` flag
  past the limit. Each is a threshold or a policy of one client. Step 6
  gives the figures, and `host-load --json` lets a client decide before it
  starts a run.
