# Cohort NPS reads: durable, extendable, checked

Requests step 16, the research part (`R2`), 2026-12-16, before any code. An
engine project (Rarog, request of 2026-12-04) keeps its own NPS harness beside
the CLI, `tools/nps_read.py`, because `nps` cannot run its workflow:
- a frozen cohort of positions;
- a short first read of interleaved cycles, extended in the same read only when
  it is ambiguous;
- each cycle checked for host disturbance;
- proof that every repeat and both arms searched the same trees.

This note compares what that harness computes with what `nps` computes today.
It then sets out the decisions the plan gives the maintainer (PLAN step 16)
and the contract taken from them (*The contract*). The implementation part
(`I2`) follows it; a deviation is a change to this note first.

The maintainer's host was playing a Rarog SPRT, so no read was run for this
note. Findings 1–8 follow from the programs' code and from arithmetic; finding
9 from one small probe (one thread, two searches an engine). The design was
agreed with the two projects that read NPS this way, Rarog and Basilisk,
through their sessions on 2026-12-16.

## Findings

### 1. The project's read is built from pass rates, not single searches

Rarog's harness (`nps_read.py --positions`) defines the following.
- **Reading.** One pass of one build over the whole cohort, each position in
  a fresh process. The engine runs `go depth 1`, then `ucinewgame`, before
  the timed `go nodes`. The reading's rate is the positions' nodes over their
  summed search time.
- **Per-build median.** The median of the build's readings over cycles.
- **Estimate.** The difference of the arms' means of per-build medians,
  relative to the baseline arm.
- **Interval.** Student-t on the per-build medians, with pooled variance and
  `nA + nB − 2` degrees of freedom.
- **Disturbance.** A cycle whose arm mean is more than 1% from that arm's
  median cycle. With two cycles, the second must be within 1% of the first.
- **Tree check.** Every reading's best moves and last node counts must equal
  its arm's first reading, for every build of the arm.

The CLI's `nps` instead takes one sample per search, of one position, and
reports the median over every sample of a build or an arm.

On a cohort that median is the speed of the median position, not the
cohort's rate. Rarog's 200 game positions took 72 to 370 ms in their games
(`nps_positions_v1.jsonl`), so the two figures differ, and neither is wrong.
The figures the step asks for, each cycle's arm rates and per-build medians
over cycles, need one definition of a build's rate in one cycle. The
project's definition is the requested nodes of the build's searches in the
cycle over their summed harness time.

### 2. The schedule's all-pairs design multiplies a cycle's length

For each position, today's schedule runs every pair of an A build with a B
build, in strict alternation: `2 · nA · nB` searches per position per cycle,
where each build once would be `nA + nB`. The project's pools hold four builds
each, because a single PGO build carries a fixed offset of about 0.4% (Rarog's
`nps_build_pool.ps1`, RAR-P17/P18). Its archived reads of 200 positions at
186,000 nodes took 3 min 52 s to 5 min 7 s a cycle with each build once (1,600
searches); all pairs would make that about 16 minutes, and the two-cycle first
step over half an hour.

A rotation keeps the strict alternation and each build once: in cycle `c`, at
position `p`, A's build `i` pairs with B's build `(i + c + p) mod n`.

### 3. The schedule is one stream, so a cycle's order depends on the cycles before it

`build_schedule` draws every repetition's position and pair order from one
sequential stream, warm-up passes first. Extending a run needs cycle `c`'s
order to be a function of the seed and `c` alone. Otherwise a resumed or
extended run would not replay the same cycles 1–2, or its warm-up would shift
them. Each cycle therefore gets its own stream position.

### 4. A cycle is a unit of time, and a resumed one is not the same cycle

The disturbance rule, the per-cycle deviation and the host-load figure all
assume a cycle is one contiguous stretch of time on one host state. A cycle
interrupted at its 100th search and finished two hours later is two host
states. Under `--state warm` it also has two engine-process lifetimes.

The project's harness writes its record once per completed cycle and
discards a partial one.

### 5. One build per arm cannot measure the build offset

The t-interval's variance is between per-build medians. With one build in
an arm there is no such variance. An interval built from that arm's cycles
measures host noise only, so it would be narrower than the 0.4% build offset
it cannot see. The project's harness refuses a pool of fewer than two builds.

Two builds of one arm with the same bytes would put the same build in the
variance twice and fake that spread. The project's pool script refuses them.

### 6. A multi-threaded engine's trees differ by design

With more than one search thread, an engine's node count and often its best
move vary from run to run. The divergence counts are still figures, but they
are not a tree check. The project's harness skips the check for such reads
(`--smp`).

