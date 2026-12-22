# Colosseum CLI 0.7.0 record: requests 23–39

The requests plan's steps 23–39, finished and published as CLI 0.7.0
(2026-12-22), moved here from [`PLAN.md`](../../PLAN.md) §S8 when the release
was prepared. A step keeps its number; 23, 24 and 26 were refused. A reference
to a plan section is to the plan of its time.

## The adoption review

Before the release the maintainer asked both validation projects whether they
accept 0.7.0 and need anything more (2026-12-21). Both read the changelog and
the code of the pull request, and neither built or ran it.

- **Rarog accepted 0.7.0 as it is.** Its match host has one core type, its
  wrapper reads no field that changed and parses no refusal, and its `nps` reads
  do not pin. It adopts the release with its short list: digests, wrapper tests
  and dry runs.
- **Basilisk accepted 0.7.0 as it is**, and adopts it after the games of an
  experiment it registered on 0.6.0, because an experiment never changes its
  runner. It asked for three confirmations, all given from the code: the move
  comment of `games.pgn` is as in 0.6.0, the ponder counts are a key of their
  own and never a fault, and `thread_warnings` is written only when there is a
  warning. Its reader of speed and depth by side became step 39.

Owed at adoption, not before the release: Basilisk's own null of a loaded read,
and its reader of speed and depth by side against `stats` on one run.

## Steps

The steps left are the ones a project will use. On 2026-12-21 the maintainer
put every open step to Rarog's and Basilisk's sessions: the aim is that both
can take their speed reads from `nps`, and a step neither needs is closed.
For ordinary reads nothing is missing in the CLI: fixed-node reads of a
positions file can replace each project's own `bench` read, which each
qualifies and decides for itself. Step 25 is what Basilisk still lacks.

- **23 How many cores an engine kept busy — `R2`, REJECTED 2026-12-21.**
  Basilisk's request C2, withdrawn by Basilisk. The research found that the
  figure counts busy logical CPUs, so it cannot show threads that share a
  core, the case it was asked for. Four threads' speed over one thread's
  shows that case and too few CPUs as well. The measurements are kept in
  [`cpus-kept-busy.md`](cpus-kept-busy.md).
- **24 NPS reads with more than two arms — `I2`, REJECTED 2026-12-21.**
  Basilisk's request C3a. Two reads, A against B and A against C, give both
  contrasts at the same precision, and one read would save host time only.
  Neither project needs it; Basilisk's last 21 reads had two arms each.
