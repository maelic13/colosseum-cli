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
the pool has cores is refused. A sweep refuses to run when exact SMT sibling identity,
the allowed CPU set, hard affinity, or CPU-class/NUMA evidence is unavailable.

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
