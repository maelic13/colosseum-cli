# Host load

Another program busy on a game's CPUs slows the engines and can cost them
time. Colosseum CLI measures how busy the game CPUs are with work outside
the run, before the first game and while the games play, and records the
figures. It never waits for a quiet host, slows its own pace or drops a
game: what counts as too busy is for you, or your client, to decide from the
figures.

## Before you start a run

`host-load` reads the host and starts nothing:

```text
colosseum-cli host-load
colosseum-cli host-load --window 5 --cpus 2-9 --json
colosseum-cli host-load -- match ./candidate ./baseline --games 2000 --concurrency 7
```

It prints each logical CPU's busy share over the window (3 seconds by
default), as the mean and the highest 500 ms interval. Give a run's command
line after `--`, exactly as you would run it (a `--run-file` there belongs to
that command), and it also reads each of that run's game slots, over the
CPUs the run would place them on.

## What a run records

**Before the first game**, every `match`, `sprt`, `calibrate`, `spsa` and
`tournament` run reads its game CPUs for `--idle-window` seconds (default 3,
long enough to absorb a desktop application's bursts) and prints one line:

```text
host load before the first game (3.0 s): game CPUs 1.2% busy, busiest CPU 4 at 9.6%
```

`--idle-window 0` skips the reading; the environment variable
`COLOSSEUM_IDLE_WINDOW` sets its default. A resumed run reads again, and the
record keeps one reading per start. The window is not part of the run's
identity, so a resume may use another.

**While the games play**, the CLI reads every 500 ms how much of each slot's
CPU time went to work that is not the run's own engines:

- Each game's journal record carries `outside_share_max`, in its `slot`: the
  highest share of any 500 ms interval that overlapped the game. A game
  shorter than what remained of an interval has none.
- The run record, `status` and the `--json` output keep each slot's mean,
  95th percentile and highest share over the intervals in which it played.

A share is a fraction from 0 to 1. `0.5` on a slot of two CPUs means one
CPU's worth of other work.

## What a slot covers

A slot's figure covers its CPUs and every SMT sibling of them that no slot
uses. Work on such a sibling shares a physical core with an engine thread
and slows it, often by a third, although it never touches the slot's own
CPUs. When engines are not pinned (`--placement off`, and always on macOS),
there is no per-slot figure: one group covers every CPU the run may use,
and every game reports that group's figure.

The run's engines, and any process an engine starts, are never counted as
outside work. Everything else is: other programs, the operating system's
interrupts on those CPUs, and the CLI's own process, which is not pinned
(about 1–2% of one CPU).

## What it does not see

The figures measure competition for CPU time. They do not see a busy
neighbour slowing the engines through shared cache or memory bandwidth, or
the processor lowering its clock speed when many cores are busy. A slot
reading near zero means no other work shared its cores, not that nothing
slowed it.

## Cost

The sampler runs on a thread of its own, pinned with `--placement auto` to
the CPUs no game uses. It reads every CPU's counters and the run's engine
processes twice a second, which takes about a tenth of a millisecond. Nothing
in a game waits for it.

## Platforms

| Platform | Each CPU | The run's processes | Resolution |
|---|---|---|---|
| Windows x64 | idle cycles against the time-stamp counter | process cycle counts | exact |
| Windows Arm64 | the processor performance counters | process times | 15.6 ms ticks |
| Linux | `/proc/stat` | `/proc/<pid>/stat` | 10 ms ticks |
| macOS | per-processor load ticks | process resource usage | 10 ms ticks, one group for the whole host |
