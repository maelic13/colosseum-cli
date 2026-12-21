# SPSA tuning

`colosseum-cli spsa` tunes numeric UCI `spin` options exposed by one ordinary
engine executable. The engine needs no manifest, custom benchmark command or
source-tree integration. Colosseum reads the option schema from the normal UCI
handshake before playing the first game.

Before a live run, Colosseum audits every requested parameter against that
advertised `spin` range. Duplicate names, an initial value outside its requested
tuning range, invalid tuning bounds, any initial/bound outside the engine range,
and a terminal perturbation below `0.5` are rejected. The last rule matters
because UCI receives integers: below that magnitude the final plus/minus arms
can both receive the same value, so the knob is no longer being measured. A
starting value different from the engine default or equal to either requested
tuning rail is allowed but reported as a warning and retained in the result and
run record; both can be intentional choices.

The required tune file is an ordered TOML parameter vector:

```toml
[[parameters]]
name = "Reduction"
initial = 12
min = 0
max = 64
c_end = 0.5

[[parameters]]
name = "Aspiration"
initial = 20
min = 1
max = 128
c_end = 1.25
```

Array order is significant because the persisted random stream draws one sign
per parameter in this order. Start a tune with the executable, tune file and
terminal gain ratio:

```text
colosseum-cli spsa ./engine --tune tune.toml --r-end 0.002
```

To continue from where a finished tune ended — a second tune with a fresh
schedule, seed and horizon — seed it from that tune's run directory instead
of writing a new tune file by hand:

```text
colosseum-cli spsa ./engine --seed-from ./runs/tune-1 --r-end 0.002 --iterations 2000
```

The new tune's initial values are the finished tune's tuned values, rounded
exactly as the engine received them, and it keeps that tune's parameters,
order, bounds and `c_end`. Give `--tune` as well to change the bounds or
`c_end`: the file must name the same parameters in the same order, and its
initial values are replaced by the seeded ones. Only a completed tune can seed
another; a stopped, cancelled or invalid one is refused with its status. The
run record keeps the source directory, the SHA-256 of its `result.json` and
how many iterations it completed.

The defaults are 5,000 iterations and 32 games per iteration. They are useful
starting values, not minimums. `--iterations 1 --games-per-iteration 2` is a
valid smoke run; games per iteration must be positive and even so every opening
has both colour assignments.

A budget can be given in games instead: `--total-games N` sets the horizon to
`N` divided by the games per iteration, so a registered budget survives a
change of mini-match size (`--total-games 168000` is 4,000 iterations of 42
games, or 5,250 of 32). A budget the mini-match does not divide is refused,
naming the nearest budgets that it does; `--total-games` and `--iterations`
are mutually exclusive, and the budget is stored in the run's resolved
configuration.

**Iterations overlap by default.** Every game takes whichever slot is free,
the two games of a pair included. With an overlap `L` the games of the next
`L` iterations start while an iteration is still playing, so no slot waits
for an iteration's slowest game. You normally do not set it: a new tune takes
the smallest overlap that keeps its slots full for its games per iteration
and its `--concurrency` (below). `--overlap L` (run-file key `overlap`) sets
it yourself, and `--overlap 0` turns it off. With an overlap:

- the arms of iteration `k` are built on the centres after `k - L` updates
  (the starting values, for the first `L` iterations), so they stand up to
  `L` updates behind the newest centres;
- each update is still one whole mini-match, applied in iteration order to
  the newest centres; an iteration whose games finish first waits for the
  one before it;
- a game of iteration `k` starts once iteration `k - L - 1` is committed,
  games in order, each on the lowest free slot, so at most `L + 1`
  iterations are in flight.

It trades how current the arms are for slot time. One update moves a centre
by a small fraction of its perturbation, so arms one or two updates old
measure nearly what the newest would; the signs, the gain schedule, game
numbering, openings and the unit of every report and stop — an iteration of
its games — are unchanged. `--overlap 0` is the synchronous tune: every game
of an iteration finishes before the next iteration starts, exactly as in
versions without the option.

**Games per iteration against the slot count.** With an overlap, games per
iteration need not be a multiple of the slot count, or match it at all: set
the games per iteration the tune wants and the concurrency the machine has.
The slots stay full while the iterations ahead of the oldest one in flight
hold enough games, and the default overlap is the smallest, at least 1, for
which those `L ×` games per iteration are at least twice the slots:

| Games per iteration | Slots | Default overlap |
|---|---|---|
| 30 or 32 | 14 or 15 | 1 |
| 16 | 15 | 2 |
| 8 | 15 | 4 |
| 32 | 32 | 2 |
| 64 | 30 | 1 |

The number is resolved when the run starts, recorded as `settings.overlap`,
and kept for the run's life: a resume does not choose again. `spsa plan` and
`spsa --dry-run` report it as `overlap_shape`: the `L + 1` iterations that
may be in flight, the `L ×` games per iteration ahead of the oldest, whether
that is at least twice the slots, and the smallest overlap for which it is:

```text
overlap: 1; up to 2 iterations in flight, 30 games ahead of the oldest, at least twice the 15 slots, so they can stay full
estimated wall time: 0.2..0.3 hours (680..1190 seconds; 510 games on 15 slots kept full)
```

With an overlap that holds twice the slots, the plan's wall time is the games
times the seconds per game over the slots; with a smaller one you set
yourself, the plan gives no estimate.

At `--overlap 0` the slot count matters more: an iteration runs as waves of as
many games as there are slots, and the update waits for the last wave. A last
wave that is not full leaves slots idle: 32 games on 14 slots is two full
waves and a third of 4 games while 10 slots wait, about 76% of the machine.
28, 42 or 56 games on 14 slots, or 30 or 60 on 15, fill every wave, and even
then each wave lasts as long as its slowest game. `spsa plan --overlap 0` and
`spsa --overlap 0 --dry-run` report the wave shape for the concurrency you
give them and name those multiples when the request is not one.

Where the arms of iteration `k` stand depends on `k` and `L` alone, never on
which games finished first or where a run was stopped, so an overlapped tune
is still a function of its configuration, seed and game results: stopped and
resumed, it commits the centres an uninterrupted run would from the same
results. The overlap is part of the run's configuration and identity, as
`settings.overlap`, written only when it is not 0. A resume keeps the
overlap the run started with and says so; a different `--overlap` is
refused. Each game of an overlapped tune records the updates behind its arms
as `center_updates` in `games.jsonl` and as the PGN tag
`ColosseumSpsaCenterUpdates`, and a resume or read refuses a journal whose
values disagree with the overlap.

Stops still land on iterations. `--stop-after-iteration N` launches no game
of iteration `N` or later and ends when iteration `N - 1` commits. An
interrupt starts no new iteration; the iterations already begun are played to
their last game and commit, in order, within the grace period, and what is
still uncommitted when it runs out, or at a second interrupt, is abandoned, so
a stopped run can hold up to `L` more iterations than had committed at the
interrupt. The fault allowance is judged as each iteration commits, as
always; an iteration that invalidates the tune is kept as evidence, and the
games of the iterations behind it are dropped unwritten and their engines
ended.

Inspect the exact gain schedule and workload before launching an engine:

```text
colosseum-cli spsa plan --tune tune.toml --r-end 0.002 \
  --seconds-per-game-low 20 --seconds-per-game-high 35 \
  --concurrency 8 --compare-iterations 2500 --compare-iterations 10000
```

Given the tune's own run file (`--run-file`), `spsa plan` takes its tune,
gain, horizon, games per iteration, concurrency and overlap from it and leaves
out the options that only playing the tune uses ([run files](run-files.md)).

`spsa plan` is offline. It validates the tune-file invariants, reports total
iterations/games/pairs and durable checkpoint publications, what the overlap
keeps in flight at `--concurrency` (`--overlap`, by default the one a tune of
that shape takes, as above), and
emits every knob's exact `c/a/r` trajectory plus the first perturbation below
half a UCI integer unit, if one exists. With `--overlap 0` it reports the wave
shape of one iteration instead (games per wave, waves, slots idle in the last
wave and expected occupancy, with a warning when games per iteration is not a
multiple of the slot count):

```text
waves: 32 games per iteration on 14 slots run as 3 waves of up to 14 games; the last runs 4 games with 10 slots idle; expected occupancy 76%
warning: 32 games per iteration is not a multiple of 14 slots: the last wave of each iteration runs 4 games while 10 slots idle, for 76% expected occupancy; 28, 42, 56 games per iteration fill every wave
```