- **25 A loaded NPS read — `R2`, then `I2`, DONE 2026-12-21.** Basilisk's request C3b, as it
  narrowed it on 2026-12-21: many one-thread engines search at once, so both
  arms meet the memory traffic and shared cache of a full gate. It decides
  Basilisk's memory items, and `nps` cannot do it today. Rarog has no use
  for it.
  - *The read:* two arms in `--state session`; N engines, each pinned to a
    physical core of its own; each arm's cores run its builds in rotation,
    and the arms swap cores every cycle. All engines start their first
    counted search together. A limit says how many positions of the file
    count; an engine that finishes them searches later ones, uncounted,
    until every engine of the cycle has finished. The CLI keeps off the
    measured cores where it can.
  - *The clock:* each engine process's CPU time, read once before its first
    counted `go` and once after its last `bestmove`. By wall time 13 of
    Basilisk's 15 loaded reads fail its rule that cycles agree within 1%, by
    CPU time none; that wall time includes its Python harness's latency.
  - *Figures:* per engine and cycle the CPU-time rate, the wall-time rate
    and CPU time over wall time; from the CPU-time rates the same build
    medians, arm levels, intervals and cycle deviations as other reads. The
    outside load per cycle is recorded already. The caller sets N, the CPU
    list, nodes, options and cycles; a warm-up of 0 stays allowed.
  - *Platform:* Windows x64, from process cycles, because the tick-based
    `GetProcessTimes` is wrong on short searches
    ([`cpus-kept-busy.md`](cpus-kept-busy.md)). Elsewhere
    a loaded read is refused with the reason until a project needs it.
  - *Not in it:* CPU time in the ordinary one-engine read, more than one
    thread per engine, child processes, more than two arms.
  - *Open (`R2`):* the assignment of builds and arms to cores, with unequal
    pools; what an interrupted cycle replays; the error of the cycle
    counter's calibration, taken once over 20 ms, which must be small
    against a 0.1% difference.

  **Exit:** on fixture engines, the schedule, the common start, the counted
  limit and every figure equal their hand-computed values, and a stopped
  read resumes; a loaded null read of one real engine holds zero in its
  interval by CPU time; ordinary reads are unchanged. Basilisk then
  compares it with its own reader on the same pools.

  **Settled (`R2`), with Basilisk's session, 2026-12-21.** The cores in the
  order given form neighbouring pairs, one core per arm. In cycle `c` from 0
  the arms exchange the pair's cores with `c`'s parity, and pair `k` holds
  build `(k + c/2) mod n` of an arm of `n` builds, so two cycles are an exact
  exchange and `2n` put every build on every pair, on both sides. Pools may
  differ in size; an arm has at most N/2 builds, so each runs in every cycle.
  An interrupted cycle runs again whole, as in other reads. The wall time
  covers the CPU time's span. The calibration takes each end of its 20 ms as
  the tightest of 50 readings: over 100 calibrations on an idle and on a fully
  busy host its error stayed below 5e-6, against up to 2e-5 before.

  **Done.** `nps --loaded N --cores <list> --count-positions K`, with the
  schedule `nps-loaded-v1`; an ordinary read's configuration and hash are as
  before. Every engine is ready before the first `go`; the engines are polled
  together, and one that has counted its positions searches on until the last
  has. The cycle's checkpoint keeps each engine's CPU and wall time, from which
  `status` computes the same figures. An engine is pinned while its process is
  still suspended, in every `nps` read with `--cores`, and the CLI moves to the
  cores that are not measured. Tests: on scripted engines the layout, the
  common start, the counted limit, the load after it, a stop, a fault and every
  figure against hand arithmetic (`nps/loaded.rs`); on fixture processes a
  stopped read that resumes, its figures recomputed from its checkpoint, the
  refusals and the pin before the start (`tests/cli/nps.rs`). Each of eight
  planted bugs fails one.

  *Null read:* Basilisk 1.12.0 against itself, four copies an arm that differ
  in appended bytes, 14 engines on CPUs 4 to 30, 200 positions at 150,000
  nodes, six cycles in 90 s: −0.13%, Welch −1.14% to +0.88%, no search
  differing. The interval is wide because the desktop was in use: CPUs 4 and
  12, whose siblings carried its work, ran 7.9% and 3.7% slow in every cycle.
  With each core cancelled over its 21 complete exchanges the difference is
  +0.04% ± 0.21%.

  *Against Basilisk's reader, 2026-12-21,* on one pair of pools, large pages
  off against on, four builds an arm, with Welch intervals. The maintainer ran
  both readers twice: +2.77% [+2.47, +3.07] against the CLI's +2.72% [+2.22,
  +3.22], then +2.55% [+2.21, +2.89] against +2.69% [+2.04, +3.35]. A third
  CLI read gave +2.81% [+2.24, +3.38]. No search differed. Both runs were void
  by the rule agreed before them, which allowed no cycle of the CLI's more than
  1% off its median: Windows started its idle maintenance during the CLI's
  half, just under four minutes after the start. Basilisk's own rule absorbs
  two such cycles an arm, and neither run had more. The maintainer accepted
  the check as passed, knowing this.
- **26 Engine processes at a raised priority — `R2`, REJECTED 2026-12-21.**
  Basilisk's request C3c. Neither project has a reading that shows priority
  changes a result. Reads pin their engines and record the outside load.
- **27 A warning when an engine's threads outnumber its CPUs — `I1`, DONE
  2026-12-21.** Found in the 0.6.0 adoption review (2026-12-16): with `Threads=2` and the
  default one core per game, `--placement auto` gives each engine one
  logical CPU and says nothing, so a two-thread engine runs on one CPU
  unless `--cores-per-game` or `--cores-per-engine` gives it more. The dry
  run and the run warn when an engine's recognised thread option is above
  the logical CPUs of its slot, and the run record keeps it as an anomaly;
  nothing is refused, because more threads than CPUs can be the user's
  choice. **Exit:** the warning in the dry run, on the run's standard error
  and in its record, with a test each; none at or below the slot's CPUs,
  with `--placement off`, or with an explicit CPU list.

  **Done.** The five commands that place games (`match`, `sprt`,
  `calibrate`, `spsa`, `tournament run`) warn on standard error in the dry
  run and at the start of the run; the dry run's JSON lists the engines as
  `thread_warnings`, absent when there is none, and the run record keeps
  each once, over resumes too, as a `threads-over-cpus` anomaly. The
  warnings stay out of the resolved configuration, so no configuration hash
  changes. A tournament checks every participant; a tuned thread count is
  taken at its largest value, as its slots are planned. Tests: the dry run
  of all five commands, and a run's standard error and record, silent at one
  thread and with `off` (`tests/cli/cpu_allocation.rs`, on Windows and
  Linux, since macOS cannot resolve `auto`); on a synthetic SMT host, every
  platform, the shared and disjoint slots, a third participant, and silence
  at and below the slot's CPUs, with the option unset, with `off` and with
  an explicit list (`match_runner`).
