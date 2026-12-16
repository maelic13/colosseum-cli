# SPSA without an iteration barrier: the decision and its definitions

Requests step 4, the research part (`R3`), decided 2026-12-15 before any
code. It answers the question the step set: between (ad)'s overlapped
iterations and a per-pair update as results arrive
([Phase 10 record](phase-10-record.md), items (x) and (ad); Rarog request 1,
RAR-M88). The implementation part (`I2`) follows the definitions here; a
deviation is a change to this document first.

## The decision

**Overlapped iterations at a fixed lag.** The iteration stays the unit of
everything: one perturbation, one gain, one mini-match, one update. A tune
run with `--overlap L` plays iteration `k` around the centre that is `L`
updates old and applies its update, in iteration order, to the newest
centre. `L = 0` is the tune as it was. It was the default when this was
decided; since the same day a new tune overlaps by default (*The default*,
below).

A per-pair update is not a second mechanism. It is this one at two games an
iteration, with an overlap large enough to fill the slots; nothing more is
built for it. Applying results in the order they arrive is declined.

## Definitions

`θ[j]` is the centre vector after `j` updates, `θ[0]` the start. `δ[k]`,
`c[k]`, `r[k]` and `D[k]` are iteration `k`'s signs, perturbation, gain
ratio and score, exactly as PLAN §S5.5 and
[`spsa-read-definitions.md`](spsa-read-definitions.md) define them. `G` is
games per iteration, `L` the overlap, `N` the horizon.

1. **Arms.** Iteration `k` is played at
   `round_half_away_from_zero(clamp(θ[b(k)] ± c[k] δ[k]))` with
   **`b(k) = max(0, k − L)`**. The centre under an iteration's arms is a
   function of `k` and `L` alone: never of the clock, of which games
   happened to finish first, or of where a run was stopped.
2. **Update.** `θ[k+1] = clamp(θ[k] + c[k] r[k] D[k] δ[k])`, applied in
   iteration order, each from a whole mini-match. This is unchanged: the
   update does not read `b(k)`.
3. **Launch.** A game of iteration `k` may be launched once `θ[b(k)]`
   exists, that is once iterations `0 … k − L − 1` are committed. Games are
   launched in game-number order, each on the lowest free slot, so every
   game of iteration `k` is launched before any of `k + 1` and at most
   `L + 1` iterations are in flight.
4. **Commit.** Iteration `k` is committed when every pair of it is complete
   and iteration `k − 1` is committed. The journal therefore still holds
   whole iterations in iteration order, each game once; an iteration that
   finishes before an older one waits for it.
5. **Schedule.** Signs, gains, game numbers, openings and colours are
   unchanged and indexed by iteration as now. Nothing is scaled: the update
   `c r D δ` is per game result, so the same `r_end` moves a centre as far
   per game at any `G`, and a horizon given in games (`--total-games`)
   states the same tune at any `G`.
6. **Determinism.** With `L` in the resolved configuration, a tune is a
   function of its configuration, its seed and its games' results. An
   overlapped tune stopped and resumed, or run on other hardware, commits
   the centres an uninterrupted one would from the same results.

### What a run records

- `overlap` is part of the resolved configuration, in the SPSA run settings
  beside the horizon, and of a run's identity: a run directory resumes with
  the overlap it was started with, and another one is refused as any
  changed configuration is. **When it is 0 it is written nowhere**: a
  synchronous run's resolved configuration, its hash and every artifact are
  what they are without this step, so this step takes no run directory's
  resume away.
- Each game of an overlapped tune carries `center_updates`, the `b(k)` its
  arms stood on, in its journal record and as the PGN tag
  `ColosseumSpsaCenterUpdates`; a synchronous game carries neither. The
  replay checks each against the rule and refuses a journal that disagrees.
  With the iteration number already there, the journal names for each game
  the perturbation it played (the seed and `k`), the centre it was played
  at (`b(k)`) and, by its order, the order the updates were applied.
- The replay is today's: whole iterations in order, each prepared from the
  schedule and required to reproduce the centres, with the arms now built
  on `θ[b(k)]`. It keeps the newest `L + 1` centres.
