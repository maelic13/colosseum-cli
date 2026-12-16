# Host load: what can be measured, and how often

Requests step 6, the research part (`R2`), 2026-12-15, before any code. Rarog
requests 6 and 10 ask for each game CPU's busy share outside the run, read
before the first game and during the run; the plan gives the measurement to
the CLI and the thresholds to the client (PLAN §S3, *Numbers, not
verdicts*). This note records what each platform's adapter can measure,
checked against real disturbed runs, and the sampling interval chosen from
them, and the contract the maintainer accepted from them on 2026-12-16
(*The contract*). The implementation part (`I2`) follows it; a deviation is
a change to this note first.

The measurements were taken on the maintainer's host (Ryzen 9 5950X, 16
cores, 32 logical CPUs, Windows 11) **while it was in ordinary use**, not
idle. What depends on that is said where it is used: the attribution checks
compare a planted load with what is attributed and do not depend on it; the
quiet figures are this host's floor in use, higher than an idle host's.
Linux was checked in WSL 2 (kernel 6.18, the same `/proc` interfaces as on
bare metal). macOS was not measured.

`tools/host_load_study.py` reproduces every figure: `sample` reads every
logical CPU and the run's engine processes (the children of a running CLI)
every 100 ms, `spin` plants a busy loop on given CPUs, `report` computes
each slot's figure at a chosen window, and `nps` reads an engine's speed with
and without a spinner on another CPU.

## Findings

### 1. A CPU's busy share is exact on every platform

| Platform | Each logical CPU | Resolution |
|---|---|---|
| Windows x64 | elapsed time-stamp-counter cycles less the CPU's idle cycles (`QueryIdleProcessorCycleTimeEx`, per processor group) | exact: the idle-cycle counter runs at the TSC rate (3.3995 GHz here, the rate of every idle CPU) |
| Windows ARM64 | `NtQuerySystemInformation(SystemProcessorPerformanceInformation)`: kernel + user − idle | the clock tick, 15.6 ms; not measured (no ARM64 host), and the cycle counters' rate there is unconfirmed |
| Linux | `/proc/stat`: all fields but idle and iowait | `USER_HZ` ticks, 10 ms |
| macOS | `host_processor_info(PROCESSOR_CPU_LOAD_INFO)`: user + system + nice | the scheduler tick; not measured |

On Windows the tick-based times are the fallback only: here the same CPUs
read in steps of 1/6.4 of a 100 ms interval from them, and continuously from
the cycles.

### 2. A CPU's share *outside the run* cannot be measured while the run plays

No platform accounts a process's time per CPU without kernel tracing (ETW on
Windows and `perf` on Linux both need privileges; macOS needs `dtrace` as
root). And the share cannot be inferred: the operating system moves an
engine's threads between the CPUs its slot allows. A one-thread engine on a
slot of two SMT siblings ran 79/26, 61/45, 100/7 and 12/95 per cent on them in
four successive 500 ms intervals. Only before the first game, when nothing of
the run is running, is a CPU's busy share its share outside the run.

### 3. A slot's share outside the run is exact where engines are confined

On Windows and Linux every engine process is confined to its slot's CPUs
(hard affinity), so over an interval