- **28 A bestmove sent while pondering — `I1`, DONE 2026-12-21.** Basilisk's
  request P1 in the 0.6.0 adoption (2026-12-17): an engine that sends
  `bestmove` before `ponderhit` or `stop` breaks the UCI protocol, and 0.6.0
  hides it. The
  runner keeps the early move silently, plays it on a hit with no time
  charged, and drops it on a miss, so a broken ponder looks like a fast
  one. By default each early bestmove is counted per engine in the game's
  `games.jsonl` record, in `results.txt`, `result.json` and `stats`, and
  logged in `run.log`, and the game's play is unchanged; old engines that
  do this keep scoring as they do in 0.6.0. A flag makes it an engine
  fault of kind `protocol` instead, with a forensic in `failed-games/`.
  **Exit:** a fixture engine that answers early while pondering is counted
  on a hit and on a miss, and with the flag loses the game with a
  `protocol` fault and a forensic; an engine that waits for `ponderhit`
  or `stop` counts none, and games without `--ponder` are unchanged.

  **Done.** The count is `clock.white_ponder` and `clock.black_ponder` in the
  journal, `pondering` per engine in the results of all five commands and in
  `stats`, a `pondering:` block in `results.txt` (a tune writes no such file)
  and an `early-bestmove` event per game in `run.log`. Early is decided by the
  reader thread's stamp of the line against the moment before the command is
  sent, whether or not the harness had read the line; play, charge and score
  stay as they were. An early `bestmove` of an engine still pondering when the
  game ends counts too. The journal also has `early_bestmove_plies`, the
  half-move each ponder search was for, which Basilisk's session wished for in
  place of a forensic. Tests: a hit and a miss, each with the line read,
  unread and arriving after the command (`process.rs`); on the fixture engine
  one game with all three cases, with kept and with fresh engines, and one
  that ends on the opponent's illegal move, with the half-moves of each
  (`tests/cli/pondering.rs`). Each fails with its behaviour broken. No golden
  file changed.

  **The flag was withdrawn on 2026-12-21**, before any release, by the
  maintainer's decision after Rarog's and Basilisk's sessions both asked for
  the count alone. Neither would use it: Basilisk ponders only in short
  protocol checks and Rarog not at all, and the count fails such a check. A
  loss would score a protocol error as strength, and a wrapper that voids a run
  on any engine fault would lose a gauntlet to one early `bestmove`. That part
  of the exit criterion no longer applies.
- **29 How soon a ponderhit came after `go ponder` — `I1`, DONE
  2026-12-21.** Basilisk's request P2 in the 0.6.0 adoption (2026-12-17): its
  BAS-C10 time forfeit came when the opponent answered at once, so `ponderhit`
  reached the engine a moment after its own `go ponder`. Each ponderhit search keeps its gap
  from the `go ponder` write to the `ponderhit` write, from the stamps the
  runner already takes: each side's gaps in the game's `games.jsonl` record,
  and per engine the number of ponderhits with the smallest and median gap
  in `results.txt`, `result.json` and `stats`. A figure only: Basilisk also
  asked for a count under a threshold it gives, which is refused (S3,
  *Numbers, not verdicts*), since the stored gaps let a project count its
  own. **Exit:** on a fixture engine whose opponent answers at once, the
  gaps are recorded and the summary equals the one computed by hand from
  `games.jsonl`; games without `--ponder` add no field.

  **Done.** The journal's `clock.white_ponder` and `clock.black_ponder` hold
  `ponderhit_gaps_ns`, and `pondering` per engine holds `ponderhits` with
  `ponderhit_gap_min_ns` and `ponderhit_gap_median_ns`, which the `pondering:`
  block of `results.txt` and `stats` prints in milliseconds. Both ends are the
  writer thread's stamps: each command has its own, so a `ponderhit` queued
  before its `go ponder` was written still gives the true gap. A search that
  lost on time keeps its gap. A ponder that had answered early has none,
  whether or not a `ponderhit` was sent. Tests: the gap against the clock
  around both writes, after an answer, a missed deadline and an early answer
  (`process.rs`); on two fixture engines that answer at once, the summary in
  every output equals the one computed from `games.jsonl`
  (`tests/cli/pondering.rs`); odd and even medians and the official sample
  (`run_analysis.rs`). Each fails with its behaviour broken. No golden file
  changed. On a real match for both steps, Basilisk 1.12.0 against itself at
  1+0.01 for 10 games, there was no fault and no early `bestmove`, and the
  736 gaps gave the summary of `results.txt`. They are as many as the PGN's
  searches without `h=`, which are the `ponderhit`s, and each is the
  opponent's charged time plus under 2 ms, but for one with 16 ms of uncharged
  time.

