# Colosseum CLI changelog

All notable changes to Colosseum CLI are documented here. Each is added
under `[Unreleased]` when it lands; a release dates that section. The section
opens with a short summary and a `### Highlights` list of the basics: the
release page shows those and links the rest, which is the whole section.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.1] — 2026-12-28

A run whose engine lacks a requested UCI option is now refused before it plays,
instead of playing silently without the option. Nothing else about how games
are played changes. Runs interrupted under 0.7.0 resume; one started with an
option its engine does not list needs `--allow-unsupported-options`.

### Highlights
- **Options are checked before play** and in the dry run: an unknown name, or a
  value outside the engine's type and range, is refused with the engine and the
  option named.
- **The run record names the options** each engine was sent.
- **`--allow-unsupported-options`** sends them regardless; off by default.

### Added
- **`--allow-unsupported-options`** for `match`, `sprt`, `calibrate`, `spsa` and
  `tournament run` sends options the engine does not list, as 0.7.0 did. It is
  off by default, and the run warns of each such option and records it. An
  interrupted run that was started with such an option resumes with the flag.
- **The options each engine was sent** are in `run-record.json` under
  `workflow.engine_options`, and in `--dry-run --json` as `engine_options`.

### Changed
- **`--dry-run` starts the engines that are given an option**, to check it. It
  still plays no game, and starts no other engine.

### Fixed
- **An option the engine does not have is refused.** `match`, `sprt`,
  `calibrate`, `spsa` and `tournament run` sent such an option without a word,
  and the engine played without it. Before the first game and in the dry run
  they now compare every option with those the engine lists, and refuse an
  unknown name, or a value of the wrong type or outside the engine's range,
  naming the engine and the option. The name must be spelled as the engine
  spells it.
  See [docs/cli/engine-controls.md](docs/cli/engine-controls.md)

## [0.7.0] — 2026-12-22

Speed reads under the load of a real test, and most of what only Windows on
x64 could measure now on Linux, macOS and Windows on Arm too. `--placement
auto` changes on processors with fast and slow cores: it refuses there and
lists the cores to choose from. Runs interrupted under 0.6.0 resume, except
those with `--placement auto` on such a processor.

### Highlights
- **Speed under load**: `nps --loaded N` runs many engines at once and times
  each by its own CPU time.
- **The same diagnostics everywhere**: how long an engine was kept off its
  processors is now read on Linux, macOS and Windows on Arm too.
- **`--placement auto` no longer chooses between fast and slow cores.** On a
  hybrid processor it prints the CPUs of each type for you to pick;
  `capabilities` lists them as well.
- **Speed and depth by side**, over a run and over each fifth of it, in `stats`
  and the results.
- **Pondering checked**: a `bestmove` sent too early is counted, and so is how
  soon each `ponderhit` came.
- **A warning when an engine has more threads than CPUs** in its game slot.
- **macOS**: thread-scaling reads run, without pinning and saying so, and no
  engine outlives a CLI that was killed.

### Added
- **A warning when an engine has more threads than CPUs.** With `Threads=2`
  and the default one core per game, `--placement auto` runs a two-thread
  engine on one logical CPU. The dry run and the run now say so on standard
  error, `--dry-run --json` lists each such engine in `thread_warnings`, and
  `run-record.json` keeps it as a `threads-over-cpus` anomaly. Nothing is
  refused, and `--placement off` and an explicit CPU list warn of nothing.
  See [docs/cli/cpu-topology.md](docs/cli/cpu-topology.md)
- **A `bestmove` sent while pondering is counted.** An engine that answers
  before `ponderhit` or `stop` breaks the UCI protocol, and nothing said so.
  Runs with `--ponder` now count it per engine in `games.jsonl`,
  `results.txt`, `result.json` and `stats`, and log it in `run.log`;
  `games.jsonl` also names the half-move of each. Games are
  played and scored as before, so an early move that is played still costs no
  clock time, and a run with a non-zero count is not a clean strength result.
  See [docs/cli/match.md](docs/cli/match.md)
- **How soon each `ponderhit` came after its `go ponder`.** When the opponent
  answers at once, the engine's clock starts a moment after it began to
  ponder. Runs with `--ponder` keep every such gap in `games.jsonl`, and
  `results.txt`, `result.json` and `stats` give each engine's number of
  `ponderhit`s with the smallest and the median gap.
  See [docs/cli/stats.md](docs/cli/stats.md)
