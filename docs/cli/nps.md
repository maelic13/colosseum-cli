# Fixed-node NPS measurement

`colosseum-cli nps` measures one bounded UCI search without trusting the
engine's own clock or NPS calculation:

```powershell
colosseum-cli nps D:\chess\engines\engine.exe --nodes 10000000
```

The charged interval starts after the complete `go nodes` command has been
written and ends when the complete `bestmove` line has been read. Colosseum
uses a monotonic clock and computes authoritative NPS as requested nodes divided
by that wall time.

The engine's last `info nodes` is recorded, not trusted and not required.
Many engines print `info` only for a completed iteration, so their last
count is short of the budget even though they searched it. The output says
so when the count is short or missing. The engine's `info time` and `info nps`
values are diagnostics only; none of these changes `authoritative_nps`. An
engine that ignored `go nodes` and stopped early would show a faster rate,
with only its short count to tell.

Use `--positions "<FEN>"` and repeat `--move <uci-move>` when appropriate. An
omitted position searches `startpos`; the command warns because one initial
position is a weak basis for performance decisions.

## Comparing builds

Add `--against <EXE>` for a comparison of arm A (the first executable) with
arm B. Use `--a-build` / `--b-build` for more executables in either arm,
for example several PGO builds of one source, and `--self-pair` to compare
the first executable with itself.

Every executable is hashed. Two builds of one arm with the same bytes are
refused, because they would fake the spread between builds. The same bytes
may stand in both arms: as a self pair, or with different options per arm
(`--a-option NAME=VALUE`, `--b-option NAME=VALUE`, repeatable), for example
one tune build read at two settings.

Positions come from repeated `--positions "<FEN>"`, or from
`--positions-file` with a `.epd`, `.fen` or `.jsonl` file (one object a
line with a `fen` field; other fields are ignored). `--nodes` is the budget
of every position. The file's SHA-256 and position count are part of the
read's configuration; its path is not.

A read runs `--cycles` cycles (default 5). In a cycle each build searches
each position once. At each position one build of each arm searches in turn,
in strict A/B or B/A alternation. The pairing rotates with the cycle and the
position, so every A build meets every B build over the read. With unequal
pools, the larger arm's surplus builds search unpaired, and which build is
unpaired rotates. Each cycle's order is drawn from `--seed` and the cycle's
number alone, so a cycle is the same in every run of the same read.
`--warmup` passes (default 1, 0 allowed) run before the first cycle and are
not counted.

The engine state between searches is one of three:

- `--state warm` (the default) keeps one process per build for the whole
  read, sending `ucinewgame` and `isready` before each search.
- `--state cold` starts a fresh process for every search; handshake and
  startup happen before the charged interval. `--cold-init-depth D` adds a
  `go depth D` between two `ucinewgame`s before the charged search, so
  tables an engine builds lazily are built outside the timed interval.
- `--state session` starts a fresh process per build each cycle, sends
  `ucinewgame` once, and then searches every position in the file's order
  with nothing cleared between them, so the hash table is priced as a game
  prices it.

Hash is not assumed to be clear in any mode; an explicitly configured button
is sent only when a process is prepared.

### What a read reports

- **Each build's rate in each cycle:** the requested nodes of its searches
  over their summed harness time, with its searches, nodes and time. JSON:
  `cycle_table`.
- **Each arm's rate in each cycle:** the mean of its builds' rates, and the
  rate's deviation from the median of the arm's cycle rates. A project drops
  a disturbed cycle by its own rule.
- **Each build's cycle median and each arm's level:** a build's cycle median
  is the median of its cycle rates; an arm's level is the mean of its
  builds' cycle medians.
- **The estimate:** arm B's level less arm A's, in NPS and as a percentage of
  A's. It comes with two 95% Student-t intervals on the per-build medians:
  pooled variance with `nA + nB − 2` degrees of freedom, and Welch's with its
  Welch–Satterthwaite degrees of freedom. These need at least two builds in
  each arm; with fewer, the output says why there is none. When the arms hold
  the same bytes in the same order, a paired interval (build `i` against
  build `i`, `n − 1` degrees of freedom) is given as well.
- **Each arm's pooled median:** the median of its searches' rates, with a
  seeded bootstrap 95% interval and the best build's median.
- **The per-round B/A ratio SD:** a machine-noise diagnostic over the paired
  searches, with the number of pairs it uses.
- **Node reports:** per build, arm and cycle, how many searches' last
  reported count reached the budget, fell short of it, or was missing, and
  the sum of the reported counts over the sum of the budgets.
- **Divergence:** each search records `bestmove`, the last reported node
  count and the depth. For each arm, the searches whose move or count differ
  from the arm's first search of that position (any build), and the
  positions with such a search; and the positions where the arms' first
  searches differ. With a recognised thread option above one, these counts
  are marked "not a tree check", since such searches vary by design.