**Platform gaps (30–37).** On 2026-12-21 the maintainer asked for the
platform gaps to close before 0.7.0. Three rules hold for all of them.
Windows x64, ordinary reads and games stay as they are on every platform.
What a platform cannot do is refused with the reason, in the command and in
`capabilities`. A figure from WSL shows that code works, never how accurate
it is, because Windows decides which real core a WSL process runs on.

- **30 Pin an engine before its first instruction on Linux — `I2`, DONE
  2026-12-21.** `nps`
  pins an engine while it is still suspended on Windows. On Linux the engine
  already runs when its mask is set, so its first instructions run on the
  CLI's CPUs, and an engine that sizes itself by its CPU mask reads the wrong
  one. The mask is set between fork and exec, and the adapter then sets and
  verifies it as before. Games start their engines as they do today.
  **Exit:** in WSL an engine's own first reading of its mask is the requested
  one while the later step has done nothing, and the test fails without the
  early mask.

  **Done.** `EngineProcess::spawn_with` takes the engine's CPUs, and on Linux
  `sched_setaffinity` runs in the child beside the parent-death signal, from a
  mask built before the fork. A mask the kernel refuses is left to the adapter,
  whose own request then fails with the reason. All `nps` reads with `--cores`
  and the scaling sweep use it; a game's engine starts as before. Tests, in
  WSL: a shell that prints its own mask first shows the requested CPU, and a
  refused mask is reported by the later step (`process.rs`). Each fails with
  its behaviour broken.
- **31 CPU time of an engine on Linux — `I2`, DONE 2026-12-21.** `held_ns`, `kernel_ns` and
  `page_faults` of a search, and with them `nps --loaded`, exist on Windows
  x64 only. Linux gives the CPU time by the process's CPU clock, which
  [`cpus-kept-busy.md`](cpus-kept-busy.md) found right for
  short searches, and the other two in `/proc/<pid>/stat`. **Exit:** the
  loaded read's tests and the counters' tests pass in WSL as on Windows, and
  the documents name each platform's source and resolution.

  **Done.** `cpu_time.rs` names the platform's source and each platform has a
  file of its own under `cpu_time/`; a platform adds one and nothing else
  changes. The Windows x64 code moved there unchanged. The refusal and
  `capabilities` (`engine_cpu_time`) give the same reason. Tests, on Windows
  and in WSL: the counters move with work and with touched pages; a game's
  journal holds the three figures exactly where the clock exists, and an engine
  that sleeps is held; the loaded read stops, resumes and recomputes, and its
  refusals. The kernel fields are read past a process name with brackets. A
  loaded read's CPU time may exceed its wall time by half in the test on
  Linux, because WSL slows its wall clock to correct it. What a real Linux
  host reads is not measured yet.
- **32 Which cores are fast — `R2`, then `I2`, DONE 2026-12-21.** `capabilities` reports the
  core classes with the cores of each: on Linux also from the kernel's lists
  of an Intel hybrid's core types, since `cpu_capacity` is missing on older
  x86 kernels, and on macOS as counts from `hw.perflevel*`. *Open (`R2`):*
  what a host without either source may claim, and whether `--placement auto`
  should use the new source. **Exit:** on recorded host layouts each source
  gives the right classes, a virtual machine and an unclear host say why they
  have none, and no placement changes.

  **Settled (`R2`).** A type is claimed on evidence only. One type for all
  cores needs a sign of it: on Intel the single `cpu` counter unit, since the
  kernel names the units of a hybrid processor `cpu_core`, `cpu_atom` and
  `cpu_lowpower`; on AMD bit 30 of leaf 0x80000026, or no such leaf, which
  came with the first mixed parts. A capacity that is the same everywhere is
  no sign on x86: kernel 6.18 gives 1024 to every CPU in WSL. In a virtual
  machine nothing is claimed.
  `--placement auto` does not use the new source. It would move games of a
  hybrid Linux host from both core types to the fast one, and the scaling sweep
  with them, which changes how games are played. That is the maintainer's
  decision (step 38).

  **Done.** `core_types.rs`, and `core_types` in `capabilities`. Tests on
  recorded layouts, on every platform: a hybrid processor with equal
  capacities, lists that miss a core, differing capacities, one type with and
  without evidence, a mixed processor the kernel does not split, a virtual
  machine; on the host itself every core is counted once. The macOS counts
  were read on a Mac in step 35. No Linux host outside WSL has been read.