- **Speed under load.** `nps --loaded N` runs N one-thread engines at once,
  half for each arm, each on a physical core of its own, so both arms meet the
  memory traffic and shared cache of a real test. Each engine is timed by its
  process's CPU time. The arms exchange cores every cycle, `--count-positions`
  says how many positions count, and an engine that is done keeps searching
  until the last one is. Everything else works as in other reads, `--dir`
  included. It needs `--state session`. macOS cannot pin, and its reads say so.
  See [docs/cli/nps.md](docs/cli/nps.md#a-loaded-read)
- **On Windows Arm64, Linux and macOS, how long an engine was kept off its
  processors.** `games.jsonl` and the report of a lost game give `held_ns`,
  `kernel_ns` and `page_faults` of each side's searches there too, as on x86-64
  Windows. `capabilities` says which clock reads an engine's CPU time, or why
  there is none.
  See [docs/cli/run-directories.md](docs/cli/run-directories.md)
- **Which cores are fast.** `capabilities` lists the host's core types with
  their cores, the fastest first (`core_types`), or says why they are not known.
  On Linux it also reads the kernel's list of each core type's CPUs. macOS
  gives the number of each type.
  See [docs/cli/cpu-topology.md](docs/cli/cpu-topology.md)
- **`nps --scale-threads` without pinning** on macOS, which cannot pin a
  process and refused the sweep before. It uses at most as many threads as there
  are fast cores, and its output says that nothing was pinned.
  See [docs/cli/nps.md](docs/cli/nps.md#without-pinning)
- **Speed and depth by side.** `stats`, `result.json` and `results.txt` give
  each engine's nodes per second over its own time, without the harness's
  round trip, and for a two-engine run the ratio of the sides, and each side's
  speed and depth over each fifth of the games, with the fifth's time window, so
  that a drift over the run shows.
  See [docs/cli/stats.md](docs/cli/stats.md)

### Changed
- **`--placement auto` no longer chooses between core types.** On a processor
  with fast and slow cores it refuses and prints the CPUs of each type and of
  all of them, to pass to `--placement`: only you know whether a run should
  use the fast cores, the slow ones or all. Before, it took the fast cores on
  Windows, and on Linux only where the kernel gave them a higher capacity.
  Where the system cannot pin at all, as on macOS, `auto` and CPU lists now
  say so. `nps --scale-threads` refuses the same way, and takes `--cores` to
  run on cores of your choice.
  See [docs/cli/cpu-topology.md](docs/cli/cpu-topology.md)
- **An `nps` engine with `--cores` is pinned before it starts** on Windows
  and Linux, where it ran its first instructions on any CPU before.

### Fixed
- **Engines end when the CLI is killed on macOS.** One that did not notice that
  its input had closed could run on alone.
- **The Intel build measures host load correctly on Apple Silicon.** Under
  Rosetta it took an engine's CPU time as 42 times smaller than it was, so the
  engines' own work counted as outside load.
- **A run's `--json` output and its record hold the same host load.** The
  output could count one more half-second interval, which closed after
  `run-record.json` was finished.

## [0.6.0] — 2026-12-16

SPSA tunes that keep every slot busy, more to measure, and nothing decided
for you. Some games change, where an
engine was sent something wrong before or shared a core with its own
threads. A few runs interrupted under 0.5.0 are refused on resume, and the
refusal says what changed.

### Highlights
- **SPSA tunes overlap their iterations**, so no slot waits for an
  iteration's slowest game and a tune plays more games an hour. `spsa read`
  reports whether a tune still has gradient.
- **Speed reads that resume and extend**: `nps --dir` keeps an A/B read in
  a run directory.
- **The load on the game CPUs**, measured and recorded in every run;
  `host-load` reads it without starting a run.
- **Clocks with moves per period**, such as 40 moves in 10 seconds.
- **Engines are sent the right clock and position**: the opponent's own
  increment, and an EPD book's move counters.
- **Multi-thread engines get one logical CPU per core** under `--placement
  auto`.
- **`--version` names the commit** it was built from, and there are archives
  for Linux on Arm and macOS on Intel.
- **`sprt --preset` is gone**: a test states its model, hypotheses and error
  rates.

### Added
- **Durable, extendable NPS reads.** `nps --dir <DIR>` keeps an A/B read in a
  run directory: every search in `searches.jsonl`, a checkpoint, the figures
  in `result.json`, and `status` computes them again from the journal. An
  interrupted read resumes, a cycle it cut short is run again whole, and a
  completed read given more `--cycles` runs only the new ones. Positions
  come from `--positions-file` (`.epd`, `.fen`, or `.jsonl` with a `fen`
  field). `--a-option` and `--b-option` set UCI options per arm. `--state
  session` gives each build a fresh process per cycle that searches every
  position in the file's order with nothing cleared between them, and
  `--cold-init-depth D` warms a cold process with `go depth D` before the
  charged search. A read reports each build's rate in each cycle (its nodes
  over its summed time), each arm's cycle rate and its deviation from the
  arm's median cycle, the difference of the arms' levels with pooled and
  Welch Student-t intervals (and a paired one when the arms hold the same
  bytes), how many searches' node counts reached the budget, fell short or
  were missing, and how many searches differ in move or node count from
  their arm's first search of the same position. A durable read also records
  each cycle's busy share of the host outside the read. See
  [docs/cli/nps.md](docs/cli/nps.md)
- **How busy the game CPUs are with other work, measured and recorded.**
  Before its first game every `match`, `sprt`, `calibrate`, `spsa` and
  `tournament` run reads its game CPUs for `--idle-window` seconds (default
  3; 0 skips it; `COLOSSEUM_IDLE_WINDOW` sets the default) and keeps each
  CPU's busy share in the run record and the `--json` output. While it
  plays, it reads every 500 ms how much of each slot's CPU time went to
  work that is not the run's own engines: each game's journal record
  carries `outside_share_max`, the highest such share during the game, and
  the run record, `status` and `--json` keep each slot's mean, 95th
  percentile and highest share. A slot's figure also covers the free SMT
  siblings of its CPUs, whose load slows its engines; with engines not
  pinned (`--placement off`, and always on macOS) one figure covers the
  whole host. `colosseum-cli host-load` reads each CPU, and with a run's
  command line after `--` each of its slots, without starting anything. The
  figures are numbers only: no run waits for a quiet host or drops a game.
  The run record's schema is 7; `status` still reads 5 and 6
- **`spsa` keeps its slots full across iterations by default.** The games
  of the next iterations start while an iteration is still playing, so no
  slot waits for an iteration's slowest game: on a 15-slot tune of 30 games
  an iteration, about 1.24 times the games an hour. A new tune takes the
  smallest overlap that keeps its slots full for its games per iteration and
  its concurrency (1 when games per iteration is at least twice the
  concurrency, more for a smaller mini-match), so games per iteration no
  longer needs to be a multiple of the slot count, or to match it.
  `--overlap L` (run-file key `overlap`) sets it yourself and `--overlap 0`
  is the synchronous tune exactly as before. With an overlap `L` the arms of
  iteration `k` stand on the centres after `k - L` updates; every update is
  still one whole mini-match, applied in order, and the tune is still a
  function of its configuration, seed and results, so a stopped and resumed
  tune ends where an uninterrupted one would. The overlap is resolved to a
  number when a run starts and recorded as `settings.overlap`; a run resumes
  only with it, and a run directory with none recorded, from this or an
  earlier version, is synchronous and stays so. A synchronous run's
  configuration, its hash and its files do not mention the option. Each game
  of an overlapped tune records the updates behind its arms as
  `center_updates` in `games.jsonl` and as the PGN tag
  `ColosseumSpsaCenterUpdates`. `spsa status`, `history`, `read` and the
  final report state the overlap, and arm-clamp counts are taken on the
  centres the arms stood on. `spsa plan` and the dry run report what the
  overlap keeps in flight and the smallest overlap that holds twice the
  slots' games ahead; the wave shape is `--overlap 0`'s
- Time controls with a number of moves per period, such as 40 moves in 10
  seconds, repeating: `--a-moves-per-period 40 --a-base-ms 10000` and the
  same for B, or `--moves-per-period` in `spsa` and `tournament run`, with
  an increment if wanted. Engines are sent `movestogo`, unused time carries
  into the next period, and one side may have periods while the other has
  not. A forfeit's forensic shows each search's `movestogo`
- `spsa read <run-dir>` reports the figures that say whether a tune still
  has gradient, without changing it and while it runs: each knob's `z` over a
  window (the last 1,000 iterations by default), the largest `|z|` and the
  excess `Σ z² − n`, the cross-fitted gain since iteration 0 and in the
  window with sign-randomised null SDs, each knob's push toward its nearer
  bound, and the run's faults; `--json` under schema
  `colosseum-spsa-read-v1`. It states no verdict: the lines you read the
  figures against are yours. It
  checks the journal's replay against the run's recorded centres first. It
  relies on the tune's sign stream (`spsa-perturbations`, draw `k × n + i`,
  odd is `+1`) and gain schedule (`c_k = c0 / (k+1)^0.102`,
  `a_k = a0 / (A+k+1)^0.601`, a move of `a_k / c_k × D × sign`), which are
  now a stated contract: a change to either is a versioned break
