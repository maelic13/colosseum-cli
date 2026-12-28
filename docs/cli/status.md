# Run records and status

Every long-running workflow creates `run-record.json` immediately after its run
directory is initialized. It is the official status source and contains:

- run-record schema, statistics-contract and CLI product versions, with the
  commit the CLI was built from (`product_revision`) and whether its sources
  differed from it (`product_dirty`); a resume by a different build adds a
  `build-changed` anomaly naming both;
- command, exact configuration hash and lifecycle state;
- command-specific resolved evidence (for SPRT this includes model,
  hypotheses/error rates, cap, clocks, adjudication, resources, seed and
  opening policy), with the
  [options each engine was sent](engine-controls.md#options-are-checked-before-play);
- the official durably committed sample, including paired pentanomial bins and
  any unpaired games;
- the most recent progress block the run published;
- the [host load](host-load.md): the game CPUs' busy share before each
  start, and each slot's share of work outside the run over the games;
- an OS/architecture/visible-CPU and capability summary;
- structured anomalies, including invalidation, unexpected owner loss, an
  engine with [more threads than its slot has CPUs](cpu-topology.md), or an
  option sent to an engine that does not list it.

The workflow owns a recorder guard. Completing, cancelling or invalidating the
run writes the explicit terminal state. If ownership ends without one, the
guard records `aborted` and an anomaly, preserving even zero-sample attempts.

`cancelled` means the run stopped cleanly on request at a committed boundary
rather than reaching its terminal state. Its journal is synced and its
checkpoint written, its exit code is `6`, and the same run directory resumes
towards the stored horizon. It is neither a failure nor a statistical
conclusion.

`colosseum-cli status <run-dir>` is common to all workflow types. It reads
`run-record.json`, the newest valid checkpoint and the game journal after it;
it never resumes, repairs, checkpoints or changes the run. Use `--json` for the
common single-document machine output.

For an `nps --dir` read it prints the read's figures instead of a progress
block, computed from its search journal as the read computes them, with each
complete cycle, the session that ran it and the host's load during it; in
`--json` they are under `nps`.

For a run that plays games it adds one line about the journal, which is where
the games are (see [run directories](run-directories.md)):

```text
journal: 1204 games committed, 4 after the last checkpoint
```

The count is what a resume would keep. If the run was killed inside its last
sync window, a second line says how many unfinished bytes and games without
moves a resume would drop and play again; if the journal no longer matches its
checkpoint, the line says the resume would be refused, and why. In `--json` the
same facts are under `durable`: `checkpoint` holds the checkpoint's aggregates,
and `journal` holds `games`, `covered_by_checkpoint`, `after_checkpoint`,
`torn_bytes` and `games_without_moves`, or `refused` with the reason.

It ends by printing the run's most recent progress block verbatim, exactly as
the console showed it, so closing a terminal costs nothing. `run.log` keeps
every block the run ever printed; the record keeps the latest. A run that has
not published one yet says when the first is due, from the schedule it
recorded:

```text
progress: none published yet; the first block is due once 20 games have been committed in this invocation (7 committed in total so far), and no sooner than 5 s after it started
``` See the
[output contract](output.md) for what a block contains and when it is printed.

SPSA tunes additionally support `colosseum-cli spsa status <run-dir>`. That
command rebuilds the committed iterations from the verified journal and
extends the common lifecycle view with trajectory, thirds, ETA and per-knob
figures. It ends with the last committed iteration's own
trajectory — its mini-match score, the gain and perturbation scale it used and
what moved in it — which the progress blocks record but deliberately do not
print. It likewise never repairs or mutates the run.

For a tournament, `status` also rates the journal's games again and lists
every participant, with its interval or marked fixed, under the last block,
and gives them as `standings` in JSON. Text an earlier version stored with
non-ASCII symbols is printed in ASCII.

Run-record schema history:

| Version | Change |
|---:|---|
| 1 | Common identity, lifecycle, host, sample and anomalies |
| 2 | Added required command-specific `workflow` evidence so the statistical model and experimental conditions are stored in the record itself |
| 3 | Added the last-level cache domain to every engine CPU placement, the versioned game-record annotation writer, and the SPSA estimator that produced a tuned vector |
| 4 | Replaced the execution plan's `cores_per_engine` count with the slot allocation mode, so a record says whether the two engines of a game shared their cores or had their own |
| 5 | Added the run's most recent progress block, so `status` reports what the console last showed |
| 6 | Added `results`: what `match`, `sprt`, `calibrate` and `tournament` report at their end beyond their statistics (colours or standings and pairs, terminations, faults, search telemetry). A tournament's sample counts its colour pairs. A version 5 record is still read, and a resumed one is rewritten as version 6 |