The CLI can tell when a build is set above one thread through the exact
thread-option names it already recognises (`is_thread_option`). Through an
engine's own option name it cannot.

### 7. The self-pair warning applies a threshold

`--self-tolerance-percent` (default ±0.5%) warns when a self pair's medians
differ by more. That is a threshold in the CLI, which PLAN §S3 leaves to the
project. The request names it as the project's.

### 8. Host load, per cycle

Step 6's sampler measures the busy share of the run's CPUs outside the run's
engine processes, every 500 ms. Its group is the engines' CPUs:
- the engines' `--cores` when pinned;
- otherwise every allowed CPU.

A cycle can be treated as one occupancy of that group. Its highest 500 ms
share and its time-weighted mean then come from the same figures a game
gets. The start reading (`--idle-window`) applies unchanged.

### 9. Half of the engines probed never report the budget's nodes

`nps` refuses a search whose last `info nodes` is below the budget, so that
the rate's work is confirmed. A probe of `go nodes 150000`, one thread, two
positions (`r1bq1rk1/pppn1pbp/3p1np1/8/3BP3/2N2N2/PPPQ1PPP/2KR1B1R w - - 1 2`
and `R7/3bkppp/8/p3PP2/8/5B2/3r2PP/6K1 w - - 11 33`):

| Engine | Last reported nodes |
|---|---|
| Stockfish 11, 18, 19 | 150,062 to 150,199 |
| Reckless 0.9.0 | 150,001 |
| Koivisto 4.83 | 150,094 and 150,128 |
| Rarog 2.8.0 | 120,562 and 137,423 |
| Basilisk 1.11.0 and dev | 88,157 to 147,627 |
| Ethereal 14.40 | 67,085 and 124,561 |
| Berserk 4.7.0 | 111,711 and 135,773 |
| Weiss 2.1-dev | 122,829 and 110,990 |

The second group print an `info` line only for a completed iteration (Stockfish
resends its line with the total when it stops mid-iteration, `search.cpp:266`;
Basilisk prints a closing line only after a bound line, past 3 s of search,
`search_worker.cpp:1020`). They search the budget; UCI does not require them
to say so. The refusal refuses every search of both requesting engines.

### 10. What the projects measure that is not a cohort read

Basilisk also reads with more than two pools and several contrasts in one
read, with a 14-engine loaded read, pinned and timed by process CPU time, and
at raised process priority. Its main read and Rarog's bench read are `bench`
commands, which stay in the projects.

## The contract

Accepted by the maintainer on 2026-12-16, with Rarog's and Basilisk's
answers.