- A tune with `--stop-after-iteration` below its total reports how long is
  left to the stop as well as to the end: a `time to stop` line in every
  progress block and its `run.log` entry, and the time to the stop in
  `spsa status` (`eta.stop_point` in JSON). Both come from the same
  observed rate; a resume with a new stop reports the new one
- `results.txt` of a `match`, `sprt` or `calibrate` run starts with its
  paired score: Elo and nElo with their 95% intervals, and the pentanomial,
  in the words the progress block uses; `run-record.json` and the `--json`
  value carry the same under `results.paired`
- With a node budget, `results.txt`, `stats` and the telemetry
  (`node_budget`) give each side's largest reported node count and how many
  of its moves reported more nodes than its budget, so an engine that
  overshoots or ignores its budget is visible. The PGN names each budgeted
  side's budget in `WhiteNodeBudget` / `BlackNodeBudget` tags
- Each engine move's PGN comment ends with the mover's clock after the
  move, in milliseconds: `c=2970ms`, the clock the engine is sent for its
  next search. A side on a fixed time per move, nodes or depth has no
  clock and no `c`. The comment form is `colosseum-move-comment/4` in the
  run record
- `spsa plan`, `tournament plan` and `gauntlet` read the run file of the
  run they plan: each takes the options it has and leaves out, naming them
  on standard error, those that only playing the run uses, where an option
  such as `base-ms` stopped it. A plan made from a tune's own run file
  describes that tune. See [docs/cli/run-files.md](docs/cli/run-files.md)