- **33 Loaded and scaling reads without pinning — `R2`, then `I2`, DONE
  2026-12-21.** Apple
  offers no hard pinning, so both reads are refused on macOS. They can run
  unpinned, with at most as many engines or threads as the host has
  performance cores, when the output, the JSON and the documents say that
  nothing was pinned, and how much of the CPU time ran on efficiency cores
  where that can be read. Everything a platform must supply sits behind one
  description of the host, so a platform adds its readings and nothing else
  changes. `--cores` and hard placement stay refused. **Exit:** with a
  synthetic host both reads run unpinned on every platform with the right
  limits, labels and figures, `--cores` is refused where pinning is missing,
  and pinned reads and their hashes are unchanged.

  **Settled (`R2`).** The limit is the number of fast cores, a hard one: the
  system moves what exceeds it to slow cores, and the figure would be of
  another processor. The schedule stays the same, so builds still rotate, but
  the exchange of cores means nothing without pinning. Where the system can
  pin, an unpinned read stays refused: it would be a worse read of the same
  thing. No threshold judges the efficiency cores' share (S3).

  **Done.** `composition/read_host.rs` describes the host by four readings:
  pinning, the CPU clock, the topology and the core types. `NpsLoad` and a
  scaling point carry `pinned`, written only when false, and
  `efficiency_core_share`, which a session's CPU time gives where the platform
  has it. Tests, on Windows and in WSL: the figures and shares on scripted
  engines; both reads end to end on a host with pinning turned off by a hidden
  flag, with the labels in text and JSON, too many engines or threads and
  `--cores` refused. The dry runs of `nps` (single, pinned, session, loaded,
  scaling), `match` and `sprt` are byte for byte those of `master` on both
  systems, but for the loaded read that Linux used to refuse.
- **34 End the engines when the CLI is killed on macOS — `I2`, DONE
  2026-12-21.** Windows ends
  them with a job object and Linux with a parent-death signal. macOS has
  neither, so an engine lives on until it notices that its input closed.
  **Exit:** on a Mac, a killed CLI leaves no engine behind, even one that
  ignores the end of its input, and an ordinary stop still works.

  **Done.** `engine_guard.rs` forks a small process before the first engine. It
  holds the read end of a pipe and a list of the engines' process groups; the
  system closes the CLI's end when the CLI dies, and the guard kills the groups
  still listed. It is out of the terminal's reach, holds none of the CLI's files
  and ends with it. An engine started in the instant before the CLI is killed can
  miss the list, and then ends with its input as before. The test that kills the
  CLI uses engines that ignore a closed input
  (`engines_are_reaped_when_the_harness_is_killed` in `engine_processes.rs`).

  *On a Mac, 2026-12-21* (Apple M4, macOS 27.3): both tests pass, and each fails
  with its bug planted, engines never registered and a guard that kills nothing.
  By hand, Basilisk 1.11.0 against Rarog 2.7.0, two games at once: after the
  ordinary end, Ctrl-C from a terminal, `kill -9` of the CLI and the terminal's
  closing, no engine and no guard was left, and a pipe reading the CLI's output
  closed, within 1 ms of the kill. While the match ran, the guard held its own
  pipe open and nothing else, and had used 0.01 s of CPU time.