- A reader that checks the recorded centres against the update (the engine
  projects' `spsa_read.py`) needs no change: the update is the same. One
  that rebuilds the arms reads `center_updates`.

### What reads the centre under the arms

Only the arm-clamp figures: `spsa status`'s clamp counts, the finished
tune's clamp warnings, and `spsa read`'s `clamp_share`. Each rebuilds the
arms of iteration `k` on `θ[b(k)]`. Every other figure of `spsa read`
(`z`, the excess, the gradient and gain reads, the move check) reads signs,
scores, gains and committed centres, and is unchanged. The reads, `spsa
status`, `spsa history` and the result state the overlap, and the unit
stays the iteration of `G` games.

### Stopping, faults, resume

- **A staged stop** (`--stop-after-iteration S`) launches no game of
  iteration `S` or later; the run ends when iteration `S − 1` commits, as
  now, exactly on the boundary.
- **An interrupt** (and an exhausted unit budget) launches no game of an
  iteration that has not begun. Iterations already begun are launched to
  their last game and have the grace period to commit, in order; when it
  runs out, or on a second interrupt, what is uncommitted is abandoned.
  Every commit is durable when it happens, so an abandoned run keeps every
  iteration it committed, and can hold up to `L` more than at the
  interrupt.
- **The fault allowance** is judged at each commit over the committed games,
  as now. An iteration that voids the tune is journalled as the invalid
  iteration it is; games of later iterations in flight are dropped unwritten
  and their engines ended. A game that could not be scored fails the run at
  its iteration's commit, as now.
- **A resume** replays the journal and launches again from the first
  uncommitted iteration, whose arms the rule gives from the replayed
  centres.

### Sizing

Slots are refilled across iteration boundaries while the iterations ahead
of the oldest one in flight hold games to give them: `L × G` against the
slot count. On the recorded tune's spans, `L × G ≥ 2 × slots` fills them at
every shape tried (*The default*, below, which replaced this section's
first rule, `(L + 1) × G ≥ 2 × slots`: that one left a mini-match equal to
the slot count at 96–98%). `spsa plan` and the dry run state `L + 1`,
`L × G` and the smallest overlap that reaches twice the slots, in place of
the wave shape, which describes `L = 0`. The wall-time estimate at an
overlap that fills the slots is games × seconds over slots.

## Why

### Against a per-pair update applied as it arrives

- **It is the same staleness.** What a result is stale by is the games in
  flight when its arms were set, about the slot count, in both designs: one
  iteration of 30 games at `L = 1`, or seven or eight two-game units.
- **It buys no slot time.** Idle slots come from what may be launched, not
  from the order updates are applied. At a fixed lag with room in flight,
  no slot waits (the replay below).
- **It costs the record.** Applied in arrival order, the centre under a
  pair's arms depends on the clock: the journal must carry an application
  order and a centre version per pair, a resume cannot rebuild a tune from
  results alone, and the iteration that `spsa read`, `spsa status`,
  `--stop-after-iteration`, the reference reader and the projects' own
  rules count in is gone. A project that wants a perturbation per pair
  gets it from `--games-per-iteration 2` with an overlap, in the same
  record. In the study a two-game unit over the same games ended where the
  30-game one did (−0.12 ± 0.19 Elo), as its arithmetic says: the update is
  per game result.

### Against the newest centre available

Taking the newest committed centre when an iteration's first game is
launched is the least stale choice, and in steady state it is the same
choice: on the recorded spans 99.9% of iterations start while the one before
is uncommitted, so their newest centre is `θ[k − 1]`. What differs is the
first iteration after a start or a resume, and any iteration a slow host
happens to let commit first. For those few it makes the tune depend on
timing and on where it was stopped. The fixed rule gives the same arms
every time; its price is one iteration after each resume probed `L` updates
back when it need not have been.

### Why the lag costs nothing measurable

- **Measured on a real tune.** In a recorded synchronous tune (Rarog's
  RAR-S149: 159 knobs, 6,000 iterations of 30 games planned, `r_end`
  0.00155, `3+0.03`, 15 slots, CLI 0.5.0, 1,529 iterations and 45,870 games
  played) one update moved every centre by `r[k] × |D[k]|` of its own
  perturbation: mean 0.67%, 95th percentile 1.6%, largest 3.1%. At `L = 1`
  the arms stand that far from where the update lands.
- **Why.** For a lag `τ` the iteration contracts the error as the root of
  `z^(τ+1) − z^τ + aλ = 0` does, against `1 − aλ` without one; the two
  differ in the second order of `aλτ`, the share of the error one update
  removes, and a tune that takes thousands of iterations has `aλ` in the
  thousandths.
- **The zero-game study** (`tools/spsa_overlap_study.py`; the kernel above
  on a model objective, every rule seeing the same surface, signs and
  random numbers; Elo left below the optimum at the end, lag less
  synchronous, mean ± standard error over seeds):

  | Surface | Seed-to-seed SD | Lag 1 | Lag 2 | Lag 4 |
  |---|---|---|---|---|
  | The recorded tune's 159 knobs and schedule, 64 seeds | 2.26 | −0.000 ± 0.006 | −0.008 ± 0.006 | −0.011 ± 0.007 |
  | The same, neighbouring knobs coupled at 0.5 | 2.02 | +0.002 ± 0.005 | +0.004 ± 0.006 | −0.007 ± 0.006 |
  | The same, starting 150 Elo below | 3.33 | −0.010 ± 0.013 | −0.001 ± 0.014 | −0.023 ± 0.015 |
  | 80 generated knobs, 128 seeds | 2.23 | −0.001 ± 0.004 | −0.004 ± 0.004 | −0.005 ± 0.004 |
  | The same, coupled at 0.5 | 1.82 | −0.006 ± 0.004 | −0.008 ± 0.004 | −0.014 ± 0.004 |

  No row shows a cost. The largest figure, −0.014, is a hundredth of the
  spread between seeds, and in the tune's favour. A lag begins to cost only
  where the gain has already destroyed the tune: at 30 times the gain the
  synchronous tune ends 114 Elo below, worse than it started, and lag 8
  adds 1.0 ± 0.35; at 100 times, lag 4 adds 3.6 ± 1.3.

  This is item (ad)'s first requirement. It is evidence about the
  arithmetic, on a model. Item (ad)'s second, the recovery tune in both
  modes gated by `sprt --apply`, is real games; it was owed before the
  default might change, and is now run after it (*The default*).

### What it is worth

`tools/spsa_slot_fill.py` on the same recorded tune. Measured: 4,726 games
an hour, slot fill 79.3%, an iteration 22.9 s, no gap between iterations;
RAR-M88 measured 4,864 and 78–80% on the same shape. The recorded spans
laid out again in schedule order under each rule (the synchronous row
reproduces the measurement: 9.705 h against 9.706):

| Rule | Games an hour | Slot fill | Against synchronous |
|---|---|---|---|
| Synchronous | 4,726 | 0.793 | 1.000 |
| Overlap 1 | 5,957 | 1.000 | 1.260 |
| Overlap 2, 4, or no rule at all | 5,957 | 1.000 | 1.260 |

A replay keeps each game's span, so it leaves out what a real run adds at
each launch; the matches on the same slots filled 98.2–98.4% (RAR-M88).
The step's check, above 95% and at least 1.15 times, has room.

Slot fill at other shapes, the same spans:

| Games an iteration × slots | L=0 | L=1 | L=2 | L=4 | L=8 | L=16 |
|---|---|---|---|---|---|---|
| 30 × 15 | 0.793 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 |
| 32 × 14 | 0.778 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 |
| 16 × 15 | 0.657 | 0.989 | 1.000 | 1.000 | 1.000 | 1.000 |
| 8 × 15 | 0.404 | 0.779 | 0.978 | 1.000 | 1.000 | 1.000 |
| 2 × 15 | 0.118 | 0.232 | 0.342 | 0.556 | 0.932 | 1.000 |
| 30 × 30 | 0.670 | 0.976 | 1.000 | 1.000 | 1.000 | 1.000 |
| 32 × 60 | 0.355 | 0.698 | 0.942 | 0.999 | 0.999 | 0.999 |

One iteration of overlap is enough when a mini-match is at least the slot
count; a smaller one needs more, which is why the overlap is a number and
not a switch.

## What stays as it is

- The synchronous tune, bit for bit, at `--overlap 0`, the default.
- The schedule artifact and its schema, the sign stream, the gain schedule,
  game numbering, openings, the pair as the scoring unit, the mini-match as
  the commit unit, the fault allowance, the estimator and `sprt --apply`.
- One slot, one game: the slot pool and the kept engines are per game, and
  a slot's engines are sent only the options that changed, whichever
  iteration its next game belongs to.
- 10.9p (two games per physical core) stays deferred; unbounded
  asynchronous SPSA is declined above rather than deferred.

## Verification

Owed by the implementation, beyond the repository's suite:

1. **Synchronous identity.** No existing test or golden file changes. A
   synchronous tune's run directory from the new build equals one from
   `master` at `0cba703` in every artifact but its clock and slot times,
   its configuration hash included. A run directory written by 0.5.0
   replays, and resumes wherever `master` resumes it.
2. **The rule.** For any completion order, an overlapped tune commits the
   centres of the recurrence in *Definitions*, computed apart; at most
   `L + 1` iterations are in flight; games are launched in number order;
   each iteration reaches the journal whole, in order, once.
3. **Stop and resume.** A staged stop lands on its boundary; an overlapped
   tune stopped and resumed, by a staged stop, by an interrupt, by the end
   of the grace period, and by a kill, finishes as the uninterrupted one;
   an abandoned run holds whole committed iterations only.
4. **Faults.** A void tune writes its invalid iteration and nothing of the
   iterations in flight behind it, and leaves no engine process.
5. **The reads.** Clamp figures on `θ[b(k)]`; a journal whose
   `center_updates` disagrees with the rule is refused.

Owed on a real machine, maintainer-run, before the step closes:

6. **The check.** Under RAR-M88's conditions (15 slots, `3+0.03`, 30 games
   an iteration, 510 games, an idle host), `--overlap 1` against
   synchronous, alternated, two runs each: slot fill above 95% and at least
   1.15 times the synchronous games an hour, both from
   `tools/spsa_slot_fill.py`; no fault, no time loss. Rarog's prepared tune
   (its `e17fit` binary, surface, book and run file) is the bench; its run
   directories are never written to, and every run goes to a new directory
   outside that repository.