- **The self pair:** when the arms run the same bytes with the same
  settings, the difference of their pooled medians. `--self-tolerance-percent`
  warns when it exceeds a tolerance you give; there is no default threshold.

Thresholds and verdicts (whether a difference is a gain, whether a cycle is
disturbed, whether a mismatch stops a read) are yours to apply to these
figures.

## A durable read

`--dir <DIR>` keeps the read in a run directory: the resolved configuration
and its hash, `searches.jsonl` with every search as it completed,
`checkpoint.json`, `result.json` with the figures, and the run record.
Every completed cycle prints a line with its arms' rates and deviations,
the host's load, the searches whose node count was short or missing, and
the divergence counts so far.

- **Resuming.** An interrupted read resumes when given the same command. A
  cycle counts only once all its searches are in. A cycle that a stop or a
  fault interrupted is run again whole; its earlier searches stay in the
  journal and count nowhere.
- **Extending.** A completed read is extended by giving it more cycles:
  `--dir D --cycles 6` after 2 runs cycles 3 to 6. The same count runs
  nothing and reports again; fewer are refused. The cycle count and the
  bootstrap count are not part of the read's identity. Everything that
  changes a search is: each build's path and bytes, options, positions,
  nodes, state, warm-up, seed, deadline and the schedule's version. A change
  to any of them is refused. `--restart` archives the directory and starts
  afresh.
- **Bytes and sessions.** Each build's bytes are checked when a session
  starts and again when it ends. A build rebuilt during a read makes the
  read invalid. Each cycle records the session that ran it and its start and
  end time.
- **Host load.** Before its first cycle each session reads the host for
  `--idle-window` seconds, as other runs do. During each cycle it records the
  highest and the mean 500 ms busy share outside the run. The share is taken
  over the whole host even when the engines are pinned, with the pinned
  CPUs' own figure beside it. The read's engine processes and the CLI itself
  count as the run.
- **Status.** `colosseum-cli status <DIR>` and `--json` compute the same
  figures from the journal, without changing anything.

## A loaded read

In an ordinary read one engine searches at a time and has the shared cache and
the memory to itself. In a real test many games run at once. A change that
saves memory traffic, such as a prefetch or a smaller table entry, can be worth
more there, or less. `--loaded N` runs N one-thread engines at the same time,
half of them for each arm:

```powershell
colosseum-cli nps D:\pool\a1.exe --a-build D:\pool\a2.exe `
  --against D:\pool\b1.exe --b-build D:\pool\b2.exe `
  --state session --loaded 14 --cores 4,6,8,10,12,14,16,18,20,22,24,26,28,30 `
  --positions-file cohort.epd --count-positions 200 --nodes 150000 `
  --option Hash=64 --warmup 0 --cycles 6 --dir reads\prefetch
```

It needs Windows, Linux or macOS, `--state session` and one thread per engine,
and refuses anything else before an engine starts; `capabilities` names the
CPU clock of the host, or why there is none. `--dir`, resuming, extending,
`status`, host load and per-arm options work as in any other read.

- **Cores.** `--cores` must cover exactly N physical cores, and each engine is
  pinned to the CPUs you list of its own core before it runs its first
  instruction. List one logical CPU of each core to leave the siblings idle.
  The CLI itself moves to the cores you did not list, so leave it one or two.
- **Who runs where.** The cores, in the order you list them, form neighbouring
  pairs with one core for each arm. The arms exchange the two cores of a pair
  every cycle, and each pair moves on to the arms' next builds every second
  cycle. **Use an even number of cycles**, so that every exchange is complete.
  An arm can have at most N/2 builds, so every build runs in every cycle.
- **What counts.** All engines are ready before the first `go`, and then all
  are started together. Each searches the first `--count-positions` positions
  of the file, in order. An engine that has finished them goes on with the next
  ones, and with the file's start after its end, so that the load stays until
  the last engine is done. Those searches count nowhere, and the last is
  stopped. A cycle that is interrupted runs again whole.
- **The clock** is the CPU time of each engine's process, read just before its
  first counted `go` and just after its last counted `bestmove`. Waiting for
  memory counts as CPU time, but time off the processor does not, so being
  interrupted does not lower an engine's rate. Windows counts the process's
  cycles, Linux and macOS keep a CPU clock for each process, and all resolve a
  single search. In a virtual machine, WSL included, the outer system decides which
  real core an engine runs on and may correct the clocks as it goes, so CPU
  time can exceed wall time there. Such a read shows that the setup works, and
  is no measurement of speed.
- **A quiet host still matters.** Work on the idle sibling of an engine's CPU
  slows that engine without taking CPU time from it. It shows as one core that
  is slow in every cycle, whichever build it runs, in `engines`. The exchange
  keeps such a core from favouring an arm, but it widens the intervals.