**The boundary.** The CLI measures and reports figures with their
definitions. The projects keep every threshold and verdict (step 1's and step
2's rules, disturbance and repeat rules, no-regression mirroring), building
and verifying build pools, bench fingerprints, waiting for an idle host and
warming a fresh executable against an antivirus scan, the refusal of a read on
a tree mismatch inside an arm, the warning that arms on different trees are
not a speed read, freezing and checking a position set, and the multi-thread
policy.

**Positions.** `--positions-file` reads `.epd`, `.fen` or `.jsonl` (a `fen`
field; other fields ignored), as an alternative to repeated `--positions`.
`--nodes` is the budget of every position. The resolved configuration keeps
the file's path, SHA-256 and position count.

**States.** `warm` and `cold` as today; `--cold-init-depth D` (opt-in, cold
only) sends `ucinewgame`, `isready`, `go depth D`, `ucinewgame`, `isready`
before the charged search. A third state, `session`, prices the hash table as
a game does: each build gets a fresh process each cycle, `ucinewgame` once,
then searches every position in the file's order with nothing cleared between
them; arms still alternate position by position.

**The schedule.** Each build searches each position once a cycle. In cycle
`c`, at position `p`, A's build `i` pairs with B's build `(i + c + p) mod n`
and the pair's order alternates; with unequal pools the larger arm's surplus
searches run unpaired, and which build is unpaired, and its place in the
position's sequence, rotates with the cycle and position. Each cycle's order
comes from its own seed stream, so cycle `c` is the same in any run of the same
identity. This changes the order of every `nps` comparison from 0.5.0's.

**A durable run.** Written only with `--dir`. Every search is journaled as it
completes; only complete cycles count. An interrupted cycle is replayed whole
on resume, its earlier searches kept and marked abandoned. `--warmup N`
(0 allowed) passes run, uncounted, at each start, resume or extension. Each
cycle records the session that ran it and its start and end time.

**`--cycles N`** replaces `--repetitions` (kept as a hidden alias for one
release) and names the run's total. `--dir D --cycles 6` after 2 runs cycles
3–6; `--cycles 2` after 2 runs nothing and reports; fewer than are complete is
refused. The cycle count is not part of the identity, the one exception to
5.11's stored horizon, and the run log records each extension.

**The identity.** The hash covers every input that changes what is searched or
how: each build's path, SHA-256, arm and label; engine arguments, working
directory, environment, options (now settable per arm) and buttons; the
positions; nodes; state and cold-init depth; warm-up passes; seed; deadline;
and the schedule's version. The bootstrap count and the cycle count are left
out. Each session checks every build's bytes before its first search and
records them again at its end. Two builds of one arm with the same bytes are
refused; the same bytes may stand in both arms, as a self pair or as arms that
differ by their options.
The run directory stores arms as a list and contrasts as pairs, so a later
read of more than two arms keeps the format.

**Per search** the journal keeps the requested nodes, the last reported nodes
(or none), the depth if reported, `bestmove`, the harness time and the rate,
requested nodes over harness time.

**The node figures.** No search is refused for its reported count. Per build
and per cycle: the searches whose last report reached the budget, fell short,
or gave no count, and Σreported/Σrequested; the human summary prints them
whenever a shortfall or a missing count is non-zero. A missing `bestmove`, a
passed deadline or an engine exit still fails the search and stops the run.

**Per cycle.** The build-by-cycle table: each build's nodes, time and rate
(requested nodes over summed harness time). An arm's cycle rate is the mean of
its builds' rates, and its deviation is relative to the median of the arm's
cycle rates. Host load (step 6) over the whole host even where engines are
pinned (the pinned CPUs' figure beside it when pinned): each cycle's highest
and time-weighted mean 500 ms share outside the run, the run's engine
processes and the CLI counting as the run; the start reading at each session.

**The estimate.** A per-build median is the median of its cycle rates; the
estimate is the difference of the arms' means of per-build medians, in NPS and
as a percentage of arm A's. Its 95% Student-t intervals with exact quantiles:
pooled variance with `nA + nB − 2` degrees of freedom, and Welch's with its
Welch–Satterthwaite degrees of freedom; with fewer than two builds in either
arm neither is given, with the reason. When the arms hold the same bytes in
the same order, the paired difference (build `i` against build `i`, `n − 1`
degrees of freedom) is given as well. The bootstrap CI and the per-round B/A
SD remain, with the number of pairs it is computed from.

**Divergence counts.** Within an arm, the repeats whose `bestmove` or last
reported nodes differ from the arm's first repeat of the position, across all
its builds, and the positions with any; between arms, the positions whose
first repeats differ. Depth is recorded, not compared. Always counted, marked
"not a tree check" when a build sets a recognised thread option above one, and
printed with each completed cycle's progress line.

**The self pair.** Its median difference is always a figure;
`--self-tolerance-percent` warns only when given.

**Later requests, not step 16:** more than two arms with named contrasts; a
loaded read of many engines at once timed by process CPU time; raised engine
process priority. On 2026-12-21 both projects needed only the loaded read
(PLAN step 25); the other two are closed.

## As built (2026-12-16)

- The application's `nps` module: `nps_pass_schedule` (the rotation,
  `nps-rotation-v1`, each pass from its own stream), `RunNps` with the
  `NpsProgress` port (searches handed over as they complete; a stop is asked
  before each), `summarize_nps` (the figures, computed from the measured
  searches alone), and `CompareNps` for a read kept in memory.
- `colosseum-core::student_t`: the distribution function by the
  incomplete beta function and the quantile by bisection, checked against
  published quantiles and, at 1,000 degrees of freedom, the Cornish–Fisher
  expansion.
- The CLI's `nps_driver`: `searches.jsonl` lines carry a sequence number,
  the session and a SHA-256 of their fields; the checkpoint holds the
  sessions and the complete cycles. A cycle counts only from the session
  the checkpoint names, so an interrupted cycle's searches stay in the
  journal and count nowhere. A torn last line is cut before a session
  appends.
- Host load: the sampler now counts a process in every group that covers
  its CPUs, so a pinned engine is the run's in both the whole-host group
  and its pinned group; `RegisteredProcess::own` counts the CLI itself,
  without its descendants, which are registered on their own.
- A real read of Rarog 2.8.0 (PLAN step 16, *Done*) confirmed the node
  figures on an engine that reports only completed iterations: every count
  short, none refused.