7. **A real journal.** On a copy of a recorded 0.5.0 tune, the new build's
   `spsa history --csv` equals the 0.5.0 build's byte for byte, and its
   `spsa read --json` agrees.

## Results (2026-12-15)

The implementation is commits `52854dd` to `3625b5b` on
`spsa-without-barrier`. Items 1 to 5 are in the suite (PLAN, step 4,
*Implementation evidence*). The review repeated them from outside the code
and ran items 6 and 7.

- **The arms, from outside.** A scripted UCI engine that logs every option
  value it is sent, and whose results depend only on those values, played
  tunes of 240 games on 4 slots at overlap 0, 1, 2 and 5. Every game's two
  engines had been sent exactly the rounded arms on `θ[b(k)]`, with the
  centres taken from `spsa history`. Where the newest centre would give
  other arms (13, 31 and 35 iterations of 40) no game had them. Every
  update's size equals `c r |D|`, with `D` recounted from the journal, to
  1e-13.
- **A hard kill.** Three kills of the process in one tune, at overlap 1 and
  at overlap 2, each resumed: the finished tune's centres and scores equal
  the uninterrupted tune's, the journal holds 240 games in order, once
  each, and no engine process is left.
- **Synchronous identity.** The same synchronous tune from this build and
  from `master` at `0cba703`: the configuration hash, the resolved
  configuration, the result, the tuned options and the schedule are
  byte-identical; the journal and the PGN differ only in clock and slot
  fields, as two runs of `master` do. A run stopped by `master` and resumed
  by this build ends as `master`'s uninterrupted one.