- **Windows starts its own maintenance** when nobody has used the PC for about
  four minutes, a virus scan included. A read that runs longer unattended can
  lose a cycle to it: its deviation and its host load both rise. The medians
  absorb one or two such cycles of six.

Each build's rate in a cycle is the requested nodes of its engines over their
summed CPU time. Build medians, arm levels, the intervals and the cycle
deviations follow from those rates exactly as in an ordinary read. The arms'
pooled medians are over the engines' cycles, not over single searches, and
there is no per-round ratio, since nothing is paired in time.

For every engine in every cycle, `engines` in `result.json` and in `--json`
holds `cpu_ns`, `wall_ns`, `cpu_rate_nps`, `span_wall_rate_nps` and
`cpu_over_wall`. The wall time covers the same span as the CPU time, the gaps
between searches included, so `span_wall_rate_nps` is not the rate an ordinary
read reports; each search's own time is in `searches.jsonl`. The summary prints
each arm's median and lowest CPU time over wall time: an engine well below the
others was kept off its core.

### Without pinning

macOS offers no way to pin a process to a core, so `--cores` is refused there.
Leave it out, and the engines of a loaded read run wherever the system puts
them. At most as many can run as the host has fast cores
(`core_types` in [`capabilities`](cpu-topology.md)); the CLI and the system
need some of those too, so use fewer. The arms then exchange no real cores,
only their places in the schedule.

**Leave two fast cores free where you can.** On an Apple M4, which has four, two
copies of one engine read within 0.05% of each other either way. With two
engines at once every cycle of an arm stayed within 0.7% of its median. With
four, each engine was 14 to 17% slower and slowed further during the read, so
that cycles 25 seconds apart differed by 7 to 9%. Both arms slowed alike, so their
difference held, but a rule that drops cycles by their deviation would drop good
ones, and the rates themselves are not comparable between reads. An arm has at
most N/2 builds, so two engines allow one build in each arm and give no
t-interval: on a Mac with four fast cores, an interval needs all four.

The summary says `not pinned`, `design.loaded.pinned` is `false`, and `cpus` is
empty for every engine. Where the system tells how much CPU time ran on
efficiency cores, as macOS 13 and later do, each engine has it as `efficiency_cpu_ns` and
`efficiency_core_share`, and the summary gives the mean and the highest share.
An engine with a share well above the others was moved to a slower core, and
its rate says nothing about its build. Where the system does not tell, the
summary says so. Windows and Linux can pin, so a loaded read without `--cores`
is refused there.

## Thread scaling

`--scale-threads 1,2,4,8 --threads-option Threads` runs a scaling sweep. The
one-thread point is mandatory and is the speedup baseline. The option name is
explicit: Colosseum does not guess a non-standard engine control. Every point
sets that advertised option to the requested count and pins the process to the
same number of physical cores, one logical CPU of each and no SMT sibling, so
no two of the engine's threads share a core; larger points use a stable prefix
of the same detected core pool. The pool leaves one whole physical core free
for the harness and the operating system, the lowest-numbered, so CPU 0 is
never measured; `--headroom-cores N` changes how many, and
`--headroom-cores 0` measures on every core. A point with more threads than
the pool has cores is refused. A sweep that pins refuses to run when exact SMT
sibling identity, the allowed CPU set or CPU-class/NUMA evidence is unavailable,
and, as `--placement auto` does, on a hybrid processor. `--cores` names the
cores instead, one logical CPU of each: the sweep then uses them in the host's
order of cores, and `--headroom-cores` does not apply.

On macOS nothing can be pinned, and the sweep runs without it: at most as many
threads as the host has fast cores, less `--headroom-cores`. The summary then
says `not pinned`, each point has `"pinned": false` with
`pinned_physical_cores` 0, and `efficiency_core_share` where the system tells
it. A speedup measured this way also holds what the system's scheduler did.

Hash policy must be interpretable across points:

- `--hash-policy fixed-total --hash-mb 256` sets 256 MiB at every point.
- `--hash-policy per-thread --hash-mb 64` sets 64 MiB times the thread count.

`--hash-option` defaults to `Hash`, but the engine must advertise it. Each point
reports median NPS, wall-time speedup relative to one thread, parallel
efficiency (`speedup / threads`), assigned physical-core count, actual Hash,
core classes and NUMA nodes. Positions, fixed-node limits, cycles,
warm-up and seed remain identical across all points.

The normal direct engine controls apply: `--engine-arg`, `--cwd`, `--env`,
`--option`, and `--button`. `--deadline-ms` bounds the search (default 60000).
Use `--json` for one machine-readable document or `--dry-run` to resolve the
workload and invocation without launching the engine.
