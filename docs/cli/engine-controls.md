# Engine controls

Colosseum CLI consumes ordinary UCI executables. An executable path is the only
required engine input. Commands that launch an engine share these optional
controls:

| Control | Meaning |
|---|---|
| `--label NAME` | Display label only; never replaces UCI identity |
| `--engine-arg VALUE` | Process argument; repeat it and use `--engine-arg=--flag` for values beginning with `-` |
| `--cwd PATH` | Engine process working directory |
| `--env KEY=VALUE` | Environment override; repeat for multiple variables |
| `--option NAME=VALUE` | Arbitrary UCI option value; repeat for multiple options |
| `--button NAME` | Trigger a UCI button option |
| `--cores LIST` | Allocated logical CPUs, such as `0,2-4,7`; Windows processor groups use `GROUP:CPU`, such as `0:0-3,1:0-3` |

## Options are checked before play

`match`, `sprt`, `calibrate`, `spsa` and `tournament run` start each engine
that is given an option once before the first game, read the options it lists
after `uci`, and compare. `--dry-run` does the same. The command is refused
with exit code `2`, before a run directory is created, when

- the engine lists no option of that name; the name must match the engine's own
  spelling, upper and lower case included;
- a spin value is not a whole number or is outside the engine's minimum and
  maximum, a check value is neither `true` nor `false`, or a combo value is not
  one the engine lists;
- a button is given a value, or `--button` names an option that is not a button.

```text
configuration error: engine 2 (Baseline): the engine has no UCI option "SoftNodeLimit"
```

An engine that does not start or does not answer `uci` within 30 seconds cannot
be checked, and the command ends with exit code `3`. An engine that is given no
option is not started for this.

`run-record.json` keeps the outcome under `workflow.engine_options`, one entry
per engine in the command's order, and `--dry-run --json` shows it as
`engine_options`. Each option has its `name`, `value` (`null` for a button) and
`status`:

| Status | Meaning |
|---|---|
| `accepted` | The engine lists the option and allows the value |
| `unsupported` | It does not; sent because of `--allow-unsupported-options`, with the `problem` |
| `unchecked` | Not compared: `Ponder`, set by `--ponder`, when the engine was not asked or does not list it, or, under the flag, any option of an engine that could not be asked |

UCI has no reply to `setoption`, so `accepted` does not show that the engine
used the value. The values an SPSA tune varies are checked against the engine
separately and are in its schedule and journal, not here.

`--allow-unsupported-options` sends the options regardless, for an engine that
takes an option it does not list. It is off by default. The run then warns of
each such option on standard error, and the run record keeps the flag and an
`unsupported-option-sent` anomaly for each. The flag does not change the
configuration hash, so a run begun by an older version with such an option
resumes when it is added.

## Names and CPUs

UCI option names are preserved exactly. An unqualified CPU belongs to
group zero. Duplicate names and duplicate, malformed or descending CPU
allocations are errors. No engine manifest, compiler metadata,
build command or custom engine feature is read or required.

For `match`, controls are independent per side and use the corresponding
`--a-…` or `--b-…` spelling; see [fixed matches](match.md).

## Inspection and compliance

`colosseum-cli engine inspect <EXECUTABLE>` performs the normal `uci`/`isready`
handshake and prints the engine-reported name, author and complete advertised
option schema.

`colosseum-cli engine check <EXECUTABLE>` reports PASS, FAIL or SKIP separately
for handshake, readiness, requested-value/schema validation, option acceptance,
a bounded legal search, `stop`, `ucinewgame` and shutdown. “Option acceptance”
means only that `setoption` caused no protocol/process failure and a subsequent
`isready` completed. UCI defines no option read-back, so Colosseum does not call
this a round trip or claim that the engine used the value internally. The
command exits nonzero if any requirement does not pass.
