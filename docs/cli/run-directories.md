# Run directories and recovery

Every long-running CLI workflow uses a self-contained run directory. Without an
explicit path, the CLI allocates a collision-safe directory beneath
`./colosseum-runs`. A supplied `--dir` is stable: an existing directory means
resume, and its stored configuration hash must match exactly.

A changed configuration is refused, and the refusal names every field that
differs, with its stored and requested values:

```text
configuration error: run configuration mismatch in run: stored 660c73bf…, requested d67792c2…; 2 fields differ: /engine_a/options/Hash (stored absent, requested {"kind":"string","value":"32"}), /games (stored 2, requested 4); the run is refused: …
```

`--dry-run` with `--dir` says the same before anything runs. Its
`run_directory` value (also printed as a line on standard error without
`--json`) gives the `outcome`: `start` (no directory yet), `resume`,
`restart` (with `--restart`), `refused`, and for a durable `nps` read
`extend` or `report`. A `reason` says why; `status` is the stored run's
status when its configuration is this one, and `differences` lists each
changed field as a JSON Pointer with its `stored` and `requested` value. A
completed run is refused; `--restart` archives it and starts afresh.

Selecting restart never deletes or overwrites an earlier attempt. The complete
old directory is renamed to a unique adjacent `.archive-…` path before a fresh
directory is initialized. Logs are opened append-only; resume does not
truncate prior diagnostics.

The run stores canonical `resolved-config.json`, `config.sha256` and
`config-origins.json`, and `run-record.json` (see [status](status.md)).

## What a run writes while it plays