- **Abandoning.** With Ethereal 14.40, eight slots and overlap 3, a stop
  whose grace period is one second returned 1.05 s after it was asked, up
  to sixteen engine processes searching at the time, and left none.
- **Item 7, a real journal.** On a copy of Rarog's RAR-S149 run directory
  (CLI 0.5.0, 1,529 iterations, 159 knobs, 45,870 games), `spsa history
  --csv` from this build equals the 0.5.0 build's byte for byte; `spsa
  status`, `spsa read` and `spsa history` equal `master`'s, text and JSON;
  the read's integrity line finds the checkpoint's centres exactly; no file
  of the copy changed. A 0.5.0 run directory from an EPD book does not
  resume under `master` or under this build, which resolve the same
  configuration: `openings.move_counters`, added with the book's move
  counters, is the one difference from 0.5.0's, and the changelog says so.
  The continuation of two copies of that tune, offered here before, is
  therefore not possible and is withdrawn.
- **Item 6, the check.** Rarog's `e17fit` tune binary, surface, book and run
  file, read in place; 15 slots, `3+0.03`, margin 20 ms, 30 games an
  iteration, 17 iterations, seed 1530; the release build; four runs
  alternated, each in a new directory outside that repository; the host idle
  but for the desktop application this session ran in (0 to 22% of one
  processor's time in bursts). Figures from `tools/spsa_slot_fill.py`,
  first game's start to last game's end:

  | Run | Overlap | Games an hour | Slot fill | Whole process, s |
  |---|---|---|---|---|
  | 1 | 0 | 4,502 | 0.790 | 408.4 |
  | 2 | 1 | 5,601 | 0.970 | 328.3 |
  | 3 | 0 | 4,679 | 0.807 | 393.0 |
  | 4 | 1 | 5,749 | 0.983 | 319.9 |

  Overlap 1 over the synchronous run before it: 1.244 and 1.229. No fault
  and no time loss in 2,040 games. Slot fill is above 95% in both overlapped
  runs. Against RAR-M88's 4,864 games an hour, measured on another tune
  binary, the two read 1.152 and 1.182 by game spans; by a stopwatch round
  the whole process, as RAR-M88 timed it, 1.150 and 1.180 (5,592 and 5,739
  against 5,594), so the first run sits on that line and the second clears
  it. The like-for-like reading is the alternated one, and it is the 1.24
  RAR-M88 said was available.

## The default (2026-12-15)

**A new tune overlaps by default, at the smallest overlap that keeps its
slots full** (requests step 17). Two decisions of the maintainer, on the day
the step closed.

**An overlap is the default,** taken before item (ad)'s recovery tune and
not after it as this document and the Phase 10 record required.

- *For it.* The lag's cost is nil in the argument, in the study and in the
  update sizes of a recorded tune; the mechanism is verified from outside
  the code; the gain is a quarter more games an hour on every tune; and
  `--overlap 0` is one flag away.
- *What it accepts.* The evidence about the fit is an argument and a model.
  A tune that ends a fraction of an Elo worse would not come back as a
  report, so "fix it when reported" covers operation, not fit.
- *What is still run.* The recovery tune at the default overlap against the
  recorded synchronous one (Phase 10 qualification, section 4: 56 Elo
  detuned, 1,500 iterations, the gate at +57.7 ± 22.4), and the engine
  projects' first overlapped tunes, read by their own readers. It can show a
  gross failure, not rank two healthy tunes: a coordinate's floor at these
  lengths is several Elo and the study's largest difference is a hundredth
  of one. A cost found there returns the default to 0.
- *What it found* (Rarog, RAR-M98, 2026-12-16, on `master` at `566cca9`).
  The recovery tune at the default overlap, 1 for 30 games on 15 slots,
  1,500 iterations, seed 47: no fault, time loss, rail or clamp, every game
  on the centre `max(0, k − 1)` updates old, slot fill 0.9998, 6,154 games
  an hour against 4,913 (1.25×). Its gate, `sprt --apply`, nElo [0, 10],
  accepted H1 at 289 pairs, +45.9 ± 18.8 Elo, beside the synchronous run's
  +57.7 ± 22.4 at 252 pairs: no gross failure, and the two cannot be
  ranked, as foreseen. The default stands. A slot check at 8 games an
  iteration, the default overlap 4, filled 0.995 of the slots
  (PLAN step 9).

**The default follows the tune's shape:** `L = max(1, ⌈2 × slots / G⌉)`, the
smallest overlap, at least 1, whose `L × G` games ahead of the oldest
iteration in flight are at least twice the slots.

- *Why not a fixed 1.* A user wants one of two things, the synchronous tune
  or full slots. A fixed 1 gives full slots only when a mini-match is at
  least the slot count, and 78% at 8 games on 15 slots.
- *Why this rule.* The recorded tune's spans replayed at 100 shapes, 2 to 64
  games an iteration on 4 to 128 slots:

  | Rule | Worst slot fill | Shapes under 99% | 30 × 15 | 32 × 32 |
  |---|---|---|---|---|
  | `(L + 1) × G ≥ 2 × slots` (*Sizing*'s first rule) | 0.962 | 7 | 1 | 1 |
  | `L × G ≥ 2 × slots` | 0.997 | 0 | 1 | 2 |
  | `(L + 1) × G ≥ 3 × slots` | 0.998 | 0 | 1 | 2 |

  The first, this document's sizing rule until this decision, leaves a mini-match
  equal to the slot count at 96–98%. The second fills as the third does
  with less lag at small mini-matches, and is the rule. The overlap shape
  that `spsa plan` and the dry run report is stated on it: the games ahead,
  `L × G`, against twice the slots.
- *The lag it can choose.* The rule's lag is about twice the slots in
  games, whatever the mini-match. The study on the recorded tune's
  schedule, 64 seeds, lag less synchronous: lag 8, −0.015 ± 0.007 Elo; lag
  16, −0.025 ± 0.007; lag 32, −0.029 ± 0.009; no cost at any.
- *The objection dropped.* That the same command becomes a different tune
  on a machine with other slots was first held against a default that
  follows the slot count. It does not hold: the concurrency is already part
  of a run's resolved configuration, and real games do not repeat across
  machines whatever the overlap. What keeps a run determinate is that the
  number is resolved once, when the run starts, recorded as
  `settings.overlap`, and never chosen again: a resume uses the stored
  number, and a later version that chose otherwise would not change a run
  already begun.

A run directory keeps the tune it was started as: one with no overlap
recorded is synchronous and resumes synchronous.