`spsa --dry-run` carries the same shape, `overlap_shape` or at `--overlap 0`
`wave_shape`, beside the resolved configuration. It also lists, as `rail_warnings`, every knob whose first
arms, `initial ± c_0`, already leave its range, and prints a warning for each:

```text
SPSA rail warning: "RfpCorrection" starts at 80 with c_0 256.000, so its first arms 80 +/- 256.000 leave [0, 2048] and one is sent at its minimum 0
```

Such a knob's arm is played at the range end instead of where the update
assumes it was. It is a warning, not a refusal: whether to start there is your
decision, and an empty `rail_warnings` is what a wrapper that wants to refuse
can check. Repeated `--compare-iterations` values show how
the first/final gains and cost change when the horizon changes.

A wall-time range is emitted only from explicit end-to-end game-duration
evidence, in hours. Supply a low/high seconds-per-game assumption as above, or
repeat `--pilot-game-seconds` with observed complete-game durations. With an
overlap that keeps the slots full it is the games times the seconds a game
takes, over the slots. At `--overlap 0` iterations are sequential and the
games of one mini-match run as waves of `--concurrency` games, so it is
iterations times waves per iteration times the seconds a game takes. This is workload arithmetic, not a prediction that a chess
tune will converge; curvature, sensitivity, interactions, noise and distance
from the optimum remain unknown.

To read a tune's trajectory at a fixed iteration, or plot it, print the
centre vector after every completed iteration:

```text
colosseum-cli spsa history path/to/spsa-run
colosseum-cli spsa history path/to/spsa-run --csv --every 100 > trajectory.csv
colosseum-cli --json spsa history path/to/spsa-run
```

The rows are rebuilt from the journal exactly as a resume replays it, without
changing the run, so they are available while the tune is still running.
Iteration `0` is the tune's initial values and row `N` holds the floating
centres after `N` completed iterations, in the tune file's knob order: the
table rounds them to three decimals, CSV and JSON give them in full. `--every N`
keeps every Nth iteration and always the initial values and the latest
iteration. `--csv` and `--json` cannot be combined.

The table and JSON also show, per knob, how many iterations so far played an
arm clamped at a range end: `centre - c` below the minimum, or `centre + c`
above the maximum. JSON rows carry them as `clamped_at_min` and
`clamped_at_max`, in knob order; the table marks a centre `<N` or `>N`. CSV
keeps its centres-only shape.

To read the figures that say whether a tune still has gradient — whether
its last iterations still say which way each knob should move — use
`spsa read`, which also changes nothing and works while the tune runs:

```text
colosseum-cli spsa read path/to/spsa-run
colosseum-cli spsa read path/to/spsa-run --from 2000 --to 3000
colosseum-cli --json spsa read path/to/spsa-run
```

It reads a window of completed iterations, by default the last 1,000 (or all
of them, if fewer have completed), and reports:

- each knob's `z`: the signs the tune drew for it against the mini-match
  scores, `z = Σ sign × D / sqrt(Σ D²)` over the window, with `D` the plus
  arm's wins minus its losses. With no gradient it has mean 0 and variance 1,
  because the tune drew the signs. Beside it, the Elo across one
  perturbation, `695 / (2 × games per iteration)` per unit of mean `D`;
- the largest `|z|`, the **excess** `Σ z² − n` and the excess in units of
  its null SD `sqrt(2n)`, and a knob's standard error in Elo across one
  perturbation;
- the **gain read**: what the tune has gained, in Elo, since iteration 0 and
  in the window. In segments of `--gain-segment` (500) iterations, each knob's
  gradient measured on the even iterations is multiplied by its actual moves
  on the odd ones, and the reverse, so no move is scored against the gradient
  that made it. Each comes with a null SD from `--null-reps` (40) re-draws of
  every sign, from `--null-seed` (1) on the `spsa-read-null` stream;
- for each knob, its perturbation, its centre's distance to the nearer
  bound, its **outward `z`** — `z` toward that bound, positive when the
  knob pushes out of its range — and how often either of its arms was
  clamped;
- the run's own fault counters.