> outside share = (busy time of the slot's CPUs − CPU time of the slot's engine processes) / (the slot's CPUs × interval)

is exact up to the resolution above. On Windows the process side is
`QueryProcessCycleTime` (TSC cycles, the same clock as the CPU side; it
leaves out interrupt and DPC time, which therefore counts as outside the run,
as it should); on Linux `utime + stime` in `/proc/<pid>/stat`.

Checked with planted loads during real games (Rarog 2.8.0 against 2.7.0,
10+0.1, `--placement auto`, intervals of 500 ms):

| Planted load | Expected | Read |
|---|---|---|
| Windows, one-thread engines, slots of two siblings; a spinner pinned to one CPU of a slot | 50% | 49.3–53.1% while it ran |
| the same, 50 ms busy in every 500 ms on one CPU of another slot | 5% | 5.0–11.8%, never below 5.0% |
| two unpinned spinners | wherever they go | the scheduler kept both mostly on CPUs 18 and 19, outside every slot, and the slots stayed near their floor |
| Windows, two-thread engines, sibling-free slots of two cores; a spinner on one slot CPU | 25% (it takes half that CPU; the run's own time fell from 1.99 to 1.50 CPUs) | 24.8–25.1% |
| Linux (WSL 2), a pinned one-thread process on a group of two CPUs; a spinner on the other CPU | 50% | 49.0–51.0% |
| the same, a spinner on the process's own CPU | 25% | 24.0–26.0% (the process's time fell to half) |

### 4. Where engines are not confined, only the whole host can be measured

With `--placement off`, an engine may run on any allowed CPU, so the one
exact figure is the allowed CPUs' as a whole: the same formula over all of
them and every engine process of the run. macOS has no hard affinity (its
placement is advisory), so there every slot's figure is the host's: a stated
fallback, not a measurement per slot.

### 5. A free SMT sibling's load is outside every slot, and costs the engine

Since step 5, a slot whose engines run more than one thread holds one
logical CPU per core; the cores' other siblings are in no slot. Their load
does not appear in the slot's figure (finding 3 reads 0.0–0.7% while a
spinner held CPU 3, the free sibling of slot CPU 2, at 100%), yet it shares
the core with the engine's thread. With a spinner on the sibling (`nps`,
three searches of 20 M nodes for one thread and 40 M for two, from the same
position, each set with the spinner between a set alone before and after):

| Engine | Alone | Sibling busy | Cost |
|---|---|---|---|
| one thread on CPU 2, spinner on CPU 3 | 1.54, 1.57 Mnps | 1.05 Mnps | about −32% |
| two threads on CPUs 2 and 4, spinner on CPU 3 | 3.23, 3.22 Mnps | 2.77 Mnps | about −14% |
| two threads on CPUs 2 and 4, spinners on CPUs 3 and 5 | 3.28, 3.14 Mnps | 2.72 Mnps | about −15% |

The one-thread readings agree within 3%; a two-thread search's speed varied
by up to 30% between searches on the host in use, so its rows show the
direction, not the size.

### 6. The run's own harness is not confined

The CLI's own process runs on any CPU, so its time counts as outside load
wherever it lands. It was 1.3–1.6% of one CPU over the whole host in these
runs (three or four slots of 10+0.1 games).

### 7. The start of a run disturbs the host

In the first seconds of one run, as its eight engines started, the CPUs that
host no game read 30–52% busy and one slot read 45–51% outside the run for
one second; a lone engine started on the same CPUs in 16 ms with no load
there. The host's reaction to new processes is a likely cause; the host was
in use, so this is not settled. With engines kept per slot it falls in the
first game of each slot.

### 8. The interval: 500 ms

A slot's figure for one interval, at several intervals, from the one-thread
run (quiet: every slot from 6 s to 29 s, before any planted load; host in
use):

| Interval | Quiet median | Quiet p95 | Quiet p99 | Quiet max | The 5% burst, lowest | The 50% spinner, range |
|---|---|---|---|---|---|---|
| 100 ms | 1.3% | 8.9% | 17.3% | 24.1% | 0% | 47.5–65.2% |
| 200 ms | 1.6% | 8.3% | 13.5% | 15.9% | 0.1% | 48.5–57.8% |
| 300 ms | 2.0% | 7.7% | 10.8% | 12.2% | 0.1% | 49.0–55.2% |
| **500 ms** | **2.2%** | **7.3%** | **9.2%** | **11.0%** | **5.0%** | **49.3–53.1%** |
| 1 s | 2.4% | 7.1% | 8.1% | 8.4% | 5.1% | 49.5–51.7% |
| 2 s | 2.2% | 6.5% | 7.2% | 7.2% | 5.3% | 49.6–50.8% |

A sustained load reads the same at every interval; a shorter one adds only
noise, since its highest interval is a host's brief bursts, and below the
burst's own period it misses the burst in some intervals. A longer one blurs
short games: a fixed-node game of 0.75 s overlaps two or three 500 ms
intervals, and would be smaller than one 1 s interval. Slots whose engines
use every CPU of the slot read a lower floor (two-thread engines on two CPUs:
median 0.2%, p95 2.9%), because the scheduler keeps other work off busy CPUs.

Reading every CPU and eight engine processes took 0.15 ms (median) on
Windows, 0.03% of one CPU at two readings a second.

