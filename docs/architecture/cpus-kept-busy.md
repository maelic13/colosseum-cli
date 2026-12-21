# CPUs an engine kept busy: measured, not built

Requests step 23, the research part (`R2`), 2026-12-21. Basilisk's request C2
asked, for each engine in each game, for its process's CPU time over its own
search time.

**Decision (maintainer, 2026-12-21): not built.** The figure cannot show
threads that share a core (finding 2), which is the case it was asked for.
Basilisk withdrew the request: it compares a four-thread arm's speed with a
one-thread arm's in the same games, which shows that case and too few CPUs as
well. Rarog named one optional check. The measurements stay, because step 25,
a loaded NPS read, times engines by the same counters.

Measured on the maintainer's host (Ryzen 9 5950X, Windows 11) while in
ordinary use, and in WSL 2 (kernel 6.18). macOS and Windows on Arm were not
measured.

## Findings

### 1. Which counters can resolve a search

A child process kept 1, 2 or 4 threads busy for a known time, 40 searches a
row; each cell is CPU time over wall time, summed over the row.

| Counter | 1 thread, 5 ms | 4 threads, 20 ms | 4 threads, 100 ms | Cost of a reading |
|---|---|---|---|---|
| Windows x64, cycles (`QueryProcessCycleTime`) | 0.99 | 3.94 | 3.96 | about 45 µs |
| Windows, ticks (`GetProcessTimes`) | **0.00** | **3.08** | 3.92 | — |
| Linux, the process's CPU clock (`clock_getcpuclockid`) | 0.99 | 3.97 | 3.99 | 0.4 µs |
| Linux, `/proc/<pid>/stat`, 10 ms ticks | 0.98 | 3.96 | 3.99 | 8 µs |

- Windows x64 already reads the cycles around every search, for `held_ns`.
- Windows ticks are not merely coarse. Their error does not cancel in a sum,
  because short searches fall in step with the tick.
- Linux ticks are right in a sum but not per search (0.00 to 1.97 for one
  busy thread). The process's CPU clock is right for both, and cheaper.
- The Linux figures are over the raw clock. WSL was slowing its ordinary
  clock by 8% at the time to correct it, and over that one four threads read
  4.33. Game clocks run on the same ordinary clock, so this is WSL's error in
  every time a run there measures, not this figure's.

### 2. It counts logical CPUs, not cores

Two engines at `Threads=4`, `go movetime 200`, on Windows. The scale is about
3% high in this table: the study's calibration loop was itself interrupted.

| Where the engine may run | Engine 1 | Engine 2 |
|---|---|---|
| anywhere | 3.79 | 4.07 |
| two logical CPUs | 2.02 | 2.06 |
| two physical cores with both siblings | **3.87** | **4.11** |

An engine squeezed onto too few CPUs shows at once. One whose threads share
cores with each other does not: a thread on a busy sibling is running, only
more slowly. The case that led to the request, a four-thread engine at 2.65
times one thread with siblings in its slot, would have read about 4.

### 3. Short searches keep fewer CPUs busy

At 20 ms the same engines read 3.36 and 3.41: their helper threads need time
to wake. That is the engine's own behaviour, and the figure should show it.
Neither engine used measurable CPU time in the 20 ms after its `bestmove`, so
reading at the answer misses nothing.

## What it would take, if it is asked for again

- Per game, as a ratio of sums: a mean of per-search ratios would give a 1 ms
  search the weight of a 10 s one.
- Only time on the engine's own clock, from `ponderhit` when it ponders.
- The slot's CPUs and physical cores beside it, since the figure alone reads
  the same on four cores and on two cores with their siblings.
- A median and a low percentile over games: the lowest and the highest game
  drift apart as a run grows.
- No comparison between time controls, by finding 3.
- Windows on Arm not measured, by finding 1; macOS not tested.