- A resume refused for a changed configuration names every field that
  differs, as a JSON Pointer with its stored and requested value, where it
  named only the two hashes. `--dry-run` with `--dir` says what the
  directory would do before anything runs: `start`, `resume`, `restart`,
  `refused` (with the reason and the differing fields) or, for a durable
  `nps` read, `extend` or `report`, in the `run_directory` value of the
  dry run's output. See
  [docs/cli/run-directories.md](docs/cli/run-directories.md)
- `--version` names the commit the binary was built from, and `dirty` when
  its sources differed from that commit: `colosseum-cli 0.6.0 (<commit>)`.
  `capabilities` reports the same under `build`, and every run record keeps
  it as `product_revision` and `product_dirty`; a run resumed by a different
  build gets a `build-changed` anomaly naming both builds. A build made
  without git (from a source archive) prints the version alone
- Release archives for Linux on Arm (`linux-arm64`) and macOS on Intel
  (`macos-x64`), beside the Windows x64 and Arm, Linux x64 and macOS Apple
  Silicon ones. Every archive is now checked before release with a short
  match as well as `--version`, `--help` and `self-test`

### Fixed
- A stopped `spsa` run ends when asked: at the end of `--stop-grace-secs`,
  or at once on a second interrupt, the mini-match in flight is abandoned
  and a resume plays it again. It was always played to its end
- A tune stopped before its first iteration is committed, or before its
  `--final-window-percent` window starts, is recorded as `cancelled` and
  exits with code 6, without tuned values. It failed with code 3 and was
  recorded as `aborted`
- A tournament interrupted while its last game finishes is `completed`, as
  a match is, when every game was played. It was recorded as `cancelled`
  and exited with code 6
- A `match` run record's `official_sample` holds the pentanomial and the
  complete pairs of the paired sample; it held five zeros
- With a different clock for each side, an engine is told its opponent's
  own increment: `winc` comes from White's control and `binc` from
  Black's. Before, the engine to move was sent its own increment as both.
  Games where both sides have the same clock are unchanged
- A game whose start position does not parse is refused with an error
  naming the game and the FEN, and the run stops; it was played from the
  standard position while the engines were sent the FEN. Books are checked
  when they load, so no run is known to have reached it
- An EPD opening keeps its move counters: the halfmove clock and fullmove
  number after the four EPD fields, or the `hmvc` and `fmvn` opcodes, reach
  the engines instead of `0 1` always. A line with neither still starts at
  `0 1`. Games from a book with counters change: an engine that plans its
  time by move number sees the real one, and the 50-move rule counts from
  the book's clock