- **35 The readings of macOS — `V`, then `I2`, DONE 2026-12-21.** The CPU
  time, page faults and efficiency-core time of a process, and the counts of
  performance and efficiency cores, written from Apple's published headers.
  **Exit:** on an Apple Silicon Mac the CPU time of a spinning process agrees
  with wall time at 5 ms and 50 ms, the efficiency-core time is right for a
  process kept there, the suite passes, and a loaded null read is recorded
  with its spread.

  **Done.** `cpu_time/macos.rs` reads `proc_pid_rusage`, version 6 with the
  time on performance cores and version 4 before macOS 13, and the page faults of
  `proc_pidinfo`; `core_types.rs` reads `hw.perflevel*`. Measured on an Apple M4
  with four performance and six efficiency cores, macOS 27.3:

  - *Core types:* `capabilities` gives 4 performance, then 6 efficiency, as
    `sysctl` does.
  - *The clock:* the times are in Mach units, as assumed. CPU over wall time of a
    spinning fixture is 0.997 to 0.999 at 50 ms and 0.989 to 0.995 at 5 ms, with
    no steps, so one search is resolved.
  - *Efficiency cores:* a fixture under `taskpolicy -b` has a share of 1.0 in
    all 16 engine cycles, and without it of 0.0023 at most.
  - *Rosetta:* the whole suite runs as an Intel build. The new tests failed there:
    a translated process is told that a Mach unit is 1 ns while the kernel still
    counts 24 MHz units, so every CPU time was 41.7 times too small, in the host
    load as well, which has been so since it was added. Such a process now takes
    the rate from `hw.tbfrequency`, and Intel and Arm builds of the CLI read
    Intel and Arm engines alike. Native processes convert as before. This says
    nothing of a real Intel Mac, which was not read.

  Tests: the CPU time against `getrusage`, which counts in microseconds, in both
  places that convert it, and a background process whose time is on efficiency
  cores (`cpu_time/macos.rs`, `host_load/os.rs`). Each fails with its bug planted:
  no conversion, and the performance-core time taken as the share.

  *Loaded null reads:* Basilisk 1.11.0, copies that differ in appended bytes, 120
  positions at 150,000 nodes, 64 MB, six cycles in 26 to 31 s. The reads ran in
  the order of the columns 1, 3, 2, 4, with only the desktop running beside them.
  A cycle's rate here is the mean over all its engines.

  | | 2 engines | 2 again | 4 engines | 4 again |
  |---|---|---|---|---|
  | B against A | −0.049% | −0.025% | +0.005% | −0.037% |
  | Welch 95% | one build an arm | one build an arm | −0.14% to +0.15% | −0.17% to +0.10% |
  | median cycle rate, MNPS | 4.14 | 4.13 | 3.55 | 3.43 |
  | cycles from their median | −0.45% to +0.35% | −0.05% to +0.03% | −2.0% to +6.3% | −2.1% to +4.8% |
  | CPU over wall, median | 0.9988 | 0.9987 | 0.9972 | 0.9970 |
  | CPU over wall, lowest | 0.9973 | 0.9986 | 0.9970 | 0.9930 |
  | efficiency share, mean | 0.14% | 0.03% | 0.85% | 1.45% |
  | efficiency share, highest | 0.75% | 0.06% | 1.78% | 3.50% |

  No search differed. With all four fast cores the engines stayed on them, but
  each was 14 to 17% slower and its rate fell in every cycle of both reads. Shared
  cache and a falling processor clock are both possible causes; neither was
  measured. Both arms slowed alike, so the difference held. `docs/cli/nps.md`
  advises to leave two fast cores free; the limit stays at their number.