## The contract

Accepted by the maintainer on 2026-12-16, all three choices put to them as
recommended: a figure per slot rather than per CPU during the run, the free
SMT siblings counted in their slot's figure, and 500 ms intervals. It
replaces the plan's first text of step 6, which asked for each game CPU's
figures during the run:

1. **During the run, the figure is a slot's, not a CPU's** (findings 2 and
   3): each game's journal record carries the highest share outside the run
   that its slot reached in any 500 ms interval overlapping the game and
   closed when it ended (a record is not held back for the interval in
   progress; a game shorter than what remained of one interval has none), and
   the run record and `status` keep each slot's time-weighted mean, 95th
   percentile and maximum over the run's intervals. With placement off, and
   on macOS, the one group is every allowed CPU (finding 4), and every
   game's figure is that group's.
2. **A slot covers its CPUs and every SMT sibling of them that is in no
   slot** (finding 5): the sibling carries no engine of the run, so its whole
   busy time is outside the run, and the figure stays exact. An auto slot of
   one-thread engines already holds both siblings and is unchanged; an
   explicit list whose sibling belongs to another slot leaves it to that
   slot. The covered CPUs are named with the figure.
3. **The interval is 500 ms** (finding 8): the sampler reads every half
   second, off the game path, and every figure is a share of the covered
   CPUs' time over such intervals.
4. **The start reading is per CPU**: before the first game, over
   `--idle-window` (default 3 s), each covered CPU's busy share, which is its
   share outside the run because nothing of the run runs yet, and each
   slot's share over its covered CPUs; both the mean over the window and the
   highest interval. Each invocation reads, so a resumed run keeps one
   reading per start. `--idle-window 0` skips it and says so, and the
   environment variable `COLOSSEUM_IDLE_WINDOW` gives the default, which the
   test suite sets to 0.
5. **`host-load` reads every logical CPU** the same way over `--window`, the
   mean and the highest 500 ms interval, and with a run's command line or run
   file names each slot's covered CPUs and their figures.
6. **What counts as the run**: every engine process of the run and each
   process it starts (on Windows each engine's job object already holds
   them); the CLI's own process is not confined and counts as outside
   (finding 6). A process's time is counted from its start, and to its exit:
   on Windows through a handle held until it is read last, on Linux and
   macOS through the CLI's totals of its exited children. A share below zero
   (readings are not simultaneous) is read as zero.

Nothing here is a threshold: no figure changes a run's pace or its result.

## As built (2026-12-16)

The `I2` part implements the contract above. Two things it found:

- **An idle CPU's busy count can step back.** Windows brings an idle CPU's
  idle-cycle count up to date a little late, so between two readings its
  busy count (the time-stamp counter less idle cycles) can fall by a fraction
  of a millisecond. A difference taken as an unsigned wrap read that as a
  wholly busy interval; the real-host test that planted a spinner found it.
  Differences are taken as signed amounts, summed over the covered CPUs, and
  only the share is clamped to 0–1.
- **The sampler's own cost** is one reading of the covered CPUs and the
  run's registered engine processes. Listing every process on the host to
  find the engines took 3.4 ms on Windows, so the runner registers each
  engine when it spawns it instead. With `--placement auto` the sampler's
  thread runs on the CPUs no slot covers.

Field evidence on this host, in use, with the release build: Rarog 2.8.0
against 2.7.0 at 10+0.1, `--placement auto`.

- One thread, four slots of two siblings, a spinner pinned to CPU 6 (slot 2)
  for 20 s: slot 2's two games that overlapped it read 51.4% and 49.7%
  (expected 50%), its next game 2.5%. Slot 3 stayed below 6% throughout;
  slots 0 and 1 caught bursts of other work on this host (up to 34%).
- Two threads, three sibling-free slots of two cores, a spinner on CPU 3,
  the free sibling of slot 0's CPU 2, for 20 s: slot 0 covers CPUs 2–5, and
  its two games that overlapped the spinner read 28.0% and 28.7% (one CPU
  of four, plus this host's load on core 2), its next game 6.8%; the other
  slots 1.6–8.7%. Each game's figure agreed with `tools/host_load_study.py`
  sampling the same run within 0.2–1.2 points, the study's being the
  higher, as its windows start at every 100 ms.