### Removed
- `sprt --preset gainer|simplify`. A test states its model, both hypotheses
  and both error rates (`--model normalized --elo0 0 --elo1 5 --alpha 0.05
  --beta 0.05` is what `gainer` was); keep a project's designs in a run
  file. An interrupted SPRT run started with a preset is refused on resume;
  one started without resumes as before

### Changed
- `nps` comparisons search each build at each position once a cycle, in
  pairs whose partners rotate, instead of every A build against every B
  build: a read of four builds an arm takes a quarter of the time. A seed
  gives a different order than in 0.5.0. `--repetitions` is now `--cycles`
  (the old name still works). The JSON report no longer lists the schedule
  (each sample carries its own place in it), and `per_round_ratio_sd`
  moved into `contrasts`
- `nps` no longer refuses a search whose last reported node count is below
  the budget, which every search of an engine that reports only completed
  iterations was: the count is recorded and counted, and the rate is still
  the requested nodes over the harness time
- The self pair's ±0.5% warning has no default: `--self-tolerance-percent`
  warns only when given. The self pair's difference is always reported
- `--placement auto` gives engines that run more than one thread one logical
  CPU per physical core. When any engine of a run has its thread option
  (`Threads` and the like) set above 1, each slot holds the lowest-numbered
  logical CPU of each of its cores and no SMT sibling, so the operating
  system can no longer put two of an engine's threads on one core: a
  four-thread engine read 2.5–2.7 times its one-thread speed in a slot with
  siblings and about 4 without. Give the slot as many cores as threads with
  `--cores-per-game` or `--cores-per-engine`. The resolved configuration says
  `"siblings": "one-logical-cpu-per-core"` in its placement policy when the
  rule applies; one-thread runs, explicit CPU lists and `--placement off` are
  unchanged, and so are their configurations. An interrupted run with a
  multi-thread engine under `auto`, started by an earlier version, is
  refused on resume; start it again
- `nps --scale-threads` pins each point to one logical CPU per physical
  core, with no SMT sibling: its N-thread point holds N logical CPUs where it
  held N whole cores with their siblings, so the engine's threads cannot
  share a core and the speedup measures the engine rather than where its
  threads were put. Speedups read before are not comparable with new ones
- `nps --scale-threads` leaves one whole physical core free, as game
  placement does, so CPU 0 is no longer measured: the sweep's points start
  at core 1, and a 16-core host sweeps up to 15 threads. `--headroom-cores N`
  sets how many cores are left free; `--headroom-cores 0` restores every
  core
- The PGN `TimeControl` tag has the standard form, in seconds: `3+0.03`
  where it was `white 3000ms+30ms; black 3000ms+30ms`. A fixed time per move
  is `0.1/move`, and fixed nodes or depth are `-`, with the depth in the new
  `WhiteDepthLimit` / `BlackDepthLimit` tags. Sides with different controls
  have `WhiteTimeControl` and `BlackTimeControl` instead. A script that
  reads the old form needs the new one; a run started by an earlier version
  and resumed has both in its `games.pgn`
- `spsa status` reports figures in place of its observed / not-observed
  heuristics: each knob's share of centres on a bound, its net movement and
  the latest third's span as shares of the range, beside its perturbation.
  The thresholds it compared them with (20%, 1%, 1% and a perturbation of
  0.5) are gone; JSON status is schema version 2, with the figures in
  `bound_contact_share`, `net_movement_share_of_range` and
  `latest_third_span_share_of_range`
- `book slice` writes whole FENs, move counters included, so a shard plays
  as its book does; it wrote the four EPD fields alone
- A run from an EPD book records where its positions' move counters came
  from (`openings.move_counters` in the resolved configuration). That
  changes the configuration of every EPD run, so an interrupted EPD-book run
  started by an earlier version is refused on resume; start it again