- **36 The readings of Windows Arm64 — `V`, then `I2`, DONE 2026-12-21.** `held_ns` and
  `nps --loaded` need a CPU clock that resolves a search. Windows x64 counts
  a process's cycles against the time-stamp counter; whether the same call
  has a usable, constant rate on Arm64 is not known, and it is not guessed.
  **Exit:** the rate is measured on such a PC, on each of its core types; if
  it is constant the reads are enabled there with that evidence, and if not
  the refusal and the documents say what was found.

  **Done.** Windows counts a thread's cycles at one constant rate there,
  whatever the core type and the clock speed, so its cycles are CPU time as on
  x64. `cpu_time/windows_arm64.rs` measures the rate at the start and
  `cpu_time/windows.rs` does the rest for both; its x64 code is unchanged.
  Measured on a Snapdragon X X1P64100, Windows 11 build 26300, balanced power
  plan, on mains unless said: CPUs 0 to 3 are efficiency class 0, CPUs 4 to 9 class 1.

  - *By CPU*, `tools/cycle_rate.py`, the highest round of each CPU in MHz:

    | | CPU 0 | CPUs 1 to 3 | CPUs 4 to 9 |
    |---|---|---|---|
    | 100 ms, three runs | 2,912 to 2,936 | 2,958 to 2,973 | 2,949 to 2,970 |
    | 100 ms on battery, two runs | 2,895 to 2,932 | 2,943 to 2,965 | 2,929 to 2,972 |
    | 5 ms, two runs | 2,968 to 2,971 | 2,969 to 2,974 | 2,969 to 2,974 |
    | 5 ms on battery, two runs | 2,953 to 2,974 | 2,973 to 2,975 | 2,971 to 2,992 |
    | 100 ms, CPUs 1, 5 and 9 busy | 2,921 | 2,973 to 2,979 | 2,968 to 2,973 |

    The last row is without the three busy CPUs, which read half, as they should.
    The first battery row is without one round on CPU 2, where the process read
    3,070 MHz. Its measuring thread read at most 2,957 there, and at most 2,978 in
    any round on battery, so another thread of the tool ran too.
    Long rounds read low because each contains interruptions, CPU 0 the most.
  - *Against the clock speed.* That tool cannot tell a constant rate from a clock
    that stays the same, so a probe compared it with the processor's own cycle
    counter, in slices of about 250 µs in which a chain of multiplies shows that
    the thread was not interrupted. The processor ran between 700 and 3,400 MHz,
    the slow slices after a sleep, on both core types. The median rate stayed
    between 2,960 and 2,975 MHz at every speed, and was 2,974.9 MHz on every CPU
    at full speed. On battery every CPU ran at five or more speeds from 700 MHz up,
    and the median rate stayed between 2,968 and 2,976 MHz at each.
  - *The measured rate:* the mean of the windows that lost nothing gave 2,975.3
    to 2,976.0 MHz in 40 measurements on a quiet host and 2,975.5 to 2,976.0 with
    three busy processes on the same CPU, an error below 0.03%. A resumed read
    measures it again; within one process it is the same for both arms.
  - *A waiting process* collected 79,162 cycles in a second, 27 µs.
  - *Loaded reads* of the fixture, six cycles on each of three pairs of cores:
    searches that spin for 50 ms read 49.7 to 50.1 ms of CPU time, and those of
    5 ms 4.93 to 5.10 ms.
  - *CPU over wall time* is 0.99 at 50 ms and 0.96 at 5 ms with the engines in
    different clusters of cores, and 0.96 and 0.71 in one. In one cluster each
    search waits about 2 ms more, because the others fall asleep and must
    wake up: with one CPU of each kept busy the wait is 0.2 ms again. It is wall
    time outside the engine's CPU time, so the rate does not contain it.
  - *Loaded reads on battery* gave 47.2 to 50.1 ms and 4.8 to 5.6 ms of CPU time,
    and a median CPU over wall time of 0.91 to 0.93 and 0.56 to 0.70. After a wait
    the processor starts at 700 MHz there, so waking and everything beside the
    spinning take longer.

  Not measured: another Arm64 processor, and an x64 build of the CLI under
  emulation. The x64 build was not compiled on this PC.

  Tests: a process that spins uses as much CPU time as wall time, and interrupted
  windows do not lower the rate (`windows_arm64.rs`); the counters' and the loaded
  read's tests now run there too; a loaded read without a CPU clock is refused, on
  every platform (`composition/nps.rs`). Each new test fails with its bug planted.

  The host load stays on its 15.6 ms ticks there. With a constant rate it could
  become exact, as on x64, if the idle cycles of a CPU count at the same rate,
  which was not measured.
- **37 Tests on the three platforms that have none — `I1`, DONE 2026-12-21.**
  Linux Arm64,
  Windows Arm64 and macOS Intel get an archive and a smoke test but no test
  run. **Exit:** the suite runs on all three in every pull request within the
  8 minutes of S6, or the cheapest useful form does, with its cost recorded.

  **Done.** `ci.yml` runs the debug suite on `ubuntu-24.04-arm`,
  `windows-11-arm` and `macos-15-intel` too, beside the other jobs. The
  repository is public, so its runners cost nothing, and the macOS Intel job is
  the only test on real Intel Mac hardware. In the two runs of pull request #25
  the new jobs took 43 s to 1 min 11 s (Linux Arm64), 2 min 5 s to 2 min 53 s
  (Windows Arm64) and 2 min 25 s to 3 min 35 s (macOS Intel), against 52 s to
  1 min 46 s for the old test jobs; the whole CI workflow of the green run,
  `ece7087`, took 4 min 14 s, and its slowest jobs remain the archives, up to
  3 min 59 s. The first run's macOS Intel job failed on a test of step 38's that
  planned CPUs given by hand on the real host, which macOS now refuses; the test
  was fixed on a Mac (`c97099f`). A pondering test that failed in 2 of 60 runs
  on a crowded host, on `master` too, gives the harness 50 ms to read the early
  answer.

