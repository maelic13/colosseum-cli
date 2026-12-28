# Colosseum CLI 0.7.1 record: request 40

The requests plan's step 40, finished and published as CLI 0.7.1
(2026-12-28), moved here from [`PLAN.md`](../../PLAN.md) §S8 when the release
was prepared.

## Steps

- **40 Refuse an option the engine does not have — `I2`, DONE 2026-12-28.** A
  request on 0.7.0: `tournament run --option SoftNodeLimit=8000`, for an engine
  without that option, exited 0 in the dry run and in play, and neither the
  output nor the run record said so, so training data was labelled under other
  conditions than asked for. **Exit:** every game-playing command refuses an
  option its engine does not list, or a value outside the listed type and range,
  before play and in the dry run; the run record names the options of each
  engine; a flag, off by default and recorded, restores the old behaviour.

  **Settled.** Names compare exactly, as in `nps`, `suite` and `engine check`,
  because an engine may compare them by case; the refusal gives the engine's
  spelling. Only an engine that is given an option is started, with the games'
  30 s handshake limit, and an engine slow to quit is not refused. `Ponder`,
  which `--ponder` sets, is recorded but never refused, because engines ponder
  without listing it. The flag is in the run record and not in the
  configuration: what is sent is the same, so an interrupted 0.7.0 run resumes
  with it. The record's schema version stays, as only a field is added. `nps`
  and `suite` already refuse an unknown name when they start and are unchanged.

  **Done.** `composition/engine_options.rs`, called by `match`, `sprt`,
  `calibrate`, `spsa` and `tournament run`; the rule for one option is
  `check_requested_option` (`model.rs`), whose value check `engine check`
  shares. Reproduced on 0.7.0 first: exit 0 twice and two games played; now
  exit 2 twice and no run directory. Tests: names, types and ranges
  (`model.rs`); each command and a fixed-node gauntlet refused in the dry run
  and in play, recorded when accepted, and sent, warned of and recorded under
  the flag (`tests/cli/engine_options.rs`). The golden runs gain only
  `engine_options`; four golden dry runs now name a real engine, because
  theirs has options. On 24 of the maintainer's engines, the 22 that `engine
  inspect` could read had every option line parsed and every default inside its
  own range. A run stopped under 0.7.0 resumed and finished with the flag. What
  an engine receives in a game is unchanged.