- Colosseum CLI has its own repository,
  [maelic13/colosseum-cli](https://github.com/maelic13/colosseum-cli), and
  releases are tagged `vX.Y.Z`; the earlier `cli-v` releases carry the same
  `v` tags. The desktop application is
  [maelic13/colosseum](https://github.com/maelic13/colosseum)

## [0.5.0] — 2026-10-29

Reading a run at a glance: every count is in games, the console keeps a
short final report and the detailed results go to a file, and one binary run
twice is reported as two engines. Reporting only: no game is played, paired,
scored or tested differently.

### Changed
- Runs report games, not pairs. `sprt` and `calibrate` progress counts the
  games in complete colour-reversed pairs, so the count and the games/hour
  rate beside it agree; `--progress-every` for both is in games and defaults
  to 20. The SPRT report gives its sample, post-terminal evidence and cap in
  games and says at which game a boundary was reached or the fault limit
  exceeded. `match`, `stats` and `spsa --dry-run` likewise report games
- `match`, `sprt`, `calibrate` and tournaments end with their own short
  report again. Each engine's results by colour, how the games ended, the
  faults, each engine's search and a tournament's pairs go to `results.txt`
  in the run directory, which the report names; they stay in
  `run-record.json` and the `--json` value as before
- `run.log` stop and resume events and `status` of an `sprt` or `calibrate`
  run count games
- Two engines of one name — one binary run twice with different options and
  no `--a-label`/`--b-label` — are named `name (A)` and `name (B)` in
  `games.pgn`, progress blocks and every report, and the `match` and `sprt`
  dry runs say so

### Fixed
- Search telemetry of a two-engine run is kept per side, not per name. Two
  sides of one name were merged into one engine's search line at the end of
  the run and in `stats`; scoring was never affected. `stats` on an earlier
  run directory now splits them too

## [0.4.0] — 2026-10-22

What reading a finished run without a parser of your own asked for: each
engine's results by colour, its search at the end of the run, and where a
tune's arms ran into a range end. Reporting only: no game is played, paired,
scored or tested differently.

### Added
- `match`, `sprt` and `calibrate` end by printing each engine's wins, draws,
  losses, score and games as White and as Black, counting only the games the
  run counted, and each engine's search: annotated moves, depth, nodes and
  time per move and nodes per second. The same figures are kept in
  `run-record.json` under `results` and in the `--json` value
- `stats` splits a two-engine run's games by colour, in text and JSON
- Search telemetry reports nodes per move in its text line and
  `nodes_per_second`, total nodes over total search time, beside the
  per-move mean implied NPS
- A finished or stopped tune counts, per parameter, the iterations on which
  an arm was clamped at a range end — `centre - c` below the minimum or
  `centre + c` above the maximum — prints them as `clamped` in its final
  report and keeps one warning per such parameter in `result.json`
- `spsa history` shows those counts as they ran: `clamped_at_min` and
  `clamped_at_max` per row in JSON, and `<N` / `>N` beside a centre in the
  table
- `spsa --dry-run` warns about every parameter whose first arms, `initial ±
  c_0`, already leave its range, and lists them as `rail_warnings` in its
  JSON. It is a warning, not a refusal
- Tournaments report every pair: W/D/L, score and Elo with a 95% interval
  from each engine's side, the pentanomial and its Elo where games are
  colour-paired, and the result without fault-scored games. A gauntlet
  reports from its seed's side; a round robin gives the full matrix. They are
  in `stats`, at the end of the run and in `run-record.json`
- Tournament standings list every participant, each estimated rating with
  its interval and each pinned one marked fixed, in progress blocks, at the
  end of the run and in `status`
- How the counted games ended, overall and per engine, and the faulted games
  grouped by engine, kind, when they happened and how they were scored, with
  each engine's losses on time, in `stats` and at the end of `match`, `sprt`,
  `calibrate` and tournaments
- Search telemetry gives the depth over the moves without a mate score, with
  its move count, beside the depth over every move
- `standings.csv` fills `AvgNps` with each engine's total nodes over total
  search time
- `spsa status` gives each parameter's clamp counts, as `arm_clamps` in JSON

### Changed
- `run-record.json` is schema version 6, and an SPSA `result.json` is schema
  version 4. `status` still reads a version 5 run record
- A tournament's run record counts its colour pairs, as `stats` does,
  instead of every game as unpaired

### Fixed
- `stats` on a tournament no longer pools all opponents into one
  pentanomial and Elo, which was not a rating: the score against the field is
  labelled as such and the statistics are per pair. Its pair count now agrees
  with the run record's
- `stats --subject` on a run directory reports from that engine's side, and
  refuses a name that is none of the run's engines; it was silently ignored
- `status` prints in ASCII what an earlier version stored with other symbols
- Console output is plain ASCII, so a Windows console no longer shows
  symbols such as the dash in tournament standings as `ÔÇö`. Dashes print as
  `-`, plus-or-minus as `+/-`, multiplication as `x` and ranges as `..`; the
  same applies to `failed-games/` reports

## [0.3.0] — 2026-10-14

What moving engine data generation onto the harness asked for: the rules
counting repetitions as the Laws of Chess do, and short games played at
least as fast as other runners play them.

### Changed
- `tournament` and `gauntlet` keep each game slot's engine processes from
  game to game, like `match`, `sprt` and `spsa`, instead of starting two
  fresh processes for every game. Short games no longer pay an engine's
  start-up and handshake each time. `--engine-processes per-game` restores
  fresh processes. The setting is part of a tournament's configuration, so
  a tournament run directory from an earlier version is refused on resume
  as a changed configuration
- Commands reach an engine sooner and cost the harness less CPU: each engine
  has its own thread writing its input, and each command is one write. On
  Windows every command used to wait on the runtime's shared thread pool
  three times. The time charged to an engine's clock still runs from the
  `go` to the arrival of its `bestmove`

### Fixed
- Threefold repetition now counts the position a game starts from, as the
  Laws of Chess do: the start position (an EPD/FEN opening, or the position
  before a PGN opening's first move or `startpos`) occurring for the third
  time ends the game as a draw. Before, the start position needed a fourth
  occurrence. This is a rules fix in every command that plays games. It can
  shorten games whose start position recurs, and rarely changes their
  result; other games are unchanged. A run resumed from an earlier version
  plays its remaining games under the corrected rule

## [0.2.0] — 2026-09-25

What the first weeks of use asked for: resumed runs that keep their time and
say where they stand, a readable SPSA trajectory, and tunes that continue
from a finished one.

### Added
- `spsa history` prints a tune's centre vector after every completed
  iteration — as a table, CSV or JSON, optionally every Nth iteration — and
  works while the tune is still running
- `spsa --seed-from <run dir>` starts a new tune from a completed tune's final
  rounded values, keeping its parameters and bounds unless `--tune` gives new
  ones for the same parameters
- A warning, kept in the run record, when an option list on the command line
  replaces a run file's list and drops entries it named — such as a side's
  `Hash` and `Threads` options

### Changed
- A resumed run's progress blocks and final report show the run's total
  elapsed time, carried across every stop and resume, instead of restarting
  from zero. The pause between invocations is not counted, and the remaining
  time is still estimated from the current invocation's rate
- `spsa status` gives an ETA for a tune that has been stopped and resumed
- Every SPRT progress block, and the start of the run, shows what is being
  tested: the Elo bounds in their model, alpha and beta, and the preset they
  came from
- A resumed run says where it stood — "resuming: 1240 of 2000 games
  complete, 760 to play" — and with `--json` the JSON value carries the same
  facts as `resume`

### Fixed
- The resume note no longer reads "resuming 0 durable game(s)"
- `run.log` records a clean stop and a resume, as its documentation promised

## [0.1.0] — 2026-09-22

The first release of **Colosseum CLI**, a command-line harness for testing
chess engines. Point it at ordinary UCI executables — no plugin, manifest or
special build — and it plays matches, runs SPRT tests, tunes parameters with
SPSA, holds tournaments and measures speed, recording everything needed to
check or repeat a result later. It runs without a display, on a workstation or
a server.

### Highlights
- **`match`** — a fixed number of games between two engines, with an Elo
  estimate and its error bars
- **`sprt`** — the standard test for "is this change an improvement?": plays
  game pairs until the answer is clear or the cap is reached
- **`spsa`** — tunes an engine's numeric options, with `spsa plan` to cost a
  tune before starting it and `spsa status` to watch one while it runs
- **`tournament`** — round-robin and gauntlet events with joint ratings,
  standings and crosstable exports
- **`nps`** — engine speed at a fixed node count, A/B comparison between
  builds, and thread-scaling sweeps
- **`suite`** — scores an engine on an EPD/FEN test-position set
- **`engine inspect` / `engine check`** — shows what an engine reports and
  checks that it speaks UCI correctly before you spend hours on it
- **Interrupt and resume** — every long run can be stopped with Ctrl+C and
  picks up where it left off when the same command is run again

### Getting started
Download the archive for your system from the assets of this release:

| System | File |
|---|---|
| Windows x64 | `colosseum-cli-0.1.0-windows-x64.zip` |
| Windows on Arm | `colosseum-cli-0.1.0-windows-arm64.zip` |
| Linux x64 | `colosseum-cli-0.1.0-linux-x64.tar.gz` |
| macOS (Apple silicon) | `colosseum-cli-0.1.0-macos-arm64.tar.gz` |

Unpack it and run `colosseum-cli self-test` to confirm it works on your
machine. The archive includes the full guide in `docs/cli/`; it is also
online as the
[guide for this version](https://github.com/maelic13/colosseum-cli/blob/v0.1.0/docs/cli/README.md),
starting with the
[quickstart](https://github.com/maelic13/colosseum-cli/blob/v0.1.0/docs/cli/quickstart.md).

**What `0.x` means.** Commands, options, run files, the run-directory layout,
JSON output and exit codes may still change in a `0.x` minor release, and
this changelog will say so when they do. Automation that depends on them
should pin a specific version. Version `1.0.0` will be the promise that they
keep working.

### Added

#### Testing engines against each other
- Fixed-length matches with Elo and normalized-Elo estimates, played in
  colour-reversed pairs, from an opening book if you give one
- SPRT with ready-made settings for the two common questions — "is it
  stronger?" (`--preset gainer`) and "is this simplification no weaker?"
  (`--preset simplify`) — or your own bounds, a cap on the number of pairs, and
  a clear verdict: stronger, not stronger, or not yet decided
- Calibration: two copies of the same engine played against each other, to
  measure how much the result varies on your machine before trusting a
  small difference
- Time controls per side — move time, clock plus increment, fixed depth or
  fixed nodes — with an optional safety margin before a slow move loses on
  time
- Optional pondering, recorded with the run
- Games are played to the end. Draw and resignation adjudication are off
  unless you ask for them with `--draw-adjudication` or
  `--resign-adjudication`, and a rule setting given without its switch is
  refused rather than ignored
- Standard chess only: a Chess960 request is refused with an explanation
  rather than played wrongly

#### Tuning
- SPSA tuning of an engine's numeric (spin) options, described in a short
  TOML file
- `spsa plan` estimates the number of games and the wall time before you
  start; `spsa status` shows progress, an ETA and how each parameter is
  moving
- `spsa --stop-after-iteration N` stops a tune at a planned point without
  changing where it is heading when resumed
- The result records exactly which values were chosen, and
  `sprt --apply` tests the tuned values against the originals, refusing if
  the engine executable has changed since the tune

#### Tournaments
- Round-robin and gauntlet tournaments from one planner, with joint ratings
  and error bars, standings and crosstable CSV exports
- `--anchor` fixes one engine's rating; `--fixed <index>:<rating>` pins
  several engines at ratings you supply and rates only the others

#### Measuring speed and strength on positions
- Nodes-per-second measured at a fixed node count, A/B comparison of
  several builds with a fair alternating schedule, and thread-scaling
  sweeps
- EPD/FEN position suites with best-move and avoid-move scoring, resumable
  and comparable against an earlier run

#### Opening books and statistics
- Book tools: hash, verify, summarize and slice EPD/PGN books
- Openings are used in order from `--book-start`; a run that would need more
  openings than the book has left is refused, naming the shortfall, instead
  of silently repeating them (`--book-wrap` allows reuse), and `--dry-run`
  shows exactly which openings a run will use
- `stats` recomputes a result from a run directory or a PGN file, and plans
  how many games a test needs for the precision you want
- Every game in the PGN carries score, depth, time and nodes after each
  engine move, and `stats` summarizes them per engine

#### Runs you can trust and repeat
- Every run gets its own directory with the resolved configuration, the
  engines' executable hashes, the random seed and every game, so a result
  can be checked or reproduced later; `status` reads it without changing it
- A crashed, hung or misbehaving engine is recorded with evidence and
  attributed to the side that failed; a run is marked invalid only past the
  fault allowance you set
- Ctrl+C stops starting new games, lets the games in progress finish,
  saves and exits; a second Ctrl+C stops immediately. Either way, running
  the same command again resumes the run
- `--placement auto` pins engines to CPU cores chosen from what the
  operating system reports — keeping one core free, preferring
  performance cores and keeping each game on one cache and memory node —
  and refuses with an explanation when the system does not report enough
  to decide
- Optional TOML run files that can inherit from each other, with
  command-line options taking precedence
- `--dry-run` shows the complete resolved plan without starting an engine,
  and `--json` gives machine-readable output for every command
- `self-test` and `capabilities` check the installation and report what
  the system supports