- **38 `--placement auto` without a choice between core types — `R2`, then
  `I2`, DONE 2026-12-21.** The maintainer's decision of 2026-12-21, after the
  review of step 32: `auto` takes the highest class where classes differ, so
  Windows and Linux behave differently on a hybrid processor, and on Linux only
  some kernels tell the classes. Which cores a run should use depends on what
  it measures, and only the user knows that. **Exit:** `auto` counts cores
  alike everywhere; where the cores it may use are of more than one known type
  it refuses with each type's CPUs and all of them; a host known to mix types
  without saying which is refused too; one that tells nothing is taken as it is;
  a system that cannot pin says so; `nps --scale-threads` follows and takes
  `--cores`.

  **Settled (`R2`).** A refusal and not a warning: a user who types `auto`
  asks the CLI to choose, and a warning would let a resumed run move to other
  cores unnoticed. The user's own list is always accepted, mixed or not, which
  is how a long tournament uses every core on purpose. Other runners do not
  tell core types apart at all; fishtest has an open request to warn of them.
  The default stays `--placement off`. Core types are recognised without a
  list of processors: Windows' efficiency classes, every counter unit of the
  Linux kernel that lists its CPUs, differing capacities, and the processor's
  own mixed-types flag on AMD.

  **Done.** `placement.rs` (`one_core_type`) checks the cores `auto` may use,
  after the allowed set and before the headroom, against `core_types`; the rule
  that kept the highest class is gone. `HostCpus` and the scaling sweep pass
  the core types, `pinning_available` gives the reason where nothing can be
  pinned, and a sweep with `--cores` takes one CPU of each listed core. The
  recorded hybrid layout in `docs/fixtures/phase3/topologies.json` now expects
  the refusal. Tests: the refusal with its lists, a one-type allowed set and a
  mixed list of the user's own (`placement.rs`); a host known to mix types, a
  class known for some cores only, counter units of any name (`core_types.rs`);
  `match` planning on a hybrid host and without pinning (`match_runner.rs`);
  the sweep on listed cores and the refusal of two CPUs of one core
  (`tests/cli/nps.rs`); the macOS refusal, which runs only there
  (`tests/cli/cpu_allocation.rs`). Each fails with its bug planted. Games with
  `off`, a list or `auto` on a host of one type are planned as before; only
  `auto` on a hybrid host changes. The maintainer's Snapdragon X Plus reports
  two efficiency classes (step 36), so `auto` is refused there, the one real
  hybrid at hand.

  *On both machines, 2026-12-21.* Snapdragon X Plus, at c97099f: `capabilities`
  gives 6 cores of efficiency class 1 and 4 of class 0; `match --placement
  auto` exits 2 with "efficiency class 1 4-9; efficiency class 0 0-3" and
  "(0-9)", and each of the three lists is accepted; `nps --scale-threads` is
  refused the same way and runs with `--cores 4,5`. Two tests of
  `tests/cli/cpu_allocation.rs` expected `auto` to succeed and failed there.
  They now expect the refusal where the allowed CPUs are of several types, and
  fail with that branch taken out; restricted to the CPUs of either type alone,
  `auto` is accepted and they check the thread warning. Apple M4, macOS 27.3,
  at e6d98b6: `--placement auto`, `--placement 0-3` and `--a-cores 0
  --b-cores 1` each exit 2 with "this system cannot pin a process to a CPU" and
  the reason, and `--placement off` exits 0; the dry run of an unpinned sweep
  has `"pinned": false`, and `--cores 0` is refused.

- **39 Speed and depth by side — `I1`, DONE 2026-12-21.** Basilisk's answer
  to the 0.7.0 adoption question (2026-12-21): its `smp_read.py sides` reads,
  for every multi-thread comparison, each side's rate over its own time, its
  depth and the ratio of the sides, over the run and over each fifth of the
  games, from the CLI's own move comments. Nothing in it is Basilisk's, and
  which ratio counts stays with the project. **Exit:** `stats`, `result.json`
  and `results.txt` give those figures, equal to hand arithmetic on a recorded
  run, and nothing else changes.

  **Done.** `pgn_telemetry.rs`: each engine's `engine_time_nps`, total nodes
  over the summed `t - h` of the moves where it is positive, and `sides` for a
  run of two engines with the ratio B over A and the fifths, ordered by the
  journal and with its start and end stamps. `nodes_per_second` keeps its
  meaning. Tests: six games written in another order than they ended, with an
  answer whose overhead exceeded its time, give the speeds, the ratio, every
  fifth's games, window and depths by hand (`pgn_telemetry.rs`); the date of a
  stamp, a leap day included (`composition/stats.rs`). Each fails with its bug
  planted: the non-positive time kept, the PGN's order, the ratio inverted, the
  charged time. The golden run files gain only `sides` and the new lines of
  `results.txt`, whose times the comparison masks. In WSL, Rarog against itself
  for 10 games at 40 ms: 1.81M and 1.78M NPS over their own time against 1.53M
  and 1.49M over the charged time, ratio 0.986, five fifths of two games.