The read states no verdict: whether the window still has gradient, whether a
knob is stuck at a bound and whether to continue or stop are the questions
you answer with your own lines. A common reading: the window is *live* when
some `|z|` reaches the familywise line `Φ⁻¹(1 − (1 − (1 − α)^(1/n)) / 2)`
(2.73 for 8 knobs at `α = 0.05`) or the excess reaches 2 null SD, and a knob
is pushing at its bound when its distance is within one perturbation and its
outward `z` passes the same line. A project that stops a tune reads
`spsa read --json` (schema `colosseum-spsa-read-v1`) and pauses it with
`--stop-after-iteration`.

Before reading, the journal's replay is compared with every record of
centres the run keeps — the checkpoint's, and a finished tune's
`result.json` — and a disagreement of more than a millionth of a move is an
error, exit 3, with nothing read. A window outside the completed iterations
is exit 2.

The read relies on two definitions that are part of the run directory's
contract, so a change to either is a versioned break:

- **the signs**: knob `i`'s sign at iteration `k` is the tune's
  `spsa-perturbations` stream from its master seed, one draw per knob,
  iteration by iteration in the tune file's order (draw `k × n + i`), each a
  little-endian `u64` that gives `+1` when odd (see
  [randomness](randomness.md));
- **the schedule**: at iteration `k`, counting from 0, the perturbation is
  `c_k = c0 / (k + 1)^0.102` and the gain `a_k = a0 / (A + k + 1)^0.601`,
  with `A` a tenth of the iterations and `c0`, `a0` as `spsa-schedule.json`
  records them, and a centre moves by `a_k / c_k × D × sign`, clamped to the
  knob's range.

Inspect the last checksum-verified durable snapshot of a running, interrupted
or completed tune without acquiring ownership or changing any run bytes:

```text
colosseum-cli spsa status path/to/spsa-run
```

Each knob's line also says on how many completed iterations an arm was
clamped at a range end, and JSON gives every knob's counts as `arm_clamps`:
a knob can be clamped on every iteration while its centre never touches a
bound, which bound contact alone does not show.

The report includes completed iteration and percentage, a linear ETA from the
tune's elapsed time as its checkpoint records it across every stop and
resume (and, when the latest invocation asked to stop before the end, the
ETA to that stop, `eta.stop_point` in JSON), and every knob's current
floating centre, perturbation and normalized trajectory, and three figures
per knob:

- the share of completed centres exactly on either bound;
- the net movement from the initial value, as a share of the range;
- with at least six completed iterations, the span of the latest third of
  the centres, as a share of the range, beside the mean of each history
  third.

They are figures with no threshold: a short history gives no thirds rather
than inventing a trend, and what counts as stuck, still or settled is yours
to decide. Any of them can arise from the objective, noise, the gain,
clipping, host variation or an unsuitable range; none is a causal or
convergence claim, and the command never advises continuing or abandoning a
tune. JSON status also exposes the same candidate-vector policy used at
completion, so whichever estimator the run selected is the one you see mid-run
as well; a snapshot that cannot yet produce a candidate explains why.

The tuned vector is the half-away-from-zero rounded **final centre vector**:
the centre after the last completed iteration. No checkpoint is selected after
the fact, so the vector you gate is the vector the tune actually arrived at.

`--final-window-percent N` selects the optional alternative: the mean of the
centres over the final `N` percent of the fixed horizon, from 1 through 100.
The sample count is rounded up, so every valid horizon contributes at least one
centre. Whichever estimator is in force is frozen in the resolved configuration
exactly as the default is, and the result names it and the exact window, so a
stored vector always says how it was produced. The result schema version
identifies the estimator set a reader can expect.

Completion writes the vector as `tuned-options.txt` (ready-to-paste UCI
`setoption` lines), `tuned-options.json` (the versioned machine artifact), and
`tuned-options.toml` (an `[engine.options]` run-file fragment).

`--stop-after-iteration N` asks for a clean stop once `N` iterations are
committed. The stop lands on an iteration boundary, so nothing partial is
discarded; the run writes its checkpoint, is recorded as `cancelled`, exits
with code `6`, and still emits a gate candidate from what it completed, unless
no iteration is committed yet or a `--final-window-percent` window has not
started. The
stored horizon is untouched: resuming the same `--dir` continues towards the
original number of iterations. Use it to take a look at a long tune, or to
stop one at a planned point without pretending it finished. While a stop
below the total is pending, progress blocks and `spsa status` give the time
left to it as well as to the end.