Four files carry a running `match`, `calibrate`, `sprt`, `spsa` or
`tournament run`, and each has one job (a position `suite` plays no games and
keeps its completed positions in its checkpoint; a durable `nps` read keeps
every search in `searches.jsonl` and its complete cycles in its checkpoint,
see [NPS](nps.md#a-durable-read)):

| File | Written | Holds |
|---|---|---|
| `games.jsonl` | appended, one line per game | the journal: every game's record |
| `games.pgn` | appended, one game at a time | every game's moves, for other tools |
| `checkpoint.json` | replaced every 50 units or 5 seconds, and on stop | aggregates only, and how much of the journal they cover |
| `run.log` | appended | human events: progress blocks, faults, stop and resume |

**`games.jsonl`** is the run's evidence. Each line is one JSON object: a line
version `v`, a sequence number `seq` counting from 1, the `game` record, the
position of its moves in `games.pgn` (`pgn`: `offset`, `length` and the
`sha256` of those bytes) and a `sha256` of the line itself, computed over the
line's other fields. The game record names the game (`number`, `pair_number`,
`pair_game`, `white`, `black`, the `opening`, and for a tournament its
`round`, for a tune its `iteration` and, when the tune runs with an overlap,
`center_updates`: how many updates the centre under its arms had had), its
`result`, `termination`, whether it
is `scorable`, its `fault` with the fault kind, its `sample` class (the same
class `games.pgn` carries as `ColosseumSample`: `official`, `post-terminal` or
`invalid`) and its clock accounting. A game nobody could score keeps the class
of the pair or iteration it was played in, with `scorable: false` as its mark,
so a resume rebuilds that pair or iteration whole; its PGN tag says
`unscorable`, which is what a reader of the export must know. The clock
accounting includes, per side, where its searches' time went: the largest
value each phase of a search's round trip reached in the game, in
nanoseconds — `go_write_ns` (the harness writing `go`), `to_first_info_ns`
(until the engine's first `info` arrived), `between_info_ns` (first to last
`info`), `last_info_to_bestmove_ns` (last `info` until `bestmove` arrived),
`bestmove_to_consumed_ns` (until the game task took it; not charged),
`last_info_lag_ns` (the last `info`'s arrival minus the time it reported) and
`overhead_ns` (charged time minus the engine's reported time), and on
x86-64 Windows, Linux and macOS `held_ns` (charged time minus the CPU time the engine's
process consumed: how long it was not running while its clock ran) with
`held_over_10ms` and `held_over_25ms`, how many searches were held longer
than that, `kernel_ns`, the most kernel-mode CPU one search cost the process
(in whole clock ticks on Windows, about 15.6 ms, and Linux, 10 ms; exact on
macOS), and
`page_faults`, the most page
faults it took in one search. For an engine that reports only at the end of each iteration,
`overhead_ns` also holds its own search time since that report; `held_ns`
depends on nothing the engine says. In a game played with `--ponder` it also
has `white_ponder` and `black_ponder`, each with `early_bestmoves`, how many of
that side's ponder searches sent `bestmove` before `ponderhit` or `stop`;
when there were any, `early_bestmove_plies`, the half-move each of them was
for, counted from 1 with the book moves; and `ponderhit_gaps_ns`, for each of
its `ponderhit`s in order the time from the write of its `go ponder` to its own
write ([fixed matches](match.md)). A search that answered early has no gap. Its
`phases`
say where the game's wall time went, in nanoseconds: `startup_ns` (to the
first search), `play_ns` (first search to the end of the last), `charged_ns`
(both clocks), `uncharged_play_ns` (play less charged), its parts
`between_searches_ns`, `position_write_ns` and `after_bestmove_ns`, and
`teardown_ns` (until both engines had exited); `stats` reports their
distribution. `slot` names
the CPU slot the game ran on (`index`, counting from zero) and when it held
it, in microseconds since the Unix epoch: `started_unix_us` before its
engines were started or refreshed, `ended_unix_us` after both had exited or,
when the slot keeps its engines, were ready for its next game. Two games'
spans on one slot never overlap. `outside_share_max`, when present, is the
highest share of the slot's CPU time that went to work outside the run in a
500 ms interval during the game ([host load](host-load.md)). It never holds
moves.
Nothing is ever rewritten: a game is committed by appending its line.

**`games.pgn`** is appended one game at a time and never rewritten. Its tags
and annotations are the ones described in [output](output.md). A game's moves
are written before its journal line, so a journal line always points at moves
that were written first.

**`checkpoint.json`** is small and stays the same size however long the run
is. It holds what the command's summary needs — games attempted and scored,
W/D/L, the pentanomial counts and faults; for an SPRT the official pair count
and the post-terminal count; for a tune the completed iterations, the current
centre vector and the last iteration; for a tournament the attempted, scored
and faulted games — and `journal`: the byte `offset` of the journal it covers,
the `sha256` of those bytes, the number of `records` in them, and the
`pgn_offset` where `games.pgn` ended at the same moment. It is an atomic JSON
envelope with its schema version, payload and payload checksum, kept in two
generations: `checkpoint.json` is the current one and
`checkpoint.previous.json` the one before. If the current file is missing,
torn or fails its checksum, the previous generation is used. If neither
validates, resume fails rather than inventing state.

**`run.log`** is an append-only JSON-lines stream of what a person wants to
read: the progress blocks as printed, each fault with the game it ended, each
game with an early bestmove as an `early-bestmove` event with both sides'
counts, and the stop, resume and finish of the run. A clean stop is a `stopped` event with
the units completed and the exit code; a resume is a `resumed` event with the
units completed and still to play. It does not repeat games; the journal has
them.

When the run finishes, `result.json` holds the final structured report,
`results.txt` the run's results as text — a two-engine run's paired Elo, nElo
and pentanomial, each engine's games by colour, how the games ended, the
faults, each engine's pondering and its search, or a tournament's standings and
pairs — which the console report names rather than prints, and
`failed-games/` keeps a forensic of every abnormal game: the round-trip stamps
of each side's last five searches — when `go` was written, when the first and
last `info` arrived with the time the engine reported, when `bestmove` arrived
and when the game task took it, the overhead, the deadline and, on a clock with
periods, the `movestogo` it was sent — then the UCI
traffic and stderr. When a search misses its deadline the harness waits up to
one more second, only to time its `bestmove`; the forensic marks that late
answer with `!`, or prints `never`.

### Durability

Appends are not synced one by one. The journal, `games.pgn` and `run.log` are
synced together every 50 games or every second, whichever comes first, and at
every checkpoint and every stop. **A hard kill — a power cut, a killed
process, a crashed host — loses at most the games of that last window.** A
resume does not have those games and plays them again; nothing else is lost,
and nothing already synced changes.

All of this writing happens off the thread that drives games, so a slow disk
delays the files, never an engine's clock. The writer may fall a bounded
number of writes behind; past that, the game whose result is being committed
waits for the disk, and it waits without holding up the others, so no other
game's clock is read late on its account. If a write fails, the writer writes
nothing more and the run stops at its next commit; its final `run-record.json`
is then written directly, so a run that ended never reads `running`, and it
carries a `writer-failed` anomaly naming the failure.

### Resume

A resume loads the newest valid checkpoint and verifies the journal up to the
offset it names against the hash it recorded. It then reads the lines after
that offset one by one, each against its own checksum:

- an unfinished or unverifiable **last** line is a write the kill interrupted.
  It is dropped and its game is played again;
- a journal line whose moves are not in `games.pgn` with the hash the line
  recorded belongs to the unsynced window. It and everything after it are
  dropped and played again;
- anything in `games.pgn` after the last kept game is cut off.

The resume says on standard error what it dropped. What it keeps is replayed
from the journal: the SPRT official prefix and a tune's iteration boundaries
are recomputed from the kept games, never taken from memory or from the
checkpoint. A resumed run appends after the kept bytes and changes none of
them.

**A journal that does not match its checkpoint is refused, not repaired.** A
hash mismatch inside the covered bytes, a damaged line followed by a valid
one, or a `games.pgn` shorter than the checkpoint says was synced means the
directory changed after the checkpoint was written; the resume stops and says
so, and leaves the directory as it found it. A run directory written by an
earlier version, without a journal, is refused with an explanation: run the
same command with `--restart`, which archives the old directory and starts
afresh.

A resumed match schedules only the game numbers absent from the journal and
keeps deterministic report order. SPRT journals complete official and
post-terminal pairs with their class; only the official prefix enters
statistics, and a run that already reached its terminal state cannot be
extended.

A game the harness abandoned on an infrastructure fault — an engine that never
spawned, a processor-affinity call the operating system refused — is still
journalled and written to `games.pgn`, because the abandoned game is the
evidence for the abort. It is marked `ColosseumSample "unscorable"` and no
statistic counts it; see [statistics replay](stats.md).

Completed SPSA runs additionally write the verified schedule and three views of
the frozen final-window vector: `tuned-options.txt`, `tuned-options.json` and
`tuned-options.toml`. The main `result.json` retains the source launch, tune
conditions, schedule/version metadata, original values, floating means and
rounded tuned values so it can feed `sprt --apply` without editing. Each
iteration appears in it as a summary — the centres after it, the pair score,
the faults, and `games`, the first and last game numbers of its lines in
`games.jsonl` — and never as its games: a tune of thousands of iterations
writes a result of a few megabytes, and a running tune holds only the
iterations it is playing. The arms an iteration played follow from the stored
schedule and the centres they stood on: the centres before it, or with an
overlap `L` the centres `L` updates further back, which its games'
`center_updates` name. An overlapped tune's `settings` carry its `overlap`;
a synchronous tune's never mention one. The document carries its own
`schema_version`: 4 adds a warning per knob whose arms were clamped at a range
end to `tune_audit`; 3 dropped each iteration's arm vectors; 1 carried every
game.

## Stopping a run

Interrupting a long run is a supported operation. Press Ctrl-C once and the run
stops launching new work, gives the games already in flight up to
`--stop-grace-secs` seconds (30 by default) to finish on their own, writes its
checkpoint, records itself `cancelled` and exits with code `6`. Press Ctrl-C
again and the games in flight are abandoned immediately instead of waiting.

Either way the run is recoverable, and every command stops the same way:
`match`, `sprt`, `calibrate`, `spsa`, `tournament run` and `suite` share one
cancellation path rather than each inventing its own. A stop syncs the journal
and writes the checkpoint, so every committed game is kept; work that had not
been committed is simply replayed when you resume the same `--dir`.

For SPSA the unit in flight is the whole mini-match: an iteration counts only
when all its games are played. After one Ctrl-C the tune plays the rest of the
current mini-match, and commits the iteration if it ends within the grace
period. Otherwise, or on a second Ctrl-C, the mini-match is abandoned, none of
its games are kept, and a resume plays it again from its start. If your
mini-matches take longer than 30 seconds, a longer `--stop-grace-secs` lets the
last one count. A tune run with `--overlap` may have several iterations
begun: no new one starts, each begun one is played to its last game, and they
commit in order for as long as the grace period lasts.

The grace period is one bounded period, measured from the interrupt rather
than from each game that finishes inside it, so a busy run with several slots
still stops when the period is up.

A cancelled run is not a failure and not a statistical conclusion. An SPRT that
stopped before reaching a boundary or its cap reports `cancelled` rather than
`inconclusive`, because it never sampled far enough to say anything; a
calibration that stopped short of its fixed sample reports that instead of
classifying a partial interval. `spsa --stop-after-iteration N` asks for the
same clean stop at a planned point rather than at an interrupt.