**`N` is cumulative**, counted against every iteration the run directory holds,
including those a resume replayed. Repeating the same command therefore plays
nothing once the tune has reached `N`; raise the number to go further, in the
same way you would name a larger checkpoint to stop at.

One floating-point centre vector is retained throughout the run. For each
iteration Colosseum derives deterministic plus/minus integer option vectors,
plays the same openings with colours reversed, and applies an update only after
every scheduled pair in that mini-match has completed. An engine fault — a
crash, a loss on time, a disconnect, a protocol fault or an illegal move — is
scored as the loss it is, and the iteration it lands in is committed and moves
the gradient like any other. The tune becomes `invalid` only when engine faults
exceed the larger of 3 and 0.5% of the games played so far, checked as each
iteration is committed; the iteration that crosses the limit is kept as
evidence and applies no gradient. `--max-engine-faults N` and
`--max-time-losses N` set fixed limits instead, and `0` invalidates on the
first fault of that kind. Infrastructure and persistence failures are never
scored and still stop the tune.

All ordinary match conditions remain explicit: one of `--movetime-ms`,
`--base-ms` with optional `--increment-ms` and `--moves-per-period`, `--nodes`
or `--depth`; adjudication controls; concurrency and CPU placement; and an optional EPD/PGN `--book` with
order, start and PGN-ply controls. Without a book every game starts from
`startpos` and output records the lack of opening diversity. A supplied book is
parsed once when a process session starts and its in-memory openings are reused
across the complete tune. Each slot keeps its two engine processes from game
to game (`--engine-processes per-slot`, the default): a kept engine is sent
only the options whose values changed, so a perturbed knob reaches it every
iteration and an unchanged `Hash` is never resent. An engine that faults, or
does not answer `isready` after its game, is replaced by a fresh process.
`--engine-processes per-game` starts two fresh processes for every game.
The single-engine `--cores` control is rejected because it cannot express two
disjoint arm allocations; use `--placement` with `--cores-per-engine` instead.
If Hash itself is tuned, trusted memory-budget checks use its declared upper
rail for both concurrent arms rather than the initial value.

Adjudication is off unless `--draw-adjudication` or `--resign-adjudication`
asks for it, exactly as in a fixed match, and the choice is frozen into the
run identity. When resignation is enabled it stays two-sided, because SPSA
compares perturbed arms of the *same* executable: a one-sided rule resigns
more readily for whichever arm scores more extremely, and that asymmetry lands
directly in the estimated gradient. `--one-sided-resign-adjudication` requires
`--resign-adjudication` and exists only to reproduce an existing methodology
deliberately. Whatever you pick, use the same rules for the tune and for the
gate that measures it.

`--ponder` is available when the tune uses a base/increment clock. It controls
both perturbation arms, is off by default and is frozen into the resolved run
identity. It is rejected with movetime, fixed nodes or fixed depth so
opportunistic opponent-time search cannot change the nominal fixed work.
`--fault-early-bestmove` works as in [fixed matches](match.md). The tune's
`result.json` and `stats` count the early bestmoves of the plus arm as
`engine A`'s and of the minus arm as `engine B`'s.

Before any game, `spsa-schedule.json` is written, read back and checked against
the schedule derived from the resolved configuration. It records the exact RNG
algorithm, seed, draw order and gain constants, and names the random-stream
version they came from in `rng_version` — how the numbers were drawn, not how
any reported statistic is defined. `--dry-run` resolves this
schedule without launching the engine; live UCI-schema validation consequently
occurs only when the actual run starts.

Progress is written to stderr every `--progress-every N` committed iterations
(default 1, about one block per half minute at 32 games per iteration) and once
more at termination:

```text
progress [spsa]: 400/2000 iterations (20%), 41m12s elapsed
  games           12800
  rate            6s/iteration, 18640 games/hour
  faults          time: 1-0; other: 0-0; 1 of 64 allowed
  time remaining  2h44m
```

An `at a rail` line appears only when a centre sits at one of its bounds, and
names it: that knob is being measured wrongly and is the one thing worth
stopping a tune for. How far each knob has travelled since the start is in
`run.log` and in `spsa status`, not on the console.

The remaining time is a linear projection of the rate observed so far and
reads `0s` once the horizon is reached. A tune run with
`--stop-after-iteration` below its total adds a line just above it, from the
same rate, that reads `0s` once the stop is reached:

```text
  time to stop    1h00m, at iteration 1000
  time remaining  2h44m
``` Movement is measured as a fraction of
each knob's own range, because ten units of a thousand-wide knob and ten units
of a twenty-wide one are not the same fact, and it is measured from where the
tune began: a knob that has travelled is one the search is pushing, and that
is the only trajectory signal worth acting on mid-run.

The per-iteration trajectory — the last mini-match's pair score, the gain and
perturbation scale that iteration used, and what moved since the previous
block — is recorded in `run.log` and printed by `spsa status`, not by every
block on the console.

The final report of a completed tune is one table in tune-file order, a rule,
and a short footer:

```text
SPSA finished: 2000 of 2000 iterations, 64000 games
parameter  start  tuned     exact  change    range
Hash          16    204  203.6412    +188  1..1024
Threads        4      3    3.4410      -1    1..16
--------------------------------------------------
  tuned      the values the tune ended on, rounded to whole numbers
  faults     time: 0-0; other: 0-0; 0 of 320 allowed
  at a rail  none
  clamped    none
  files      /home/you/engine/colosseum-runs/spsa-...
             tuned-options.txt   setoption lines, ready to paste
             tuned-options.toml  the same as a run-file fragment
             result.json         one summary per iteration; games in games.jsonl
  next       verify the tuned values with an SPRT against the start values
```

`exact` is the unrounded value the tune ended on and `tuned` is the integer a
UCI engine is given; `change` is that integer against the tune file's
`initial`, and `range` is the knob's own bounds, so a value that has reached
one is visible. `at a rail` names every knob whose tuned value sits on a bound,
where the gradient was one-sided. `clamped` names every knob whose arms were
clamped at a range end during the tune, and on how many of its iterations, as
in `RfpCorrection at min on 4000 of 4000 iterations`; `result.json` keeps one
warning per such knob in `tune_audit`. With `--final-window-percent` the `tuned`
line says the values are an average of the last stretch instead. The path is
absolute, because the reader may be anywhere when they come back to it.

A tune that was stopped prints no table, since partial values are not a
result; `spsa status` shows where every parameter stands at any time:

```text
--------------------------------------------------
SPSA stopped after iteration 24 of 60. Nothing is lost; run the same command again to resume.
  games    768 played
  faults   time: 0-0; other: 0-0; 0 of 3 allowed
  clamped  none
  files    /home/you/engine/colosseum-runs/spsa-...
```

Use `--dir PATH` for an explicitly resumable run. The journal records every
game with its iteration, and a resume rebuilds the completed iterations from
it; only whole iterations count, so a hard stop during a mini-match replays
that entire mini-match on resume and cannot advance the gain schedule. Resume requires the
same resolved configuration, tune contents, engine path, schedule, book and
conditions. The stored iterations, games-per-iteration and `r_end` are
authoritative on resume, so repeating different values cannot silently change
the gain schedule. The stored estimator is authoritative as well.
Logs and `games.pgn` append, and `run-record.json` publishes each durable
iteration. Every
written game names its iteration in `ColosseumSpsaIteration` (and, with an
overlap, the updates behind its arms in `ColosseumSpsaCenterUpdates`), and an
invalidated iteration's games are kept marked `ColosseumSample "invalid"` so
[statistics replay](stats.md) leaves them out of the sample.

Gate the completed vector against its original values without editing the
result file:

```text
colosseum-cli sprt --apply path/to/spsa-run/result.json \
  --max-pairs 10000 --model normalized \
  --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05
```

The tuned vector is engine A and the original vector is engine B. Both arms use
the exact recorded executable, arguments, environment, working directory and
non-tuned UCI options. The executable content must match the recorded SHA-256.
`--apply-executable PATH` can relocate it; identical content remains verified.
`--allow-executable-mismatch` is available for an intentional changed binary,
but the mismatch is printed prominently and retained in the SPRT result,
resolved configuration and run record.

Exit code `0` means the requested horizon completed, `2` is a configuration
refusal, `3` is an infrastructure/runtime/persistence failure, and `5` means
engine faults exceeded their allowance and invalidated the tune. With `--json`, a terminal completed or
invalid tune emits one document; failures before a report keep stdout empty.
