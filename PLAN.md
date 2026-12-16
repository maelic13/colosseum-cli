# Colosseum CLI — requests plan

`colosseum-cli` is a headless, cross-platform harness for
**developing** chess engines on one machine: SPRT gates, SPSA tuning, fixed matches, tournaments,
speed measurement, position suites, and the run-record machinery that makes
those numbers trustworthy. Its only contract with an engine is a UCI
executable: no repository manifest, custom build command or non-standard
benchmark command is required.

It answers *"is this build stronger than that build, and can I believe the
answer?"* — a question with harsh requirements: reproducibility, explicit
CPU placement, byte-level identification of inputs, durable long runs, and
results that mean the same thing next month.

**It is a general tool.** The engines used to validate it are not its
specification. It measures and reports, and a project reads the figures
against its own thresholds (S3, *Numbers, not verdicts*). Where a policy
could reasonably differ between projects, the tool ships a default with a
stated reason and lets the user change it.

**It is deliberately local.** Distributed workers, source checkout, compilation
and result coordination belong to systems such as testing farms. The CLI owns
the generic mechanics of a trustworthy experiment on one host; the engine
project owns its source, build, correctness and experiment policy.

**This is the requests plan.** It holds the CLI's specification (S3–S7) and
the numbered steps the CLI takes from requests (S8): the engine projects',
and the maintainer's own. The desktop application's programme — what the
CLI would need to serve it — is a separate plan,
[`PLAN_GUI.md`](PLAN_GUI.md), under revision, with its board in
[`GUIDE_GUI.md`](GUIDE_GUI.md); nothing here waits for it.

**Document audiences.** This file and [`GUIDE.md`](GUIDE.md) are the
maintainer-facing pair: specifications, success criteria, evidence, forward
plan. `README.md` is user-facing and introduces the CLI. The **user documentation**
(placement decided in Phase 9) is also user-facing and carries CLI detail:
command reference, worked examples, and how to trust a result. Neither
user-facing surface may carry step numbers, internal naming or method
argumentation.

---

## S1. Implemented state

**Published: CLI 0.1.0 (2026-09-22) to 0.5.0 (2026-10-29)**, tagged
`v0.1.0`–`v0.5.0` (re-tagged from `cli-v` at the split). Phases 0–9 built
and accepted the CLI; Phase 10 applied the first-release corrections a
maintainer review found cheaper before anyone depended on published defaults
([record](docs/architecture/phase-10-record.md)). The engine projects'
requests followed as 12.1–12.11 under the old numbering
([record](docs/architecture/requests-record.md)): 12.1–12.4 shipped as CLI
0.2.0, CLI 0.3.0–0.5.0 followed from adoption, and 12.5–12.11 are on
`master` with S8's step 1, toward CLI 0.6.0 (step 9). Since the split (2026-11-14,
[ADR-0011](docs/architecture/adr/0011-desktop-application-as-separate-cli-client.md),
[ADR-0012](docs/architecture/adr/0012-names-and-repositories-after-the-split.md))
this repository is the CLI alone; the desktop application is
[`maelic13/colosseum`](https://github.com/maelic13/colosseum). This document
remains the binding design record and maintenance specification.

**Colosseum is the identity of both products** (ADR-0012): the desktop
product and executable are **Colosseum** / `colosseum`; the CLI product,
Cargo package and executable are **Colosseum CLI** / `colosseum-cli`.
Shared packages keep their `colosseum-*` names.

The workspace today: `colosseum-core` (domain and statistics),
`colosseum-application` (use cases and ports), `colosseum-uci` (protocol and
process management), `colosseum-engine` (the one-game runner, PGN, openings,
incident forensics, OS topology and affinity adapters) and `colosseum-cli`
(the composition root with its match, SPRT, SPSA and tournament drivers).
The egui desktop application, its scheduler and its SQLite store left in
2026-09 and now live only in the desktop repository's `legacy/`. The
required suite is hermetic and runs on Windows, Linux and macOS in debug
and optimized profiles.

Validation engines: two independently developed UCI engines, in different
languages and build systems. Any two UCI engines would serve; nothing in the
design depends on which.

---

## S2. Why this lives in this repository

A separate Python project was proposed first and **rejected after looking at
the code**. That analysis assumed the game-playing layer would be built from
scratch; it would not be. Recorded so the decision is not re-litigated:

| Already in Colosseum | Would have been rebuilt in Python |
|---|---|
| SPRT (LLR, bounds, H0/H1) + tests, `core/stats.rs` | ~200 lines + validation |
| Elo ± error, LOS, Ordo-style joint ML ratings | ~400 lines |
| UCI handshake, option auto-detect, quirky-engine option mapping | ~1,100 lines, and the quirks are only learned by running old engines |
| Tournament scheduler, pairing, parallel games | ~1,000 lines |
| Adjudication (draw/resign/max-moves) | ~150 lines |
| Books EPD **and** PGN, seeded random, both colours per opening | ~200 lines |
| TCs: movetime, sudden death, base+inc, fixed nodes, fixed depth | ~200 lines |
| PGN/CSV export, **resume after crash**, incident reports | ~1,500 lines |
| **Windows + Linux + macOS builds and a release pipeline, incl. arm64** | the entire original motivation |

Three further points that only became clear from the source:

- **Distribution flips to Rust.** A single static binary with no runtime and no
  package manager is a better deliverable than a `pip install`, and better again
  for a tool intended to be picked up by strangers.
- **The statistics are not a scipy-scale problem.** LLR, pentanomial variance,
  normalized Elo and bootstrap CIs are a few hundred lines of arithmetic.
  `stats.rs` already hand-rolls `erf`/`normal_cdf`.
- **The per-iteration process tax disappears structurally.** A common SPSA
  arrangement relaunches the match runner once per iteration; measured on the
  reference setup that is ~4 s of fixed overhead against ~0.77 s/game — ~14% of
  a 40-hour tune — most of it re-parsing a 167 MB / 2.6M-position opening book
  *to use 16 openings*. A long-lived driver loads the book once, so the cost is
  not optimised: it does not exist. (Per-*game* engine spawn was kept at
  first — 17–350 ms against ~34 s games, for crash isolation and per-game
  forensics; Phase 10 and CLI 0.3.0 made per-slot processes the default after
  short games paid that spawn inside their search. See `CLAUDE.md`.)

### The one real cost, accepted with mitigation

**Runner independence is lost** for anyone who uses this tool for both their
gates and their tournaments. Independent implementations catch each other's
bugs; one implementation cannot. Mitigation is the Phase 8 parity gate against
**two** external runners, and the standing recommendation that users keep a
second runner available for periodic cross-checks.

---

## S3. Policy model — enforced, default, recommended

The harness must not impose one project's methodology on its users, and must
still let a project run its own way in one flag. Every rule below is therefore
tagged with **how strongly the tool holds it**.

**Numbers, not verdicts (2026-11-20).** Where a judgement rests on a
threshold a project chooses — whether a tune still has gradient, whether a
knob is pushing at a bound, whether a host was too busy, how well a won
position was converted — the CLI reports the figures and their definitions,
and the project applies its own threshold. The CLI keeps a verdict only
where it is a general test whose design the user states (an SPRT, a fixed-N
interval) or where it validates the CLI's own measurement (`calibrate`, the
`nps` self-pair); a rule on whether a run's evidence is valid (the fault
allowance, the pair cap, book reuse) is a Tier B default. A request for a
project's threshold or verdict is refused, and the figures it needs are
offered instead.

### Tier A — Enforced. The tool refuses to proceed.

Reserved for cases where continuing produces a **silently wrong number**. This
list is deliberately short, and additions need a stated failure mode.

- **A1. A requested capability that cannot be delivered is an error**, never a
  silent degradation. If CPU placement is requested and cannot be applied, the
  run fails. Explicitly disabling it is always allowed and is recorded.
- **A2. Degenerate statistics return a typed error, never `NaN`/`Inf`.**
- **A3. Every run writes a run record** (S5.8), including aborted runs.
- **A4. A resume never silently restarts, and never pools mismatched runs**
  (S5.11).
- **A5. Derived schedule constants are asserted against the file they were
  written to, before the first game is played** (S5.5).
- **A6. The statistical model in force is printed in every result block and
  stored in every run record.** `elo0=0 elo1=3` means materially different
  things under normalized and logistic models; the number alone is ambiguous.
- **A7. Statistical conclusions never claim more than their design supports.**
  Fixed-N results report their interval and achieved resolution; equivalence
  requires interval containment. SPRT results report their hypotheses, error
  rates, LLR, bounds and terminal sample. A capped SPRT is inconclusive.
- **A8. Every sequential run has a finite pair cap**, supplied explicitly or by
  a documented default. Reaching it is an inconclusive result, never an
  implicit H0.
- **A9. The clock accounting model is explicit, versioned and recorded**
  (S5.4a). Two harnesses that charge time differently produce different Elo for
  the same engines and neither is wrong; the number is only interpretable
  alongside the model that produced it.
- **A10. One master seed governs every random choice**, and the run record
  carries it (S5.0). A run that cannot be reproduced from its own record is not
  a measurement.

### Tier B — Defaults. Shipped with a reason, changeable by anyone.

The tool ships opinionated defaults so the common case needs no configuration,
and every one of them is overridable on the command line or in a run file.

| Default | Value | Reason |
|---|---|---|
| Time control | `3+0.03` | Short enough for a gate to resolve in hours, long enough to exercise real time management |
| Hash | 64 MB when a compatible option is advertised | Small enough that concurrency × hash fits in ordinary RAM |
| Worker count | 1 when a compatible option is advertised | One variable at a time; parallel search adds its own nondeterminism |
| Pairing | both colours per opening | The pentanomial unit (S3-C4) requires it |
| Adjudication | none: draw, resign and max-moves all off | See below |
| Resign, when enabled | `movecount=3 score=600 twosided=true` | See below |
| Draw, when enabled | `movenumber=40 movecount=8 score=10` | See below |
| Concurrency headroom | 1 physical core left free, with all its SMT siblings | Room for the harness and the OS; a second free core costs one game slot for no recorded benefit |
| Placement pool on hybrid hosts | the highest-performance core class only | Mixed classes make game slots unequal; see S5.2 |
| SPSA estimator | the final centre vector, rounded | No checkpoint is selected after the fact; a tail-window mean is optional (S5.5) |
| SPSA horizon | 5,000 iterations | A useful default, not a floor; freely configurable |
| SPSA mini-match | 32 games/iteration | Same |
| SPSA overlap | the smallest, at least 1, whose iterations ahead hold twice the slots' games: `max(1, ⌈2 × slots / G⌉)`, 1 at 30 games on 15 slots | A slot does not wait for an iteration's slowest game: about 1.24× the games an hour on a full machine, and no measured cost at lags to 32 (S8, steps 4 and 17). Resolved to a number at the start and recorded. `--overlap 0` is the synchronous tune |
| Engine-fault allowance, fixed-size runs | 1% of the scheduled games, at least 5 (`match`, `calibrate`, `tournament`) | A long run meets the occasional scheduling stall; one forfeit in thousands says nothing about an engine, a steady rate does |
| Engine-fault allowance, sequential runs | 0.5% of the games played so far, at least 3, checked at every commit (`sprt`, `spsa`) | A forfeit is scored as the loss it is, as fishtest and fastchess score it; the length is unknown, so the limit grows with the evidence. `--max-engine-faults 0` / `--max-time-losses 0` restore strict invalidation |
| Opening book | none | The tool ships no book and assumes no path |

**Adjudication is off by default** because every adjudication rule ends games
the engines would otherwise have had to convert, and conversion is part of what
a strength measurement measures. The validation projects measured the cost while
it was on: draw and resign rules ended more than half of all endgames before
they were reached, which starves both the rating and any training corpus of
exactly the positions weak engines misplay, and every adjudicated result rests
on the engines' own evaluations rather than on the rules of chess. The cost of
playing games out is throughput, which is the right thing to spend when the
number has to be trusted. Users who value throughput enable the rules
explicitly; the user documentation names common settings, including those of
well-known public testing frameworks.

**When resignation is enabled it is two-sided** because a one-sided rule
adjudicates on the losing side's own evaluation alone. That is a measurable
asymmetry whenever the two sides differ in how extreme their scores are — most
sharply in SPSA, where both arms are the *same binary* with perturbed
parameters, so the arm that scores more extremely resigns more readily than its
sibling and the difference lands directly in the estimated gradient. Requiring
both engines to agree removes the asymmetry by construction. The threshold of
600 cp over 3 moves is high enough that agreement at that margin is rarely
wrong.

**When draw adjudication is enabled its parameters are conservative on both
axes.** Adjudicating a draw ends a game that might still have contained a
decisive result, and a false draw biases the measured score directly. Three
properties reduce that risk: requiring agreement for 8 consecutive moves rather
than a single ply; requiring a tight band (|score| ≤ 10 cp) rather than a loose
one; and not starting before move 40, because evaluations in the opening and
early middlegame are least reliable and most likely to agree by coincidence
rather than because the position is drawn.

For a project house style, commit a run file beside the engine source. This is
portable, reviewable and does not depend on hidden per-user state. Resolution
order:

```text
built-in defaults  <  run file (with its inherited chain)  <  command line
```

**Run files compose.** A run file may `extend` another by relative path, so a
project's shared conditions live in one file and each workflow — gate, long-time
confirmation, calibration, tune, tournament, speed — overrides only what differs.
Without this, a project with six workflows keeps six copies of the same ten
settings and they drift apart, which is the failure mode this plan works hardest
to prevent everywhere else.

Composition has one portable definition:

- Each file has at most one `extend`. Its path is relative to the file that
  declares it, not the process working directory. Parent files are resolved
  first; canonical file identities are used for cycle detection; the maximum
  chain depth is 16.
- Tables merge recursively. A child scalar replaces its parent value and a child
  array replaces the whole parent array; arrays are never merged by position.
- A child may clear inherited optional values with `unset`, an array of RFC 6901
  JSON Pointers applied after the parent is resolved and before the child is
  overlaid. An invalid pointer is an error naming the declaring file and pointer.
  `extend` and `unset` are control keys and do not appear in the result.
- A path value declared in a run file is resolved relative to that declaring
  file; a CLI path is resolved relative to the invocation directory. This rule
  survives inheritance, so moving the leaf file cannot reinterpret a parent's
  engine or book path.
- The final value is normalized to the documented schema and serialized as
  canonical JSON (stable key order and canonical units). This **fully resolved**
  value is what gets hashed, recorded and compared on resume.

### Tier C — Recommended. Documentation only, zero code impact.

Guidance the tool never enforces, published in the user documentation because it
is what separates a number from a result.

- **C1. A sequential test is the verdict; everything else is a diagnostic.**
  Static-evaluation losses, node counts, search depth and NPS all correlate
  imperfectly with strength; several have moved the wrong way while strength
  improved, and vice versa.
- **C2. A null is not proof of no effect.** Before a fixed-N test, minimum
  detectable effect depends on significance, desired power and an assumed
  outcome distribution. Afterwards, report the achieved interval. An SPRT H0
  means only that the declared H0 boundary was reached under the declared model;
  it is not a universal "no effect larger than X" statement.
- **C3. `[-3,+3]` is not an equivalence test.** Non-inferiority is `[-3,0]`;
  equivalence is a fixed-N run with a containment rule on the interval.
- **C4. Prefer pentanomial pairs and normalized Elo** — see S3-C4 below.
- **C5. Validate a measuring instrument before trusting it.** A self pair (the
  same binary in both arms) should read zero. Two independently written speed
  estimators once read −0.2…−0.4% on a self pair and had already produced two
  confident false rejections before anyone checked; the cause was that the
  underlying sample is left-skewed, so any estimator weighting the arms
  unequally against the slow tail manufactures a bias.
- **C6. Keep tuning and gating conditions identical** — same TC, same book, same
  adjudication. A tuner optimising under different game-termination rules than
  the gate measures is optimising a different objective.
- **C7. Book choice is a measurement decision.** Unbalanced openings played from
  both colours are symmetric (so unbiased) but decisive, cutting the draw rate
  substantially and resolving tests in far fewer games. Balanced books give
  rating estimates more comparable with public rating lists. Running out of
  openings inflates error bars by reusing pairs; the tool detects and reports
  reuse (S5.4).
- **C8. Explicit CPU placement matters for clock-based tests.** Leaving the OS
  to schedule engine processes can introduce a per-run offset large enough to
  swamp the effect being measured, and it varies with machine topology. Related
  trap: pinning one core per *game* starves engines configured to use several
  worker threads.
- **C9. Speed is reported as speed.** The tool never converts an NPS difference
  into Elo; the conversion factor depends on the engine, the time control and
  the search, and is only valid where it was measured.

#### S3-C4. Why pentanomial pairs and normalized Elo

Two games from the same opening played from both colours are **correlated** —
they share whatever imbalance the opening carries. Treating them as independent
underestimates the variance and yields error bars that are too narrow, which
makes tests look more conclusive than they are. The pentanomial model takes the
*pair* as the unit and gets the variance right.

Normalized Elo then rescales by the standard deviation of the pair outcome, so a
given bound means the same thing across time controls, books and engines with
different draw rates. That is what makes a bound like `[0,3]` portable between
projects and stable over time; the same bound expressed in logistic Elo is not.

Both models are supported and the model in force is always printed (A6).

---

## S4. Architecture

Phase 0 records the current and target architecture before implementation. The
target follows the **Clean Architecture dependency rule**: source dependencies
point inward; policy does not depend on frameworks, storage, operating systems
or the command line.

| Layer | Responsibility | Allowed dependencies |
|---|---|---|
| Domain/entities | Scores, pair outcomes, statistical models, schedules, run-state invariants and opaque identity values | Side-effect-free value/math/serialization libraries only; no I/O, OS, clocks or entropy sources |
| Application/use cases | Match, SPRT, calibration, SPSA, NPS, tournament, suite, status; ports for engines, persistence, time, affinity and progress | Domain |
| Interface adapters | CLI parsing/config resolution, UCI adapter, run-directory adapter, PGN/external-log adapters | Application + domain |
| Frameworks/drivers | Tokio/processes, filesystem, OS topology/affinity, terminal | Adapters |

Phase 0 chose the package map after the dependency audit. A separate
application crate keeps workflows out of the command-line adapter, which would
otherwise own application policy.

```
colosseum-core          domain/entities          ← pure statistics and invariants
colosseum-application   use cases + ports        ← new by default; no OS/UI/storage
colosseum-uci           UCI driven adapter       ← engine sessions/process protocol
colosseum-engine        infrastructure adapters  ← runner, topology, affinity
colosseum-cli           command-line adapter     ← parse, compose, present
```

The roles, edges and `colosseum-*` spellings above are binding implementation
names. Architecture must not add a generic brand-token service, neutral aliases
or other indirection solely to ease a hypothetical one-time rename. Product
display names, executable/application paths and packaging metadata still belong
to the outer adapters and composition roots; that responsibility placement is
what keeps a possible Phase 9.0 rename bounded.

**Binding architecture rules**

- A runtime `EngineLaunchSpec` contains only path, arguments, working directory,
  environment, display label, effective UCI options and allocated CPUs. It has
  no logo, library rating, arbitrary metadata or front-end persistence fields.
- An engine library, application settings and rating writeback belong to the
  desktop application's repository; they reach the CLI only as run-file values,
  arguments and protocol messages.
- Application use cases receive ports such as `EngineSessionFactory`,
  `RunRepository`, `ArtifactSink`, `CpuPlacement`, `Clock`, `IdGenerator`,
  `MasterSeedSource` and `ProgressSink`; they do not open global paths, obtain
  entropy, generate process-global identities or select concrete databases.
- Framework types (Tokio handles, OS handles) do not cross into the domain.
- Paths and artifact sinks are injected. No process-wide mutable/global output
  directory is part of the application contract.
- The CLI is the composition root. Nothing here depends on the desktop
  application.

**Independence contract**

- The CLI reads no desktop engine library, configuration or application-data
  path; the desktop application passes everything as arguments or protocol
  messages, exactly as a user would.
- Every CLI run is self-contained in its selected run directory (S5.11).
- `cargo tree -p colosseum-cli` contains no windowing dependencies.
- The published CLI starts and completes `self-test` on a headless host.

**Since step 11.2.1** ([ADR-0011](docs/architecture/adr/0011-desktop-application-as-separate-cli-client.md)):
`colosseum-gui`, the scheduler, the SQLite store and the core types only they
used left the repository (on `dev` at 11.2.1, on `master` with the merge at
the split, 2026-11-14). The desktop application is a separate repository
that would start the CLI as a child process and speak the protocol of
`PLAN_GUI.md` §G2, whose programme is under revision.

### Required end state

At completion, the repository contains reviewed ADRs; inward-only shared
layers; and an independently versioned/packageable CLI with this public
capability surface:

| Need | CLI surface |
|---|---|
| UCI/protocol diagnosis | `engine inspect`, `engine check`, `self-test` |
| Host diagnosis | `capabilities`, common `status` |
| Strength experiments | `match`, pair-atomic capped `sprt`, optional `calibrate` |
| Parameter tuning | `spsa`, `spsa plan`, `spsa status`, `sprt --apply` |
| Performance | `nps` A/B and thread-scaling sweep |
| Multi-engine comparison | `tournament` round-robin/gauntlet |
| Experiment design/replay | `stats plan fixed|sprt`, `stats` |
| Input preparation | `book slice|hash|stats|verify`, `suite` |

The published CLI archive needs no GUI, separately installed language runtime,
engine manifest, bundled book, external script or writable installation
directory. The validation projects retain only declarative policy/CI glue plus
engine-specific responsibilities from S5.14.

### Engine invocation and configuration

The required input is an executable path. Each side may additionally declare a
display name, arguments, working directory, allocated cores and arbitrary UCI
option values. Engine identity and the supported option schema come from the
normal UCI handshake.

Every ordinary workflow is fully controllable with CLI arguments. A run file
(TOML) is optional, for repeatability. SPSA is the one exception: its parameter
vector needs a tune file, because a large vector is not usable as command-line
syntax. Every run writes its fully resolved configuration as JSON — generated
output, never a required user-authored manifest.

### Explicitly out of scope

Building engines, artifact discovery, custom bench/fingerprint commands,
compiler/source-tree inspection, parameter baking into source, build-flavour
logic, distributed execution, training-data extraction/filtering/labelling and
neural-net management. The CLI consumes finished UCI executables. Correctness
suites tied to a custom move generator or search command stay with the engine.
Non-chess variants and Chess960 are out of scope: the harness plays standard
chess only and refuses a Chess960 request rather than attempting it.

**Implementation evidence (Phase 10.9):** every path that sets a UCI option
refuses `UCI_Chess960` (and its common spellings) when set true, naming the
non-goal; setting it false stays an ordinary forwarded option. A position whose
castling field uses the Shredder/X-FEN file letters is rejected by the shared
FEN validator, so a book names it among its rejected indices and a suite
records it as malformed instead of searching it. `composition.rs` is now the
parser, the dispatch and the resolvers more than one command needs, with one
module per command beside it; the split changed no behaviour, the generated
command reference is byte-identical and no test changed.

---

## S5. Tool specifications and success criteria

Every criterion must be checkable by a test or a single command. "It looks
right" is not a criterion.

### 5.0 CLI invocation and configuration

**Requirements**

- Bare UCI executable paths are sufficient. Per side: optional display name,
  arguments, working directory, arbitrary UCI option values, allocated cores.
- `engine inspect` prints UCI identity and the advertised option schema.
- `engine check` runs a **compliance report** with per-requirement pass/fail:
  handshake, `isready`, validation of a requested value against the advertised
  option schema, option acceptance followed by `readyok`, a bounded search
  returning a legal `bestmove`, `stop` honoured promptly, clean shutdown, and
  behaviour on `ucinewgame`. UCI has no option read-back, so this is explicitly
  not called a round trip. Exit code reflects the outcome.
- Run file and CLI arguments resolve per S3 Tier B, including `extend`
  inheritance, `unset`, path origins, merge rules and the depth limit. Cycles,
  excessive depth and unreadable parents are errors naming the file chain.
- **One master seed, many named sub-streams.** A single `--seed` (generated and
  recorded when not supplied) deterministically derives an independent stream per
  consumer — opening order, SPSA perturbations, bootstrap resampling, position
  order, warm-up scheduling — by a documented derivation from the master seed and
  the stream's **name**, never by sequential draws from one shared generator.
  The names, the derivation and the generator algorithm are part of the
  random-stream version (`RNG_VERSION`, recorded as `rng_version`) and not of
  `stats_version`, which says how a reported statistic is defined.
  Deriving by name rather than by draw order is what makes the streams
  independent: adding a new random consumer, or changing how many values an
  existing one takes, cannot shift any other stream — so a later feature cannot
  silently change what an old seed reproduces.
  The version-1 contract is exact: the displayed master seed is an unsigned
  64-bit integer; a stream seed is
  `SHA-256("colosseum-rng-v1\0" || master-seed-u64-LE || stream-name-UTF-8)`;
  those 32 bytes seed ChaCha12 at its initial stream position. Stream names are
  stable ASCII identifiers. Shuffle, bounded-integer, Rademacher and bootstrap
  sampling algorithms are specified rather than delegated to dependency helper
  APIs, and golden vectors pin derivation and the first samples. A future change
  requires an `RNG_VERSION` change; resume keeps the stored version.
- `--dry-run` prints the fully resolved configuration and the exact engine
  invocations without playing a game.
- In machine-readable mode stdout contains one documented JSON value only;
  progress and diagnostics go to stderr.
- Implemented CLI output represents exact process invocations as an executable
  plus argument vector, working directory and environment rather than a
  platform-dependent shell string. `--dry-run` resolves paths and configuration
  identity but does not require the executable to exist or launch it.
- `self-test` launches an internal deterministic UCI stub mode from the same
  executable and checks process, protocol, persistence and one short match.
- The implemented run-directory adapter uses checksummed single-file checkpoint
  envelopes so checksum and payload cannot tear independently. Atomic current
  publication retains one previous valid generation; invalid current state
  falls back, while two invalid generations refuse recovery.
- `run-record.json` is the common read-only status authority. It is written at
  workflow start and every official transition; an ownership guard records an
  aborted state and anomaly if execution ends without an explicit terminal
  transition. Status never attempts recovery or changes run bytes.
- Engine processes run in an owned OS containment mechanism where available
  (process group/job object). Normal shutdown is bounded and escalates from UCI
  `quit` to termination; cancellation and harness failure leave no owned engine
  or descendant running.
- Implemented containment uses per-engine kill-on-close Windows Job Objects and
  dedicated Unix process groups. The CLI additionally installs an outer
  process-lifetime Windows job before doing any work, so owner death during the
  spawn-to-assignment window still reaps the new child; Windows children are
  created suspended, assigned before execution and then resumed. Linux children
  also request `PR_SET_PDEATHSIG(SIGKILL)` and verify the parent did not change
  during setup. The Phase-4C kill/resume fixture records both active PIDs and
  asserts their disappearance before resuming.
- Stdout and stderr are drained concurrently. Protocol lines and in-memory
  queues have documented finite limits; traffic is streamed to artifacts
  outside the clock-critical path. An over-limit protocol line is an
  engine-attributable protocol fault. Queue saturation, artifact write failure
  or inability to drain/contain a process is an infrastructure failure and is
  never converted into a game result.
- The implemented protocol-line limit is 64 KiB excluding newline; stderr keeps
  forty lines with at most 16 KiB per line. The executable self-test floods both
  pipes, crosses the line limit and verifies ignored-quit descendant reaping.

**Success criteria**

- Two arbitrary UCI executables can be inspected and compliance-checked using
  paths and CLI arguments only.
- The same run launched from a run file plus overrides resolves to
  byte-identical JSON as the equivalent all-CLI invocation.
- An `extend` chain resolves to byte-identical JSON as the equivalent flattened
  single file; recursive-table/scalar/array replacement, `unset`, per-file path
  origins and maximum depth have fixtures; a cycle is rejected with the chain
  named.
- The same master seed and configuration reproduce every sub-stream exactly, on
  every platform. Adding a consumer of a *new* stream leaves all existing streams
  bit-identical — asserted by a test, because this is the property that makes an
  old seed still mean something after the tool gains features.
- Adding a new conforming engine requires no file in the engine's repository and
  no Rust code.
- Flooding either engine pipe cannot deadlock or grow memory without bound; a
  stub that ignores `quit` or spawns a descendant is fully reaped on every
  supported platform; injected artifact-write failure invalidates rather than
  scores the game.

### 5.1 Pentanomial statistics and normalized Elo — `colosseum-core`

**Why first:** everything downstream reports through it, and the existing
`sprt()` is trinomial over W/D/L.

**Requirements**

- Pairs, not games, are the unit: each opening played from both colours yields a
  pair score in {0, 0.5, 1, 1.5, 2} → the pentanomial vector.
- Pentanomial variance; normalized Elo; logistic Elo with error bars; LOS; draw
  ratio; pairs ratio; WL/DD ratio.
  The definitions are exact. For `N` complete pairs, let `n_i` be the five bin
  counts and `x_i = [0, 0.25, 0.5, 0.75, 1]` the pair-average game scores:
  `mu = Σ(n_i*x_i)/N`, population variance
  `v = Σ(n_i*(x_i-mu)^2)/N`, and `SE = sqrt(v/N)`. Logistic Elo is
  `400*log10(mu/(1-mu))`; transform `mu ± z*SE` for its interval. Normalized
  Elo is `(mu-0.5)*800/(ln(10)*sqrt(2*v))`; its interval uses the same fixed
  empirical `v`. LOS is `Φ((mu-0.5)/SE)`. Draw ratio is individual draws in
  complete pairs divided by `2N`; pairs ratio is pairs above one point divided
  by pairs below one point; WL/DD is one-win/one-loss pairs divided by
  draw/draw pairs. Retain the WL-vs-DD split behind the central pentanomial bin.
  A zero ratio denominator is undefined, never infinity. These diagnostic
  ratios are optional observations; all statistical calculations instead return
  `Result<_, StatisticsError>`, naming invalid scalar inputs, invalid
  probabilities/hypotheses, insufficient samples, zero variance, unavailable
  logistic intervals and failed constrained likelihood solves. No successful
  calculation may contain `NaN` or infinity.
- SPRT over both the pentanomial/normalized and logistic models, selectable,
  reporting LLR and both bounds with H0/H1/continue — and always naming the
  model in force (A6). Both are generalized multinomial likelihood-ratio tests
  over `x_i = [0, 0.25, 0.5, 0.75, 1]`. Logistic hypotheses constrain
  `E[x] = 1/(1+10^(-elo/400))`; normalized hypotheses constrain
  `(E[x]-0.5)/sqrt(Var[x]) = nElo*sqrt(2)/(800/ln(10))`. For each hypothesis,
  maximize the multinomial likelihood subject to its constraint and compute
  `LLR = Σ n_i*ln(p_i,H1/p_i,H0)`. Match maintained Fishtest support handling:
  replace an empty bin by `0.001` only while solving the constrained MLE. The
  displayed pair count remains the real count, and a genuinely degenerate real
  sample is still an error rather than being legitimized by that prior. Wald
  bounds are exactly `ln(beta/(1-alpha))` and `ln((1-beta)/alpha)`.
- Fixed-N design and achieved-resolution calculations with explicit
  significance, power and assumed pair distribution; never infer an MDE from
  game count alone. The core difference-test planner assumes the pair mean is
  normally distributed with known assumed variance `v`. For target score shift
  `delta`, required pairs are
  `ceil(v*((z_critical+z_power)/delta)^2)`, with
  `z_critical=z_(1-alpha)` for a declared one-sided test or
  `z_(1-alpha/2)` for two-sided, and `z_power=z_(power)`. Logistic target Elo is
  converted by `delta=L(target)-0.5`; normalized target Elo by
  `delta=nElo*sqrt(2v)/(800/ln(10))`. Report the model, tails, alpha, power,
  assumed five-bin probabilities/variance, converted shift and quantiles with
  the rounded pair count. This is a planning approximation, not a stopping
  guarantee. Equivalence is a distinct TOST objective requiring a margin and
  assumed true effect; Phase 6.6 composes it explicitly rather than reusing the
  difference formula. Post-run achieved resolution is the empirical two-sided
  `(1-alpha)` interval in the selected model; report both endpoints and use the
  larger asymmetric Elo error as conservative resolution. It is not post-hoc
  power, a back-fitted MDE, or an SPRT verdict.
- An unpaired fallback for imported data and tournaments, clearly labelled.
  An incomplete colour pair is never admitted to a pentanomial SPRT.

**Success criteria**

- **Golden-file parity** follows the oracle matrix in S6.2. Each field is
  compared only with an implementation that exposes the same model; no external
  runner is treated as an oracle for statistics it does not implement.
- **Analytic fixtures**: hand-computed pentanomial vectors with independently
  derived LLR/nElo/variance, so correctness does not rest on any third-party
  tool being right.
- **Property tests:** LLR is 0 at zero games; monotone in the score at fixed N;
  symmetric under swapping arms and negating bounds; bounds equal
  `log(β/(1−α))` and `log((1−β)/α)`.
- Degenerate inputs (all draws, zero games, one pair, 100% score) return typed
  errors.

### 5.2 CPU topology and affinity — `colosseum-engine`

**Requirements**

- Detect physical cores and their logical CPUs per OS: Windows
  `GetLogicalProcessorInformationEx`, Linux `thread_siblings_list`, macOS
  `sysctl`. **Never infer SMT siblings from logical CPU numbering.**
- Portable application and implemented topology identity is `(processor group,
  logical number)`, keeping
  Windows groups distinct; Linux consumes and cross-validates exact kernel
  sibling lists. Apple's public `sysctl` surface exposes enabled physical and
  logical counts but no logical-ID sibling map, so macOS records that mapping
  as unavailable rather than inferring it. Placement capability remains owned
  by the later affinity steps.
- Modes `auto` / `off` / explicit CPU list; configurable headroom (default 1
  physical core free, with all of its SMT siblings) in `auto`. The resolved `auto` selection contains full
  reported physical cores (all SMT siblings), while explicit mode retains the
  exact group-qualified logical IDs named by the user. Both require an exact
  sibling map; they fail to resolve rather than guessing where that map is
  unavailable. `off` makes no placement request.
- Detect and respect the CPUs available to the current process, including Linux
  `sched_getaffinity` (the effective scheduler/cpuset/cgroup intersection) and
  Windows process groups, affinity masks, process-default CPU Sets and
  exclusively reserved CPU Sets; never allocate from the machine total when the
  process is restricted. Validate the OS set against the topology snapshot and
  reject an empty or inconsistent result.
- Allocate the configured **cores-per-engine** separately to both engine
  processes in each concurrent game slot — not one core per game. Allocations
  are disjoint, retain all available SMT siblings of each physical core and
  reject `game-slots × 2 × cores-per-engine` requests larger than the selected
  pool. This allocation is independent of whichever UCI option controls the
  engine's internal worker count.
- **Shared game slots.** Without `--ponder` only one engine of a game
  searches at any moment; the other waits on a pipe. The default allocation
  for such games is therefore one core set per *game*, shared by both engine
  processes (`--cores-per-game N`, default 1), so a 16-core host runs 15
  one-thread games at once rather than 7. This is the model the validation
  projects null-calibrated for years. `--cores-per-engine N` selects the
  disjoint per-engine allocation instead; it is mandatory with `--ponder`,
  because a pondering engine searches on its opponent's time, and a shared
  request with `--ponder` is refused. The chosen mode, the pool arithmetic
  (`game-slots × cores-per-game` or `game-slots × 2 × cores-per-engine`) and
  every allocation are in the run record and the dry-run output.

  **Implementation evidence (Phase 10.9a):** `SlotAllocation` carries the mode
  through the placement API, so a slot takes `cores_per_slot()` cores from one
  class, node and cache-domain group and hands both engines the same set in
  the shared mode. `--cores-per-game` and `--cores-per-engine` are mutually
  exclusive at the parser, `--ponder` requires the disjoint one on `match`,
  `sprt`, `calibrate`, `spsa` and `tournament run`, and a pool too small is
  refused with the arithmetic it applied named in the message. Recorded
  fixtures assert 15 shared and 7 disjoint one-thread slots from the same
  16-core single-class SMT host at headroom 1. The run-record schema version
  is 4 because the execution plan reports the mode in place of a per-engine
  core count.
- Placement knows nothing about any particular processor. It reads what the
  operating system reports: physical cores and SMT siblings, core class
  (Windows CPU Set efficiency class, Linux `cpu_capacity`), NUMA node and the
  last-level cache domain (Windows `RelationCache`, Linux
  `cache/index3/shared_cpu_list`), which is the chiplet boundary on multi-die
  parts. `auto` selects only the highest-performance core class when classes
  differ, keeps every game slot inside one cache domain and one NUMA node when
  the pool allows it, and records class, node and cache domain for every
  engine allocation. When the host reports mixed classes but a class is
  unknown, or reports no cache topology for a multi-domain part, `auto`
  refuses with a message that names the detected topology and asks for an
  explicit CPU list; it never guesses. Any unavoidable asymmetry between the
  two engines of a slot is visible in the run record.
- Fail when requested placement cannot be applied (A1); allow and record `off`.
- macOS has no supported hard-affinity API: report the capability as advisory or
  unavailable, record which, and do not prohibit clock matches.

**Implementation evidence (Phase 10.3):** the default `auto` headroom is one
whole physical core with all of its SMT siblings. Last-level cache domains are
read from `GetLogicalProcessorInformationEx(RelationCache)` on Windows and from
`cpu*/cache/index*/{type,level,shared_cpu_list}` on Linux, taking the highest
unified or data level a core reports; domains are the distinct sharing sets at
that level, indexed by their lowest member so the identity is stable between
runs. A core the OS reported no cache for keeps no domain, and nothing is
inferred for it from a neighbour. `auto` selects only the highest-performance
class when classes differ, and slot allocation groups by class, node and cache
domain so a slot stays inside one domain and one node whenever the pool allows
it; class, node and cache-domain mismatches and spans are recorded per slot.
`auto` refuses, naming the detected topology and asking for an explicit CPU
list, when classes are mixed and one is unknown, when cache evidence exists for
only some cores, or when a part reporting no cache topology also reports more
than one NUMA node. A host reporting neither cache nor multiple nodes offers no
evidence of being multi-domain, so placement proceeds and both facts stay
visible as unreported. `capabilities` reports class, NUMA and cache domains and
its schema version is 2. Recorded fixtures assert both the chosen pool and the
slot allocation for a hybrid performance/efficiency host, a single-socket
dual-cache-domain host, a homogeneous SMT host, a no-SMT host, a restricted
cpuset, processor groups and a dual socket. macOS still has no sibling map, so
`auto` and explicit placement remain unresolvable there while `off` is
unaffected. The run record schema version is 3 because every engine placement
in the record gained its cache domain; later Phase 10 steps do not re-bump an
unpublished version.

**Success criteria**

- Unit tests over recorded topology fixtures (SMT 16c/32t, performance/efficiency
  cores, single-socket no-SMT, dual-socket) assert the chosen CPU list.
- An integration test spawns busy children under a pinning request and samples
  residency; skipped with a clear message where the OS cannot enforce it.
- `capabilities` command prints what this platform can and cannot do.

### 5.3 Calibration — `colosseum-cli calibrate`

An optional end-to-end symmetry test on the actual machine. It does not prove
correctness and is never a prerequisite for another command.

**Requirements**

- Byte-identical binary on both sides — refuse if the SHA-256 differs.
- Configurable fixed N (default 30,000), confidence (default 95%) and tolerance
  (default ±5 nElo); no early stopping.
- Use the same time control, opening policy, adjudication, concurrency and CPU
  placement intended for the real experiment. A calibration is evidence about
  that machine and configuration, not a permanent certificate.
- `PASS` iff the full confidence interval lies inside the tolerance.
  `FAIL` iff the full interval lies above `+tolerance` or below `-tolerance`.
  Every overlapping case is `INCONCLUSIVE`; no point estimate alone decides.
- Any timeout, crash, disconnect or illegal move marks the run invalid.

**Success criteria:** hash mismatch rejected; configurable values round-trip
through persistence and resume; PASS/FAIL/inconclusive/invalid each have
deterministic tests.

**Implementation evidence (Phase 4C complete):** the CLI records the resolved
SHA-256 identities and representative conditions in the ordinary durable run
record. Hermetic acceptance covers exact configuration resume, mismatch
refusal, every interval/fault outcome and every automation exit. A short
Basilisk 1.9.0 Windows smoke verified real UCI processes, two concurrent slots,
enforced disjoint affinity and durable zero-variance `INCONCLUSIVE` output; it
is pipeline evidence, not a full tolerance measurement. See
[`docs/architecture/phase-4c-exit.md`](docs/architecture/phase-4c-exit.md).

### 5.4 Fixed match and SPRT — `colosseum-cli match|sprt`

**Requirements**

- `match` is fixed-N with no sequential stopping. `sprt` accepts explicit
  `elo0`/`elo1`/`alpha`/`beta` and model; `gainer` and `simplify` are named
  convenience bundles, not hard-coded semantics.
- `sprt` has an explicit finite `max-pairs`. Reaching it without a boundary is
  `INCONCLUSIVE`.
- A colour-reversed opening pair is the atomic scheduling, persistence and
  statistical unit. LLR and verdict are evaluated only after both games finish.
  Pair IDs enter the official sample in deterministic schedule order, never
  completion order, so concurrency cannot change the terminal sample.
- After a boundary is reached, schedule no new pairs. Finish the mate of any
  half-played pair. Store other already-finished work as post-terminal evidence
  but exclude it from the official terminal sample.
- Two engines by path, per-side arguments, working directory, UCI options and
  allocated cores. The same binary may be tested against itself or against
  itself with different options.
- **Time controls, per side independently:** movetime, sudden death, base +
  increment, fixed nodes, fixed depth — plus a configurable time margin so
  scheduler jitter is not counted as a loss on time. Asymmetric controls are
  supported (odds matches, "same engine at double time").
- **Clock accounting per S5.4a**, explicit and recorded.
- **Adjudication:** off by default (S3 Tier B). Draw, resign and max-moves are
  each individually enableable with explicit parameters; enabling one is part
  of the resolved configuration and run identity.

  **Implementation evidence (Phase 10.2):** `--draw-adjudication` and
  `--resign-adjudication` enable their rule on `match`, `sprt`, `calibrate`,
  `spsa` and `tournament run`; the former `--no-*` flags are gone rather than
  retained as no-ops. Every parameter (`--draw-move`, `--draw-moves`,
  `--draw-score-cp`, `--resign-moves`, `--resign-score-cp`) and the
  `--one-sided-resign-adjudication` modifier requires its enabling flag, so a
  parameter supplied alone is a visible refusal instead of a silently ignored
  setting. Resolved configuration, its SHA-256, the run record, dry-run output
  and the resume comparison all carry the three null rules by default. The
  user documentation names common public-framework settings for users who want
  throughput. Arbitrary engine tablebase UCI options may
  be forwarded; harness-side tablebase adjudication is deferred to Phase 8
  because it requires a new probing dependency and is not necessary for a
  trustworthy SPRT.
- **Time-loss accounting is first class**: losses on time, crashes, disconnects
  and illegal moves are counted per engine, printed in every report block, and
  stored in the run record. `--max-time-losses N` flags or aborts the run.
  A test whose engines forfeit is not a valid test, and the user must not have
  to go looking for that.
- **Concurrency** is explicit: number of parallel games, its interaction with
  cores-per-engine and headroom. Refuse a CPU request that cannot be placed.
  Report `concurrency × 2 × hash` only as a hash-memory lower bound; warn about
  available memory, but refuse on memory only when the user supplies an
  explicit trusted per-engine budget or hard cap.
- **Book is optional.** Without one, every game starts from the initial position
  and the tool warns that opening diversity is absent. With one: order
  (sequential or seeded random), start index, ply depth, and **reuse detection**
  — the fraction of openings played more than once is reported, because reuse
  narrows error bars misleadingly.
- **Failure policy separates cause.** An engine-attributable crash, timeout,
  disconnect or illegal move is a forfeit and anomaly; a command is invalid
  once its configurable engine-fault threshold is exceeded (time losses count
  inside it; since Phase 10(q) the default is zero for the pair-atomic `sprt`
  and `spsa`, and 1% of scheduled games with a minimum of 5 for `match`,
  `calibrate` and `tournament`). An infrastructure/harness failure is never
  scored: pause or invalidate
  the run. Retry is allowed only for a failure proved to occur before play or
  independently of either arm. Statistical runs never silently discard a game.
  Exploratory tournaments may opt into a recorded non-strict policy.
- Live report block on a configurable interval; full log to disk; PGN out; run
  record; per-game engine output retained for failed games.
- **Machine-readable results**: JSON to a file or stdout, and **exit codes that
  distinguish H1 / H0 / inconclusive / invalid / error**, so the tool can be
  scripted and wired into CI. JSON stdout is never mixed with progress text.
- Resume per S5.11.

**Success criteria**

- Replaying the same ordered fixture outcomes reaches the same verdict and
  terminal pair as a compatible external oracle. Live runners are compared on
  shared conditions and outcome distributions, not required to produce the
  same clock-game sequence.
- A path-only invocation needs no configuration file; identical binaries with
  identical options are allowed for self-play.
- Every exit code is asserted by a test.
- A forfeit-injecting stub engine triggers the time-loss counters and the
  `--max-time-losses` policy.
- Killing mid-run and resuming yields the same final statistics as an
  uninterrupted deterministic-stub run at the same seed; an incomplete pair is
  resumed without entering the official sample early.

#### 5.4a Clock accounting — explicit, versioned, recorded

**Why this is specified rather than left to the implementation.** A harness
decides where the boundary of "the engine's time" lies, and reasonable
implementations differ: whether the clock starts when the position is sent or
when `go` is written, whether the harness's own write and read latency is
charged to the mover, and whether increment is credited before or after the
move's cost is deducted. Those choices are individually defensible and
collectively worth real Elo — engines expose a move-overhead option precisely to
compensate for a model they cannot observe. Two harnesses with different models
produce different Elo for the same pair of engines, and neither is wrong. The
number is therefore only interpretable next to the model, which is why A9 makes
recording it non-negotiable and why the parity gate (Phase 4B) would otherwise
report an unattributable divergence.

**The model**

- The mover's clock starts when the harness finishes writing `go` and stops when
  the harness finishes reading `bestmove`. Everything in between is charged to
  the mover, including its own search start-up and the harness's read latency.
- Time spent preparing and sending `position` before `go` is **not** charged.
- The clock is read from a monotonic source, never wall-clock time of day, so a
  system time change cannot alter a result.
- Increment is credited **after** the move's elapsed time is deducted. Let `R`
  be the remaining time before the move, `E` the charged elapsed time,
  `M` the configured margin and `I` the increment. If `E > R + M`, the mover
  forfeits before receiving increment. Otherwise the move is accepted and the
  new clock is `max(0, R - E) + I`. Equality at `R + M` is accepted, avoiding a
  rounding-dependent boundary. This makes the deduction/increment order and the
  margin interaction explicit. On a clock with periods, the move that
  completes one also receives the next period's time, after the same check.
- The **time margin is a forfeit tolerance only.** It never adds to the engine's
  budget and is never visible to the engine — it only prevents a marginal
  overrun from being scored as a loss. A margin that extended the budget would
  change how the engine plays, which is a different experiment.
- When pondering is disabled, no time is charged to a side that is not to move.
- Each run records the model identifier and version, the margin, monotonic-clock
  resolution and the charged-elapsed min / median / max. The harness cannot
  portably separate engine search time from pipe, scheduler and read latency
  inside the charged interval, so it does **not** report invented
  "harness-overhead" numbers. Separately measurable pre/post-I/O diagnostics may
  be recorded, but are labelled by the operation actually measured.

**Success criteria**

- A stub engine that sleeps a commanded duration is charged that duration within
  a stated tolerance, on every platform.
- A stub overrunning by less than the margin is not forfeited; one overrunning by
  more is, exact equality is accepted, and the forfeit is attributed to the
  correct side.
- A run whose system clock is changed mid-game produces an unchanged result.
- Increment ordering has fixtures below, at and above the exhaustion/margin
  boundaries.
- Clock model/version, margin, resolution and charged-elapsed summary are present
  for every completed clock-based run and are not mislabelled as engine or
  harness overhead.

### 5.4b Game record annotations — every game-playing command

`games.pgn` carries per-move search evidence, because a PGN of bare moves
cannot feed a training-data extractor or a tree-shape comparison, and the
runner already holds the values. After every engine move the comment is
`{s=<score> d=<depth> t=<ms>ms n=<nodes>}`: score from the mover's point of
view as a signed integer in centipawns, or `#<n>` / `#-<n>` for mate in `n`;
depth, harness-charged elapsed milliseconds and reported nodes as integers. A
field the engine did not report is omitted, never written as zero. Pre-played
book moves carry `{book}` and the `OpeningPlyCount` tag remains. The `stats`
telemetry parser reads this form in addition to the existing ones and gains
score coverage and mean absolute score, so `stats` on a Colosseum PGN reports
full coverage. The writer form is versioned in the run record.

**Pair identity.** Every Colosseum-written game carries tags that identify it
without the checkpoint: the harness game number, the pair number, the
opening index and label, and which colour assignment of the pair it is.
`stats` on a Colosseum PGN reconstructs complete pairs from those tags and
reports the same pentanomial vector as the checkpoint; only a PGN without
them falls back to unpaired statistics. Explicit zero fields (`d=0`, `n=0`)
are reports and the telemetry parser accepts them; only unreported fields
are omitted.

**Implementation evidence (Phase 10.9b):** every written game carries
`GameNumber`, `PairNumber`, `PairGame`, `OpeningIndex` where a book supplied
one, and `OpeningLabel`, beside the seven-tag roster and `OpeningPlyCount`.
`stats` on such a PGN takes each outcome from the pair's first engine — the one
that had White in assignment 1 — which is the checkpoint's own perspective, so
the two sources report the same pentanomial vector; a PGN without the tags is
still never paired by the order its games appear in. `stats <run-dir>` keeps
checkpoint authority for statistics and reads the directory's own `games.pgn`
for telemetry, so an annotated export beside a checkpoint is no longer reported
as no telemetry at all.

**`stats_version` decision (Phase 10.9b), resolving the explicit-zero and
`t=0ms` questions together:** accepting explicit `d=0`, `n=0` and `t=0ms`, and
reconstructing pairs from a PGN that previously fell back to unpaired, all
change what `stats` reports for an unchanged input — but only relative to
unreleased builds. No published version reported the old definitions, so the
statistics 0.1.0 ships are simply version 1 and the constant is not bumped.
What was a real trap is fixed: `stats_version` was wired to `RNG_VERSION`, so
any future bump would have claimed the random stream changed. `STATS_VERSION`
is now its own constant in `colosseum-core`, and the SPSA schedule artifact
keeps `RNG_VERSION` for the stream identity it actually records.

**Success criteria:** a stub-engine match annotates every post-opening move;
`stats` replay on that PGN reports 100% coverage for score, depth, time and
nodes; a frozen annotated fixture in `tests/fixtures/` is parsed by the
telemetry parser and by the workspace PGN reader used for openings.

**Implementation evidence (Phase 10.4):** the shared PGN writer takes one
annotation per half-move, so every command that runs games through the runner
— `match`, `sprt`, `calibrate`, `spsa` and `tournament` — gets the comments
without its own writer. `t` is the harness-charged elapsed interval of the
recorded clock model, which is the only time the harness can honestly
attribute; an explicit `0ms` is a real sub-millisecond measurement and the
telemetry parser now reads it as one instead of discarding it as a placeholder.
The writer form is `colosseum-move-comment/2` and every run record names it.
The telemetry parser gained `s`/`score`, score coverage and mean absolute
score; a mate score counts as covered but is excluded from the centipawn
values because it is a distance claim, not an evaluation on the same scale.
[`tests/fixtures/annotated-games.pgn`](tests/fixtures/annotated-games.pgn)
freezes the form with book plies, both score signs, both mate signs and a move
whose engine reported no nodes, and is asserted through both the telemetry
parser and the openings PGN reader.

### 5.5 SPSA — `colosseum-cli spsa` + core schedule

**Requirements**

- **Exact Fishtest-compatible variant.** For iteration `k = 0..N-1`, each knob
  `i` receives a seeded independent Rademacher perturbation
  `Δ[k,i] ∈ {-1,+1}`. With `alpha=0.601`, `gamma=0.102` and `A=0.1·N`:

  ```text
  c[k,i] = c0[i] / (k + 1)^gamma
  a[k,i] = a0[i] / (A + k + 1)^alpha
  r[k,i] = a[k,i] / c[k,i]^2
  ```

  Each knob declares `c_end[i]`; the run declares `r_end` and `N`.
  `a_end[i] = r_end × c_end[i]^2`, and `c0[i]`/`a0[i]` are back-solved so the
  final iteration has exactly those end values. Decay is per iteration, never
  per game.
- Keep the internal centre vector in floating point. The two sent UCI vectors
  are `round_half_away_from_zero(clamp(theta ± c×Δ))`; this tie rule is binding
  and cross-platform tested. Both arms play the same opening pairs with colours
  reversed. For the plus arm, `D = wins - losses` across the complete mini-match;
  draws contribute zero. Update:

  ```text
  theta[k+1,i] = clamp(theta[k,i] + c[k,i] × r[k,i] × D × Δ[k,i])
  ```

  Rounding is applied when values are sent or emitted, not to the stored centre
  after every update. The exact RNG algorithm, seed and draw order are part of
  `stats_version` and persisted state.

  **Implementation evidence (5.1):** [`colosseum-core::spsa`](crates/colosseum-core/src/spsa.rs)
  implements this kernel without runtime or UCI dependencies. Perturbation
  draws are random-access but byte-identical to the versioned named stream in
  iteration-major, tune-file-knob order; golden coefficients, vectors,
  half-away-from-zero ties, floating centres, score-sign symmetry and clipping
  are pinned by tests. End-state back-solving and persisted schedule assertion
  remain 5.2 responsibilities.

  **Implementation evidence (5.2):** the core back-solves `c0/a0` from each
  `c_end`, run `r_end` and `N`, then asserts the terminal `c/a/r` values at a
  relative tolerance of `1e-12`; an independent golden fixture and multiple
  horizons pin the result. The self-describing schedule artifact records its
  schema/statistics versions, exact ChaCha12/derivation/sampling identifiers,
  master and derived stream seeds, stable stream name, eight-byte Rademacher
  draws and iteration-major knob order. The CLI atomically creates
  `spsa-schedule.json` without replacing an existing resume artifact, reads it
  back, and only the application-layer verified-schedule token can cross the
  future game-launch boundary. Invalid, mutated or differently derived files
  cannot produce that token.
- The tune file selects numeric UCI options and supplies initial value, tuning
  bounds and `c_end` per knob, validated against the live UCI option schema.
  Its strict root schema is an ordered `[[parameters]]` array; each entry has
  exactly `name`, `initial`, `min`, `max` and `c_end`. Array order is the
  versioned SPSA knob/draw order, so a map keyed by parameter name is not an
  equivalent representation. TOML parsing belongs to the CLI adapter; the
  application binds every parsed name to a live advertised `spin` option before
  schedule derivation. The later config audit owns duplicate, range and
  rounding-resolution policy.

  **Implementation evidence (5.3):** [`SpsaTune`](crates/colosseum-application/src/spsa.rs)
  is the runtime-neutral ordered numeric vector and preserves both requested
  values and the observed spin schema. The strict CLI TOML adapter rejects
  unknown/malformed fields; absent and non-spin options are rejected against
  the handshake schema. A hermetic integration test proves that an ordinary UCI
  executable's live `Hash` spin declaration, rather than any engine descriptor,
  supplies the binding range.
- Defaults `N=5,000` and 32 games/iteration; configurable, not enforced minima.
  The only structural restriction is that a mini-match has a positive even game
  count, because it commits complete colour-reversed pairs; one iteration and
  two games are valid short-run settings.

  **Implementation evidence (5.4):** the application-owned, serializable
  `SpsaRunSettings` supplies the two defaults and a typed constructor for any
  positive iteration count and complete-pair game count. It exposes the derived
  pair count for the future driver while avoiding an artificial tuning minimum.
- Persistent driver: no per-iteration relaunch; a supplied book is loaded once.
- Multi-session per S5.11.
- **Overlapped iterations** (requests step 4,
  [definitions](docs/architecture/spsa-overlap-decision.md)). `--overlap L`,
  by default the smallest that keeps the slots full since step 17 (0 until
  then), part of the run settings and of the run's identity. Iteration
  `k`'s arms are built on `θ[b(k)]`, `b(k) = max(0, k − L)`, a function of
  `k` and `L` alone; updates are applied in iteration order from whole
  mini-matches, each to the newest centre; a game of iteration `k` is
  launched once iteration `k − L − 1` is committed, in game-number order, on
  the lowest free slot. The journal holds whole iterations in order, each
  game once, and each game of an overlapped tune its `center_updates`
  (`b(k)`, also the PGN tag `ColosseumSpsaCenterUpdates`), which the replay
  checks against the rule. At 0 the overlap is written nowhere: a
  synchronous run's configuration, hash and artifacts are unchanged. Only the
  arm-clamp figures read `θ[b(k)]`.
- A mini-match is committed only when all of its scheduled colour pairs
  complete. An engine-attributable fault invalidates the iteration and tune;
  it is never converted into a gradient or selectively retried.

  **Implementation evidence (5.5):** the `spsa` composition root accepts one
  ordinary UCI executable plus the required ordered tune file, binds it through
  the live handshake and passes only the schedule token read back from
  `spsa-schedule.json` into the application-owned `SpsaTuningState`. That state
  machine alone prepares the next arms, requires the complete mini-match,
  applies a fault-free update, rejects fault-derived gradients and exactly
  replays durable history. The CLI adapter owns UCI execution and persistence,
  not tuning policy. Its optional book is parsed once per process session and
  reused in memory; engines retain deliberate per-game isolation. Each
  iteration runs a deterministic global pair-ID range and publishes one
  checkpoint only after every colour pair finishes. A non-scorable failure
  publishes no iteration; any engine fault publishes the complete invalid
  evidence with no `centers_after` and no gradient. Resume replays every stored
  centre, RNG draw, arm vector, score and update before continuing, compares
  executable SHA-256, and keeps the stored schedule authoritative. The JSON
  adapter enables exact float round trips after a three-iteration regression
  exposed a one-ULP schedule change without it.
- **Config audit**, against the live schema:
  1. option absent or not a numeric `spin` *(error)*
  2. duplicate parameter *(error)*
  3. initial value or bounds outside the advertised range *(error)*
  4. `min >= max` — the knob cannot be measured *(error)*
  5. perturbation rounds to zero before the horizon *(error)* — the engine
     receives a rounded integer, so once the perturbation falls below half a
     unit both arms see the same value: the knob stops being measured while
     still being updated, and random-walks for the rest of the run
  6. initial value disagrees with the engine default *(warn — may be deliberate)*
  7. initial value on a rail *(warn — one-sided gradient)*

  **Implementation evidence (5.6):** the application-owned audit checks the
  ordered vector before schedule derivation for duplicate names, valid tuning
  bounds, an initial centre inside those bounds and an integer-resolvable final
  perturbation. After the live UCI handshake it rejects every requested value
  outside the advertised spin range, while a non-default centre or either
  tuning rail becomes an ordered, serializable warning. The CLI presents those
  warnings and records them in the SPSA report and run record; dry-run performs
  every audit that does not require a live engine.
- **Closing the loop.** A tune must not end at "here is a vector". On
  completion, and on demand mid-run, emit the final completed centre vector,
  rounded half away from zero (the registered estimator of both validation
  projects: no checkpoint is selected after the fact), as
  (a) a ready-to-paste `setoption` list, (b) JSON, and (c) a run file fragment.
  `colosseum-cli sprt --apply <result.json>` then gates the tuned values against
  the original vector **using the same executable and UCI options only** — no
  source edit, rebuild or engine-specific baking step. The artifact contains
  executable hash, original/tuned vectors, tune conditions, schema and schedule
  versions. A changed executable hash is refused unless explicitly overridden,
  and an override is prominent in the gate record. A tail-window mean
  (`--final-window-percent`, 1–100) remains available; when selected it is
  frozen in the configuration and result exactly as the default is, and
  `spsa status` exposes the same candidate policy mid-run. The result schema
  version identifies which estimator produced a vector.

  **Implementation evidence (5.7, superseded by Phase 10.5 for the default):** application policy freezes a configurable
  1–100% final horizon window (default 10%, sample count rounded up), validates
  ordered centre history and emits the half-away-from-zero rounded mean with
  original values, rails, exact window, executable hash and result/schedule/
  statistics versions. A completed tune writes ready UCI lines, versioned JSON
  and an `[engine.options]` TOML fragment; its main result also retains the
  resolved engine launch and full schedule/tune conditions. `sprt --apply`
  consumes that result unedited, constructs tuned A versus original B from an
  otherwise identical launch, verifies executable content before dry-run or
  launch, refuses per-side mutation, and records either `verified` or the
  prominently warned `mismatch-overridden` identity in configuration, result
  and run record. The result policy accepts partial history only once the frozen
  final window begins so the Phase-5.9 read-only adapter can expose the same
  calculation mid-run without inventing a second rule.

  **Implementation evidence (Phase 10.5):** the default estimator is the
  half-away-from-zero rounded centre vector after the last completed iteration,
  so no checkpoint is chosen after the fact. `--final-window-percent N` selects
  the optional tail-window mean; whichever is in force is frozen in the
  resolved configuration and named in the result together with its exact
  window, and the result schema version is 2. `spsa status` reuses the same
  policy, so the default estimator exposes an on-demand candidate from the
  first committed iteration rather than only once a window begins.
  `--stop-after-iteration N` stops on a committed iteration boundary, writes
  the checkpoint, records `cancelled`, exits with code 6 and still emits a gate
  candidate; the stored horizon is untouched, so the same run directory resumes
  towards it. The stop request is an invocation fact in the run record, not
  part of the resolved configuration that a resume compares.

**Success criteria**

- Schedule property tests: `c[N-1] == c_end`,
  `a[N-1] == r_end × c_end²`, and `r[N-1] == r_end` within a stated floating
  tolerance; arm swap negates the update; the same seed reproduces every
  perturbation and vector.
- Written-artifact assertion (A5): the persisted schedule is read back and
  verified before any game is played; a test mutates the file and asserts the
  launch refuses.
- Every hard audit class has a fixture that must be rejected.
- Recovery: kill at iteration K, resume, schedule continues rather than
  restarting at full gain; the log retains pre-kill iterations.
- Convergence smoke test against a synthetic noisy quadratic with a known
  optimum lands within a stated RMSE band.
- **Loop test:** a tune over a stub engine produces a result file that
  `sprt --apply` consumes without hand-editing.

#### 5.5a SPSA sizing — `colosseum-cli spsa plan`

Offline, no games. Validate the exact schedule and report total iterations,
games and pairs; `c/a/r` trajectories; the first rounding-resolution hazard;
checkpoint/storage count; and a wall-clock range from user-supplied timing or a
short pilot sample. Show how cost and schedule change with the horizon.

An optional synthetic-objective simulation may report convergence bands only
when the user supplies that objective/noise model. It is labelled a model
simulation, never a prediction that a chess tune will converge: real convergence
also depends on unknown curvature, sensitivity, interactions and starting
distance.

**Success criteria:** schedule and cost arithmetic match hand-computed fixtures;
the wall-clock estimator covers a controlled stub run; a synthetic simulation
is reproducible by seed and clearly separated from factual schedule output.

**Implementation evidence (5.8):** runtime-neutral application policy validates
the ordered tune and exact schedule, emits every per-knob `c/a/r` point, reports
the first sub-half-unit rounding hazard, and computes iteration/game/pair,
checkpoint-generation and schedule-artifact counts with checked arithmetic.
Optional timing is derived only from an explicit end-to-end seconds/game range
or repeated pilot-game observations and accounts for sequential iterations plus
concurrent mini-match waves. Repeated comparison horizons re-derive first/final
gain and cost rather than scaling one schedule. Output labels this as factual
workload planning, never a chess-convergence forecast; no synthetic objective
surface is implied when none is supplied.

#### 5.5b SPSA diagnostics — `colosseum-cli spsa status`

Read an atomic snapshot of a run directory without touching the running tune.
Report iteration, percent, ETA, per-knob current value, perturbation and
trajectory, plus a thirds comparison of completed history normalised to the
knob range, and three figures per knob: the share of completed centres
exactly on a bound, the net movement from the initial value as a share of
the range, and the span of the latest third as a share of the range. They
are figures with no threshold (S3, *Numbers, not verdicts*): a project reads
them against its own, and the command never advises continue/abandon.

**Success criteria:** fixture figures match hand calculations; a short run
reports no thirds rather than inventing a trend; status against a live
atomically-updated run neither blocks nor mutates it.

**Implementation evidence (5.9; requests step 1):** the application layer
validates the exact durable centre prefix and computes normalized
trajectories, three equal history segments, current perturbation, the three
figures and linear durable-checkpoint ETA. The thirds and the latest third's
span need six completed iterations. Until step 1 the figures were heuristics
with fixed thresholds (bound contact at 20%, net movement at 1% of range,
latest-third span at 1%, perturbation below 0.5); step 1 removed the
thresholds and kept the figures (status schema 2). The CLI reads the
checksum-verified current checkpoint with previous-generation fallback,
verifies the persisted schedule, replays every committed update, and never
opens run ownership or writes recovery state. Live-fixture coverage proves
bounded non-blocking observation and a stopped-run byte snapshot proves the
command is non-mutating. Once the frozen final window begins, status reuses
the 5.7 result policy to expose an on-demand gate candidate.

### 5.6 Speed / NPS A/B — `colosseum-cli nps`

**Requirements**

- Drive an optional user-supplied position suite through standard bounded
  searches; use the initial position when omitted and warn that the workload is
  weaker.
- The authoritative sample is harness monotonic wall time from sending
  `go nodes` until `bestmove`, over a fixed-node workload. Reported `info nodes`
  verifies comparable work; engine-reported `time`/`nps` is diagnostic only
  because it is produced by the system under test.
- Define and record state policy: `cold` restarts the engine per measured
  repetition with startup excluded; `warm` keeps it alive and sends
  `ucinewgame`/`isready`. Hash clearing is used only when the engine advertises a
  suitable button and is never assumed. Position order, repetitions and warm-up
  are seeded and stored.
- Strict alternation, warm-up, arm-level **median** and **best-of**, bootstrap
  CI on the median.
- Accept one or more executables per arm; show per-executable medians so
  non-overlap is visible. Multiple builds are supported, never required.
- A self pair is recommended and optional; warn when a matching recorded self
  pair lies outside a configurable tolerance (default ±0.5%).
- Report per-round SD as a machine-noise indicator.
- **Scaling sweep:** measure across a list of engine search-thread counts (for
  example 1, 2, 4, 8, 16) using an explicitly selected or safely recognised UCI
  spin option. Allocate the same number of physical cores; pin the identical
  position sequence/search limits; declare fixed-total versus per-thread Hash;
  and report wall-time speedup and parallel efficiency relative to one thread.
  Store CPU class/NUMA placement and warn when symmetric placement is impossible.

Implemented Phase 6.1 establishes the authoritative boundary: the application
requests a typed fixed-node search, the UCI adapter returns the monotonic charged
interval plus separately labelled engine claims, and the use case refuses a
sample unless `info nodes` proves at least the requested work completed. Speed
is requested nodes divided by harness wall time; neither `info time` nor
`info nps` participates. Multi-arm experiment design remains Phase 6.2.

Phase 6.2 implements that design as Cartesian build pairs so unequal build
counts still permit strict arm alternation. Position, pair and warm-up order use
named seeded streams; cold starts exclude startup from the charged interval,
while warm sessions use `ucinewgame`/`isready`. JSON retains the exact schedule,
raw samples, per-build medians, arm median/best-build, bootstrap CI and
per-round B/A ratio SD. A self pair is optional and tolerance-labelled.

Phase 6.3 composes the existing topology, allowed-set and hard-affinity adapters
with UCI sessions. A scaling sweep requires an explicit advertised thread spin
name and a one-thread baseline; every point uses that many whole physical cores
from the same stable pool. Fixed-total/per-thread Hash, selected CPU class/NUMA,
median wall-time NPS, speedup and efficiency are structured evidence. Missing
exact placement evidence is a refusal, not an unpinned fallback.

**Success criteria**

- A self-pair result is reported without being a prerequisite.
- A synthetic left-skewed sample reproduces the known bias in a naive
  alternating-pair estimator and *not* in the shipped one.
- A fake engine that lies in `info nps` cannot change the authoritative result.
- Cold/warm modes, scaling efficiency and fixed/per-thread Hash policies match
  hand-computed fixtures.

### 5.7 Tournaments — `colosseum-cli tournament`

Expose both formats already supported by the shared core:

- round-robin: every engine against every other engine
- gauntlet: one or more seeds against an opponent ladder

Both provide joint ML ratings with error bars, optional anchor,
standings/crosstable CSV and resume per S5.11.

A tournament may also declare a **fixed field**: any number of participants
pinned at supplied ratings, with only the remaining participants estimated
jointly against them and each other. This is how a newcomer is placed in an
established pool without spending games on re-measuring the pool, and it uses
the core's anchored maximum-likelihood rating with an anchor set rather than a
second implementation. Pinned participants report no error bar; the run record
retains the fixed ratings as inputs. A single `--anchor` is the degenerate
case and stays. A `gauntlet` alias may exist for
convenience, but it resolves to the same tournament use case rather than a
second implementation.

Implemented Phase 7.1 places deterministic round-robin and one/multi-seed
gauntlet planning in one application use case. `tournament plan` and the
optional `gauntlet` alias dispatch to that same implementation; participant
order gives stable identity and the scheduler is the same shared core used by
the GUI.

Implemented Phase 7.2 drives that plan through the independent UCI runner with
bounded concurrency, optional opening/affinity controls and checksum-protected
per-game resume. The application use case validates durable game identity and
computes the shared joint ML ratings, 95% error bars, optional single-engine
anchor, standings and crosstable data. The CLI writes both CSV exports plus PGN,
JSON, log and common run-record artifacts; exploratory non-strict engine-fault
handling is explicit and a strict limit remains selectable.

**Success criteria:** schedules and ratings match the GUI on stored data
(ratings ≤0.01 Elo); kill/resume with deterministic stubs produces identical
standings for both formats.

**Implementation evidence (Phase 10.7):** `tournament run --fixed INDEX:RATING`
is repeatable and pins any number of participants at supplied ratings; a pinned
rating replaces that participant's prior, so the fixed field *is* the scale the
remaining participants are estimated against through the same anchored
maximum-likelihood rating, not a second implementation. A pinned participant
reports no error bar, because its rating is an input rather than something the
tournament measured. `--anchor` remains the degenerate case, pinned at its own
prior, and naming one participant through both is refused. A malformed,
duplicated or out-of-range entry, and a field that pins every participant, are
all refused at configuration time rather than silently dropped. The supplied
ratings are retained in the result and the run record as run inputs; JSON rows
carry `fixed`, the shared standings CSV gained a `Fixed` column beside the
already-empty `EloDelta`, and text rows are marked `[fixed]`.

### 5.8 Run record

Generated JSON per run: both engines' canonical path, SHA-256, UCI identity,
arguments, working directory and effective options; harness version and build;
**`schema_version` and `stats_version`**; host summary (OS, CPU model, physical
and logical core counts, allowed CPU set, core class/NUMA where known); optional
book path and hash; **master seed and the named sub-streams derived from it**;
resolved affinity and capability mode; time control; **clock model identifier,
version, margin, monotonic-clock resolution and charged-elapsed summary**
(S5.4a); adjudication settings; concurrency; the resolved configuration hash
**and the `extend` chain
that produced it**; full command line; UTC start/end; official terminal sample,
outcome, statistics and anomaly counts.

**Versioning policy.** `schema_version` changes when the record's shape changes;
`stats_version` changes when any reported statistic changes definition. Both are
documented in a changelog so results taken months apart remain interpretable.

**Success criteria:** a record is written for every run including aborted ones;
a test asserts every observable field is populated and every not-applicable
optional field is explicitly null with a reason; a schema-version bump fails a
test that pins the current schema unless the changelog is updated.

### 5.9 Book tools — `colosseum-cli book`

`slice` (deterministic given a seed), `hash`, `stats` (count, ply depth, eval
band where present), `verify` (every position legal and parseable).

Implemented Phase 6.4 shares the match parser but adds strict candidate
accounting: verify names every rejected one-based EPD-line/PGN-game index.
Hash covers exact bytes; stats adds usable/unique/duplicate and ply counts plus
EPD `ce` or PGN `%eval` bands when present. Slice requires a clean audit,
applies the named opening-order stream, materializes canonical EPD with LF line
endings, refuses overwrite by default and records input/output hashes.

**Success criteria:** slicing is byte-reproducible across platforms; `verify`
rejects a known-bad fixture.

**Range policy for consumers.** Every game-playing command consumes book
entries sequentially from `--book-start` in the resolved order. A run whose
schedule needs more entries than remain refuses at resolution time, naming the
shortfall, so two segments of one book cannot silently replay openings;
`--book-wrap` opts into modular reuse and is recorded. Dry-run reports the
exact index range a run will consume.

**Implementation evidence (Phase 10.8):** opening resolution takes the number
of entries a schedule actually consumes — one per colour-reversed pair for
`match`, `sprt`, `calibrate` and `spsa`, one per encounter for `tournament`,
which plays every game of an encounter from the same opening — and refuses when
that exceeds what remains, naming the requirement, the remainder and the
shortfall and pointing at the four ways out. `--book-wrap` is the only way to
reuse and is recorded in the resolved configuration; the reused fraction is
reported either way. The resolved configuration and every dry run carry
`first_index`, `last_index`, `scheduled_openings` and `wrap`, so a long
schedule is checked against its book before it starts. The match documentation
carries the S5.13 datagen recipe written against this policy: shard a book with
`book slice`, size the shard to the pair count, advance `--book-start` by the
range the previous shard consumed, and never rely on wraparound for a corpus.

### 5.10 Statistics replay — `colosseum-cli stats`

Read a CLI run, a PGN, or a supported external result log and report the
same block used live. External formats and versions are explicitly listed; when
pair/opening identity is absent, fall back to labelled unpaired statistics
rather than guessing pairs.

**Authority order:** the structured run store/checkpoint is authoritative; PGN
is the portable game export; logs are forensic evidence; console output is
observational only. Every live number must be reproducible from the structured
run directory. PGN replay reproduces only information the PGN actually carries.
A run directory is one evidence set: statistics come from its checkpoint and
telemetry from its own `games.pgn`, so `stats <run-dir>` never reports
telemetry as unavailable when the directory holds an annotated PGN.
Implemented in Phase 10.9b together with the PGN pair identity above.

Implemented Phase 6.5 walks that order explicitly and retains an attempt audit.
Checkpoint generations are checksum-verified. Exact structured schedule number,
colour reversal and opening equality are required before two games enter a
pentanomial bin; PGN/console replay is always labelled unpaired, while complete
JSON-lines `game-completed` evidence may retain pair identity.

**Search telemetry from a PGN.** Where move annotations are present, report per
engine the coverage fraction and mean/median depth, elapsed time and implied
nodes per second. List the supported annotation syntaxes; preserve unknown
annotations; exclude pre-played opening moves; and report `unavailable` when
coverage is insufficient. Fixed-node telemetry is comparable only when node
accounting has compatible semantics—normally the same engine lineage.

Implemented Phase 6.7 recognizes bracketed `%depth`/`%emt`/`%nodes` and
explicit-unit key/value comments. It reports denominators and coverage beside
every aggregate, never maps missing values to zero, and keeps the analysis
read-only so unknown annotations remain untouched. Colosseum PGNs now record
`OpeningPlyCount`; external per-move `book` comments are the fallback exclusion
signal. The report retains a node-semantics compatibility warning.

**Experiment planning**

- `stats plan fixed` accepts target effect/equivalence margin, significance,
  desired power and an assumed pair distribution, then estimates required
  pairs and states every assumption.
- `stats plan sprt` accepts hypotheses/error rates plus an assumed true effect
  and pair distribution, then simulates an expected-length distribution. It is
  a planning model, not a stopping guarantee.
- Post-run output reports achieved intervals/resolution; it never back-fits a
  planning MDE and presents it as a fact.

Implemented Phase 6.6 keeps this workflow engine-free. Fixed difference and
symmetric TOST-equivalence designs state their normal-approximation,
distribution and zero-effect assumptions and may report descriptive achieved
resolution from supplied counts. SPRT planning uses a dedicated versioned
named RNG stream, retains the seed/cap/algorithm, counts capped simulations and
labels its output as an expected-length model rather than a stopping guarantee.

**Success criteria:** every golden fixture replays through the command with the
same result as the library API; telemetry aggregates match hand-computed values
on fixture PGNs in every supported syntax; missing pair/telemetry information
produces a clear labelled fallback; planning calculations match analytic or
seeded-simulation fixtures.

### 5.11 Durable runs and status — one contract for every long command

Applies uniformly to `match`, `sprt`, `spsa`, `calibrate`, `tournament` and
long position suites. It is Tier A because the failure mode is silent data loss
or silent pooling of incomparable work.

- A run lives in a **run directory** with a predictable layout (state, log, PGN,
  run record, resolved config). Without `--dir`, create a unique directory under
  `./colosseum-runs/`; never write beside the installed executable.
- Resume occurs only when the user explicitly selects an existing `--dir`.
  Starting over in that directory requires an explicit flag, and that flag
  **archives rather than deletes**. A generated default directory can never
  accidentally resume an unrelated run.
- **A resume refuses** if the stored configuration differs materially from the
  requested one — engine paths or hashes, time control, book or its hash,
  adjudication, bounds, model, schedule. Pooling games from different conditions
  is the failure this prevents.
- **Logs append; they never truncate.**
- The **stored** horizon and schedule win over command-line arguments on a
  resume, and the tool says so on screen rather than silently ignoring the flag.
- State is written at least every K units with a checksum and **two-generation
  atomic checkpoints** (write, flush, rename, retain previous), so a hard kill
  costs at most K units and a damaged current checkpoint can fall back to a
  verified previous generation.
- Interrupting is a supported operation, not an accident: a clean stop and a
  hard kill must both be recoverable.
- **Graceful stop.** Ctrl-C (SIGINT, and the Windows console control event)
  stops launching new units, lets in-flight games finish or aborts them after
  a bounded grace period, writes a checkpoint, marks the run record
  `cancelled` and exits with the documented cancelled exit code; a second
  Ctrl-C is the hard kill. Units not yet committed are replayed on resume; for
  SPSA that is the whole current mini-match, which is accepted.
  `spsa --stop-after-iteration N` requests the same clean stop at an
  iteration boundary without changing the stored horizon. The documented
  cancelled exit code is 6.
- `colosseum-cli status <run-directory>` reads an atomic snapshot without
  mutation and reports command type/state, owning-process liveness where
  detectable, last durable checkpoint, completed/running/pending/failed units,
  current official statistics, anomalies and ETA. Command-specific status (for
  example SPSA trajectories) extends this common view.

**Success criteria:** one shared test suite runs against every long command —
kill at a random point, resume, and reach statistics identical to an
uninterrupted run; a mismatched-config resume is refused with a precise message;
a truncation attempt on the log fails; a state file corrupted mid-write is
detected and the previous state used; status against a live run is non-blocking,
read-only and consistent with the last committed checkpoint.

**Implementation evidence (Phase 10.6):** one `Cancellation` handle is created
per invocation, listens for the console control event on Windows and `SIGINT`
elsewhere, and is threaded through the match, SPRT, tournament, SPSA and suite
drivers. Each driver stops launching new units, selects on a bounded grace
period (`--stop-grace-secs`, default 30) and aborts the work still in flight
when it expires or a second interrupt arrives; `kill_on_drop` reaps the engine
processes. The run writes its checkpoint, records `RunStatus::Cancelled` and
exits with code 6, which `status` reports. A stop is never dressed as a
conclusion: an SPRT that reached no boundary reports `cancelled` rather than
`inconclusive`, and a calibration that stopped short of its fixed sample says
so instead of classifying a partial interval. The suite asks its progress port
whether to stop, so the application layer stays runtime-neutral. A committed
unit budget is a second trigger for the same path, which is what makes the
interrupt behaviour testable: a console interrupt cannot be delivered portably
to one child process on Windows, so the shared clean-stop suite drives the
identical path through a hidden `__stop-after-units` option and asserts, for
each of the six durable commands, that the run stopped, checkpointed, recorded
`cancelled`, exited 6 and resumed to the uninterrupted statistics.

---

### 5.12 Position suites — `colosseum-cli suite`

Run standard UCI searches over EPD/FEN position sets at fixed time, nodes or
depth. Support EPD `bm`/`am` expectations, per-position outcome and latency,
aggregate pass rate, and comparison with a compatible previous suite run.
Unknown EPD operations are preserved and ignored with a report; no custom
engine `perft`, `bench` or diagnostic command is inferred.

**Success criteria:** legal `bm`/`am`, multiple accepted moves, no-solution and
malformed fixtures have deterministic outcomes; a baseline comparison refuses
incompatible position-set/search hashes; long suites resume without duplicating
positions.

Implemented Phase 6.8 parses EPD/FEN through a chess-legal adapter and sends
only ordinary UCI `position`/bounded `go` commands through the shared engine
session port. It preserves unknown EPD operations as ignored evidence,
distinguishes unscored and malformed input from pass/fail, commits every input
index before publishing progress, and resumes without duplication. Versioned
parsed-position and fixed-work hashes guard baseline comparison while allowing
the engine build itself to differ.

### 5.13 Data generation — deferred as a separate command

Fixed-node/depth self-play written as PGN is already expressible as a normal
match using the same scheduler, placement and durability. Document that recipe
and do not create a second `datagen` workflow in v1.

Revisit in Phase 8 only if concrete engine-independent requirements exceed
`match`: corpus sharding, deterministic game IDs, deduplication, controlled
randomisation or effectively unbounded horizons. Training-format extraction,
position filtering, labelling and trainer-specific records remain out of scope.
With S5.4b annotations and the S5.9 range policy the recipe is complete for the
validation projects' corpora; a dedicated command remains declined.

### 5.14 Coverage target — generic machinery the CLI replaces

The target is not literally “no scripts”: an engine project may keep
declarative run/tune files and thin CI invocations that select project policy.
It must not have to reimplement generic scheduling, statistics, tuning,
affinity, recovery or result analysis. This is audited against a mature harness
(~3,400 lines of PowerShell plus Python across two engines). An unclaimed piece
of **generic mechanism** is a gap; project-specific policy is not.

| Existing tool | Replaced by |
|---|---|
| SPRT driver, null calibration | 5.3, 5.4 |
| SPSA driver | 5.5 |
| SPSA config audit | 5.5 audit classes |
| SPSA sizing model | 5.5a |
| "is my tune converging?" log analysis | 5.5b |
| Round-robin / gauntlet driver | 5.7 |
| NPS A/B, multi-build pooling | 5.6 |
| Thread-scaling sweep | 5.6 scaling sweep |
| UCI probe / handshake helper | 5.0 `engine inspect` / `check` |
| Result recomputation from PGN | 5.10 |
| Per-engine depth/time from PGN | 5.10 telemetry |
| Affinity, topology, concurrency, seeds, hashing | 5.2, 5.4, 5.8, 5.9 |
| Console log filtering, tee and liveness checks | CLI logging + 5.10 + 5.11 status |
| Book handling and slicing | 5.9 |
| Generic EPD best-move suites | 5.12 |
| PGN self-play corpus generation | 5.4 recipe; no duplicate command |
| Runner/tuner fetching and patching | evaporates — nothing to vendor or patch |

**Residual, and deliberately so — these stay with the engine, forever.** They
depend on the engine's source, build system or internals, so no general harness
can own them:

- building engines, PGO/instruction-set flavours, artifact naming
- choosing comparable compilers, flags and build conditions for A/B binaries
- profiling (sampling profilers, platform trace tooling)
- correctness suites tied to the engine's own move generator or search
- engine-specific diagnostic counters and their readouts
- declarative CLI run files and thin CI/release-policy invocations
- non-UCI evaluation tuning and training-data extraction, labelling/filtering
- baking tuned values into source, if the project prefers that to UCI options

**Success criterion:** after each relevant phase, migrate and compare the
corresponding real workflow. By Phase 9 both validation engines have archived
every replaced generic implementation and retain only declarative/thin policy
glue and the residual list, with no workflow lost. Any exception is recorded
here as either a named generic gap or an intentional project-specific policy.

### 5.15 Front-end protocol

Moved to [`PLAN_GUI.md`](PLAN_GUI.md) §G2 with the GUI programme
(2026-11-20).

---

## S6. Testing requirements — binding

A harness bug is worse than an engine bug, because it is invisible in exactly
the measurement meant to catch it.

1. **Every pure function is unit-tested**, including degenerate inputs. No
   statistical function returns `NaN`/`Inf` without a typed error.
2. **Golden-file parity against vendored fixtures, with an oracle matrix.**
   Fixtures come from public UCI engine versions run through `fastchess` and
   `cutechess-cli`. Commit engine/tool names and versions, executable or source
   hashes, licences/provenance, exact commands and raw logs. Do not anonymise
   away reproducibility. Compare each field only where the external tool
   implements the same model: analytic fixtures are authoritative for every
   formula; fastchess covers compatible pentanomial/normalized outputs; both
   external tools cover their shared logistic/trinomial surface and scheduling.
   The vendored corpus is `tests/fixtures/statistics/`; its per-field oracle
   matrix is binding, so unsupported fields are excluded rather than guessed.
   A documented generator extends the corpus from any engine pair. A
   disagreement is recorded and root-caused, never averaged away.
3. **⛔ The required test suite is hermetic.** CI rejects any required test that
   reads a path outside the repository. Explicitly opt-in real-engine smoke
   tests may consume an environment-provided executable, but are excluded from
   the required suite, have no hard-coded machine path and cannot establish a
   supported-platform or release pass. This keeps every clone independently
   buildable while preserving useful local interoperability checks.
4. **Analytic fixtures** with hand-derived expected values, so correctness does
   not rest on any external tool being right.
5. **Property-based tests** for statistics and the SPSA schedule.
6. **Integration tests with a cross-platform stub engine.** The CLI exposes
   `self-test` and internally spawns its own hidden deterministic UCI-stub mode.
   This exercises the exact published artifact without shipping a second public
   executable. Test-only fault modes replace current Windows-only shell stubs.
7. **Fault injection:** crash at handshake / mid-search / on quit; timeout;
   illegal move; never answering `isready`; garbage or an over-limit line on
   stdout; stdout/stderr flood; ignored `quit`; descendant process; artifact
   write failure. Each must produce a specific tested outcome, remain bounded,
   leave no owned process behind and never be silently absorbed into a result.
8. **Determinism:** same seed and stubs ⇒ same pairings, opening order and final
   statistics, on every platform.
9. **Durable-run suite** (S5.11) against every long command.
10. **Calibration is optional end-to-end evidence**, not a CI or user
    prerequisite; its outcome classification is tested deterministically.
11. **CI matrix: Windows, Linux, macOS × debug and optimized.** Debug is not
    optional — a debug build is far slower, a CI runner slower again, and that
    combination is exactly how a flat-timeout test passes locally for months and
    fails on a runner. The optimized leg runs the `ci-release` profile: the
    shipped release profile without the distribution-only LTO and single
    codegen unit, which change nothing the suite can observe and cost minutes
    across forty test binaries. Each matrix leg carries its own build cache;
    sharing one lets the legs race to save it and leaves the loser permanently
    cold.
12. **No new `clippy` warnings**; the workspace lint wall stays at zero.
13. **Architecture tests enforce S4:** dependency inspection rejects GUI
    dependencies in the CLI and outward framework dependencies in inner crates;
    application tests use in-memory/fake ports; no CLI integration test reads
    GUI application directories.
14. **Published-artifact smoke tests** run `--version`, `--help`, `self-test`
    and one deterministic JSON-mode workflow from the packaged CLI, headlessly.

---

## S7. Multi-platform requirements

Windows, Linux, macOS — all first-class, x64 and arm64 where the release
pipeline already builds them.

Divergences to handle explicitly, each with a test or a documented fallback: CPU
topology and affinity (5.2; macOS may be advisory-only); executable suffix and
path separators; process spawn/kill semantics; symlink and permission handling
for engine binaries; high-resolution timing; file locking on the store; line
endings in PGN/EPD parsing.

**Rule:** platform support requires the full test suite and documented
capability/fallback behaviour there. Calibration results describe one machine
and configuration; they never determine whether an operating system is
supported.

---

## S8. Requests

The CLI is taken forward by requests: reports and requests from projects
using it, and the maintainer's own. Each request becomes one numbered step
here with its regression tests. Steps are numbered 1, 2, 3, … in the order
they are recorded and keep their number once given, done or refused (the
maintainer moved the 0.6.0 release last and renumbered 2–9 on 2026-11-20,
before work on any of them began); a step's text names the request it
answers. A request for a project's threshold or verdict is refused, and the
figures it needs are offered instead (S3, *Numbers, not verdicts*). The work
before this numbering — Phases 0–10 and the requests 12.1–12.11 — is in the
records (*History*).

A step changes no statistic and breaks no run-file schema or run-directory
layout unless its text says so; one that does is a minor release, said in
the changelog, never a patch. Added fields — a checkpoint's
`run_elapsed_seconds`, a JSON value's `resume`, a run record's
`seeded_from` — are compatible in both directions and do not count as
format changes. A step that changes what an engine receives or how a game
is played repeats the oracle replay and parity checks and says so in the
changelog. Small steps may share one branch and one pull request; a large
one has its own. Which steps ship in a release is the maintainer's choice.

### Capability classes

Each step carries a stable **capability class** in its head in this file,
which `GUIDE.md`'s generated board shows; `GUIDE.md`'s "Current model
mapping" table is the single maintainer-edited source that maps classes to
the current Claude model and thinking mode. `PLAN_GUI.md` uses the same
classes. The classes are the ones the Rarog repository uses, so one system
serves every repository the maintainer works in. They are task-risk
judgements, not part of the product contract, and never a measured ranking.

| Class | Required capability | Typical use here |
|---|---|---|
| `R3` | Frontier causal/architecture research | none scheduled; reserved for an open architecture question with no bounded answer |
| `R2` | Bounded correctness-sensitive reasoning | definitions pinned against a reference, a design with a known question, ADRs |
| `I2` | Difficult implementation | scheduling, durability, concurrency and cross-platform correctness |
| `I1` | Well-specified implementation | generators and queries built to a written specification, policy branches with a test each, removals with an exact end state |
| `M` | Mechanical documentation/provenance | hand-overs, pointers, changelog and record rows |
| `V` | Verification/measurement | conformance runs, budget measurements, release acceptance |

If an `I1`, `M` or `V` step exposes a material design choice not resolved by
this plan, stop that step and continue it as `R2` rather than improvising the
missing contract; a recorded class is never silently downgraded. When
reporting the next step, name its class and recommend the mapped model and
mode (`Claude: <model> — <mode>`) with a brief reason; the recommendation
never changes the active model by itself.

### Order of work

The open steps in the order they are taken, which is not always their
numbering. `GUIDE.md`'s board reads this table, and its **Now** is the first
row; a finished step leaves the table in the commit that finishes it.

| Step | Waits for |
|---|---|
| 9 | steps 5–8 and 16, and the maintainer's release |

### History — CLOSED

Phases 0–10 built, accepted and corrected the CLI and published CLI 0.1.0;
the engine projects' requests 12.1–12.11 followed, published as CLI
0.2.0–0.5.0 and, from 12.5, on `master` for 0.6.0. Evidence:
[Phases 0–9](docs/architecture/phases-0-9-record.md),
[Phase 10](docs/architecture/phase-10-record.md),
[requests 12.1–12.11](docs/architecture/requests-record.md), the phase exit
documents and the [ADRs](docs/architecture/adr/README.md).

- **Phase 0 — Audit and target architecture.** Current-state audit, Clean
  Architecture target, ADRs 0001–0008, the
  one-repository/independent-release model and the Colosseum naming decision
  (0.1–0.8). Evidence: [record](docs/architecture/phases-0-9-record.md), the
  Phase 0 architecture documents (in history at `56cbd00`),
  [ADRs](docs/architecture/adr/README.md).
- **Phase 1 — Statistics core.** Pentanomial statistics and normalized Elo
  in `colosseum-core`, the analytic and external oracle fixture corpus, the
  hermetic required suite (1.1–1.9). Evidence:
  [record](docs/architecture/phases-0-9-record.md),
  `tests/fixtures/statistics/`.
- **Phase 2 — Boundaries and the CLI package.** Boundary migration (runtime
  participant, application ports), the independently versioned
  `colosseum-cli` package, run files, run records, run directories,
  `self-test`, `status` (2.1–2.10). Evidence:
  [exit](docs/architecture/phase-2-exit.md).
- **Phase 3 — Topology and placement.** OS topology adapters, deterministic
  placement, hard affinity where the OS allows it, `capabilities` (3.1–3.8).
  Evidence: [exit](docs/architecture/phase-3-exit.md).
- **Phase 4A — Fixed-match runner.** Fixed-match runner with explicit clock
  accounting, typed engine faults, books and durability (4A.1–4A.8).
  Evidence: [exit](docs/architecture/phase-4a-exit.md).
- **Phase 4B — SPRT and parity.** Pair-atomic capped SPRT, oracle replay and
  live parity against fastchess and cutechess (4B.1–4B.6). Evidence:
  [exit](docs/architecture/phase-4b-exit.md).
- **Phase 4C — Calibration.** Optional identical-binary calibration
  (4C.1–4C.3). Evidence: [exit](docs/architecture/phase-4c-exit.md).
- **Phase 5 — SPSA.** SPSA kernel and driver, `spsa plan`, `spsa status`,
  `sprt --apply` (5.1–5.10). Evidence:
  [exit](docs/architecture/phase-5-exit.md).
- **Phase 6 — Measurement tools.** `nps` and scaling sweeps, `book` tools,
  `stats` replay and planning, `suite` (6.1–6.9). Evidence:
  [exit](docs/architecture/phase-6-exit.md).
- **Phase 7 — Tournaments.** Round-robin and gauntlet tournaments with joint
  or anchored ML ratings, matching the GUI on a frozen fixture (7.1–7.3).
  Evidence: [exit](docs/architecture/phase-7-exit.md).
- **Phase 8 — Parity and gap decisions.** Parity repeated on the candidate,
  ponder adopted, remaining gaps decided (8.1–8.3). Evidence:
  [exit](docs/architecture/phase-8-exit.md),
  [parity](docs/architecture/phase-8-parity.md),
  [gaps](docs/architecture/phase-8-gap-decisions.md).
- **Phase 9 — Naming, documentation and release acceptance.** Naming
  retained (ADR-0009), versioned `docs/cli/` with a generated reference
  (ADR-0010), README, candidate bundle, coverage and usability acceptance,
  release acceptance of the step 9.7 candidate (9.0–9.7). Evidence:
  [9.4](docs/architecture/phase-9.4-candidate.md),
  [9.5](docs/architecture/phase-9.5-coverage.md),
  [9.6](docs/architecture/phase-9.6-usability.md),
  [9.7](docs/architecture/phase-9.7-release-acceptance.md).
- **Phase 10 — First-release corrections.** First-release corrections and
  release preparation (10.1–10.10): adjudication off by default, class-aware
  placement, PGN annotations, the final-centre SPSA estimator, graceful
  stop, the slot pool, the arrival-stamped clock model and journal, fault
  allowance, persistent engines per slot, real-engine qualification and
  symmetry, the adoption-audit corrections, the unscorable exclusion, the
  versions and tag contract, one build entry point, the user documentation
  and the acceptance repeat. 10.9m rejected (the forfeits were an engine
  defect); 10.9h and 10.9p deferred, 10.9t reopened as requests step 4;
  10.9g's two maintainer probes owed and not blocking. Evidence:
  [record](docs/architecture/phase-10-record.md),
  [qualification](docs/architecture/phase-10-qualification.md),
  [parity](docs/architecture/phase-8-parity.md).
- **Requests 12.1–12.11.** Tooling notes from the first adoption, `spsa
  history`, `spsa --seed-from`, the warning when a command-line list
  replaces a run file's (CLI 0.2.0); an unparsable start position refused,
  the time to an SPSA stop point, `winc`/`binc` from each side's control, a
  fixed match's paired score kept, EPD move counters, node-budget figures
  and `spsa read` (for 0.6.0). Evidence:
  [record](docs/architecture/requests-record.md).

Facts from those phases that still govern new work:

- The CLI's public contract is S5; the required suite is hermetic (S6.3);
  every game-playing change repeats the oracle replay and parity matrix
  (`GUIDE.md`, recurring procedures).
- Adjudication is off unless asked for; `--engine-processes per-slot` is the
  default for every command, tournaments and gauntlets included since CLI
  0.3.0 ([record](docs/architecture/cli-0.3.0-record.md)), with `per-game`
  for engines that leak state across `ucinewgame`; pre-10.9g run
  directories are refused; Chess960 is refused.
- A game the runner could not play is unscorable: it is excluded from
  standings, ratings and the PGN export, and re-queued on the next start.
- `cargo xtask build|package|release-check cli` is the one build entry
  point, and the release workflow calls it. Artifacts are
  `colosseum-cli-<version>-<windows|linux|macos>-<x64|arm64>`; tags are
  plain `v<semver>` (ADR-0012, revised 2026-11-14); a release is published
  only from a commit reachable from `master` (or a patch line from its
  `vX.Y.0`), and one from `master` claims Latest; no `SHA256SUMS` is
  published.
- 10(w) was closed as rejected: the forfeits it studied were an engine
  defect, not the harness.

### Requests

- **1 Keep the CLI general — `R2`, then `I1`, DONE 2026-11-20.** The
  maintainer's request of 2026-11-20: keep only what is general to any
  engine project, and for anything specific to one give the figures, so the
  project computes its own verdict and sets its own thresholds (S3,
  *Numbers, not verdicts*). Done:
  - `sprt --preset gainer|simplify` removed: a test states its model, both
    hypotheses and both error rates. The design keeps a `bundle` field that
    is always `null`, so a design without a preset hashes as it did before
    and its interrupted run still resumes (a dry run's configuration hash
    equals `master`'s before the change); a run started with a preset is
    refused on resume.
  - `spsa status` reports figures in place of its four heuristics (20%
    bound contact, 1% movement, 1% stability, the 0.5 perturbation flag):
    the bound-contact share, and the net movement and the latest third's
    span as shares of the range (status schema 2).
  - `spsa read`, unreleased, reports figures only: `live`, `over_line`,
    `familywise_line`, the rails, `clamped_over_one_percent`, the floors
    and the forecast are removed, with `--family-alpha`, `--excess-sd` and
    `--forecast-span`; each knob's outward `z` points toward its nearer
    bound, and the standard error is reported at the top level. The
    agreement test applies the reference's own lines to the figures and
    reaches its verdicts on all five recorded tunes. AS 241, used only for
    the line, is removed.
  - Code with no caller removed: the openings preview and
    `is_tablebase_option`. The runner's live-game state and
    `performance_rating` stay until `PLAN_GUI.md` step A decides.
  - Planned work: Rarog request 8 (12.17) refused as 10; 12.15's wait
    refused as 12 and its measurement kept as 6.
  - Documents: the plan split into this requests plan and `PLAN_GUI.md`
    with `GUIDE_GUI.md`, both renumbered; `tools/guide_board.py` generates
    both boards; the finished requests moved to `requests-record.md`; the
    architecture documents describing the repository before the split
    removed (in history at `56cbd00`).

  Checks: the full suite (602 tests), clippy, `colosseum-docs --check` and
  both boards current; `spsa read` on Basilisk's b54 run directory gives
  the same figures as before. Nothing changes how a game is played, so no
  oracle replay or parity check applies.
- **2 Refactor and simplify `colosseum-cli` — `R2`, then `I2`, DONE
  2026-11-22.** The maintainer's request of 2026-11-20, taken while the CLI's
  functions are simplified and generalised. The crate is about 28,000 of the
  workspace's 53,000 lines: `composition/spsa.rs` alone is 3,100,
  `match_runner.rs` 2,000 and `stats_replay.rs` 1,800, and `match`, `sprt`,
  `calibrate`, `spsa` and `tournament` each resolve the same engine, clock,
  adjudication, placement and book conditions and drive the same launch,
  slot, journal and progress machinery in their own way. The `R2` part
  measures — module sizes, duplicated paths, what each driver shares — and
  proposes slices, each a behaviour-preserving refactor in its own commit:
  no output, flag, run-file key, run-directory byte, statistic or exit code
  changes. Candidates: one resolver for the per-side conditions every
  game-playing command shares; one durable-run skeleton (directory, record,
  journal, checkpoint, progress, stop) for the four drivers;
  `composition/spsa.rs` split by concern; duplicated helpers and dead code
  removed. The `I2` part implements the slices the maintainer accepts.
  **Exit:** the accepted slices landed, with before-and-after sizes recorded
  here; the required suite, `colosseum-docs --check`, the oracle replay and
  the parity matrix unchanged.

  **The `R2` part, 2026-11-22: measured, and slices proposed; the
  maintainer accepted all nine the same day**, with fastchess and cutechess,
  which solve the same problems, to be read for reference. The three
  findings below the maintainer took as steps 13–15 the same day.

  *Sizes before* (lines in `src/`, inline unit tests included): the
  workspace 52,691 — `colosseum-cli` 27,788, `colosseum-engine` 8,951,
  `colosseum-core` 6,641, `colosseum-application` 6,603, `colosseum-uci`
  2,708 — and `colosseum-cli`'s integration tests 10,169. The largest CLI
  files: `composition/spsa.rs` 3,108 (`run_spsa_command` alone 738),
  `match_runner.rs` 2,016, `stats_replay.rs` 1,799, `composition/sprt.rs`
  1,292 (`run_sprt` 525), `composition/tournament.rs` 1,288
  (`run_tournament_command` 557), `spsa_driver.rs` 1,155,
  `pgn_telemetry.rs` 1,007, `composition/shared.rs` 977, `config.rs` 961,
  `composition/match_command.rs` 828 (`run_match` 421). The required suite:
  602 passed.

  *What is shared already.* The run file is expanded into the command line
  before parsing, once for every command (`run_file::expand_arguments`);
  every game goes through `match_runner`'s slot pool, kept-engine store and
  `play_game`, and the runner alone decides which engines are kept; every
  durable write goes through `RunWriter`'s one queue. The driver layer is
  mostly shared. The duplication sits one layer up, in the five command
  functions and their four durable observers:
  - Conditions: the "book order/start/plies require --book" guard, the
    master-seed resume, the `OpeningBook` and openings, placement and the
    execution plan, five copies each; the paired time controls and the
    two-engine resolution, three; adjudication, a shared helper copied
    again in `spsa` and `tournament`. About 480 lines, with 79 arms of
    `configuration error: …` and exit 2.
  - The durable run: four observers (about 660 lines) repeating the append,
    the checkpoint cadence and the finish; five progress loops; four
    prologues (directory, journal, writer, incidents, recorder); four
    slot loops of about 30 lines each.
  - Small helpers: hex encoding four times and inline three more; the
    result seen from engine A three times, White's outcome and its
    inversion three more; the engine display name three times identically,
    and twice more differing on an empty file stem.
  - Dead code: `master_seed.rs`'s production half (`ensure_master_seed` and
    its types, superseded by `shared.rs`'s seed resolution) with
    `config.rs`'s seed helpers, about 190 lines; three methods with no
    caller; four helpers only unit tests use; 25 re-exports in `lib.rs`
    nobody uses. Every module is `pub`, so the compiler cannot report any
    of it.

  *What every slice keeps.* The resolved configuration and its hash: each
  command's keys and values (they are sorted — serde_json has no
  `preserve_order` here — so insertion order never mattered, but a renamed
  or added key changes the hash and refuses existing run directories on
  resume). Each command's own argument structs, because their help texts
  differ and the command reference is generated from them. Each command's
  order of checks, which decides the error a user sees first, and its error
  texts. The exit codes (an invalid run is 1 for `match` and `tournament`,
  5 for `sprt`, `spsa` and `calibrate`). The order of the journal and the
  PGN (completion order for `match` and `tournament`, pair order for
  `sprt`, the iteration's batch for `spsa`), each command's PGN tags, the
  order of the final writes (`tournament` writes its results before it
  finishes, the others after) and the stop count logged. Incident file
  names (a tournament game is a nested one-game match, round 1).

  *The slices proposed*, in order, one commit each:
  1. **Pin the bytes first** (tests only). Nothing pins a resolved
     configuration or its hash today. Golden `--dry-run --json` resolved
     configurations and hashes for `match`, `sprt`, `calibrate`, `spsa`,
     `tournament` and the gauntlet plan, with run-file and relative
     working-directory cases; and per driver, a run directory from the
     fixture engine reduced to what must not move — journal records in
     order, PGN tag sets, `run.log` events, the files written and the
     order of the final writes — with times removed. Every later slice
     leaves both unchanged.
  2. **Dead code and visibility.** The dead seed path, the methods with no
     caller and the unused re-exports removed; helpers only tests use moved
     into the tests; `lib.rs`'s modules made `pub(crate)`, with public only
     what `main.rs`, `tools/docs` and the integration tests use, so that
     the compiler reports dead code from then on; stale module comments
     (`spsa_driver.rs`, `match_runner.rs`) corrected. About 250 lines.
  3. **Small shared helpers.** One hex encoder, one result from engine A's
     view (in core: a pair result from White's), one engine display name
     for the three identical copies; the two that differ on an empty stem
     keep their behaviour. About 80 lines.
  4. **One resolver for the shared conditions.** A view of the common flags
     taken from each command's arguments, which stay as they are; one
     function each for the book guard, the seed, one side's time control,
     placement and the plan, the openings and the book, adjudication; and
     a resolved value that writes the seven keys every command names
     alike. Each command gets a `prepare_*` returning `Result<_, String>`,
     as `calibrate` does, printed once as `configuration error: …` with
     exit 2, keeping its order of checks, its notices during resolution
     (`spsa`'s stored horizon, `sprt`'s hash warning), `calibrate`'s missing
     shared-name note, the time-control labels and `spsa`'s `resume
     failed:`. `resolve_match_engine`'s eight arguments become the
     conditions and a side. About 350–400 lines net.
  5. **One durable session and one progress loop.** A session that opens
     the directory, archives on restart, opens the journal and the writer,
     sets the incidents directory, begins or resumes the record and returns
     the resume facts, for `match`, `calibrate`, `sprt` and `tournament`;
     `spsa` keeps its own prologue, whose order differs for a reason (the
     record begins before the journal, the schedule is persisted between).
     One progress loop for all five. About 250 lines.
  6. **One commit path for the observers.** Append (the fault logged, then
     the game), advance (the aggregate, then the checkpoint cadence) and
     finish (checkpoint, extra files, `result.json`, the event) written
     once; the PGN tags and the unit stay each command's. About 100–150
     lines.
  7. **One slot loop.** One function in place of the four task-set
     scaffolds: a unit taken only when a slot is free, results handled on
     the loop task in the order they are joined, abandoning optional
     (`spsa` passes none, as now). About 80 lines; its value is one place
     for the slot and abandon rules. It touches how games are launched, so
     the oracle replay and the parity matrix repeat after it.
  8. **`composition/spsa.rs` split by concern**, after 4–6 have shrunk
     `run_spsa_command`: into `composition/spsa/` — arguments, plan,
     inspection, status, history, seed, arms, trajectory, output, report,
     run — moved verbatim behind re-exports, so no caller changes; then
     `run_spsa_command` in phase functions. No line saving: one 3,100-line
     file becomes files of 100–340.
  9. **Optional.** `match_runner.rs` (openings, execution planning, slots
     and engines, faults, the match) and `stats_replay.rs` (results,
     phases, replay, parsers, report) split the same way behind
     re-exports; the composition modules' glob imports replaced by named
     ones, which breaks three cycles (`match_command` ↔ `calibrate`,
     `spsa` ↔ `spsa_read_command`, `durable` ↔ `stats`); and, outside this
     crate, `colosseum-application`'s nine ports with no implementation
     (`GameExecutor`, `ExecutionPool`, …) removed.

  *Not proposed.* One skeleton for all five commands: it would carry
  `spsa`'s prologue order, the tournament's results before its finish,
  `calibrate`'s early exit and each command's stop as hooks — high risk for
  little. Merged argument structs: the help would change. The suite in the
  skeleton: it shares none of it. Look-alikes that differ in output: the
  two table renderers, `elo_text` against `progress::signed` (`-0.0`
  against `+0.0`), the two pentanomial pairing rules, the atomic writes'
  wording and Windows write-through (their mechanism could be shared later,
  their words kept).

  *Found, and outside a behaviour-preserving refactor* — each a fix of its
  own, taken as steps 13–15 (2026-11-22):
  - `spsa` never abandons its games in flight: `play_mini_match` waits on
    them without the abandon signal, so neither the grace period nor a
    second interrupt ends them, although the CLI prints that it is
    abandoning them and `--stop-grace-secs` documents both.
  - A tournament stopped while its last game is being joined reports
    Cancelled although every game was played; `match` and `sprt` report
    Completed (`match_status`'s guard).
  - `spsa`'s observer adds up faults field by field and leaves out the
    infrastructure count `MatchFaultCounts::absorb` includes. A mini-match
    with an infrastructure fault never commits, so it is probably never
    seen.

  *Landed*, one commit each:
  - Slice 1, 2026-11-22: `tests/cli/golden.rs` (854 lines) with 42 dry-run
    and 6 run-directory golden files under `tests/cli/golden/`. A dry run
    keeps its resolved configuration with the temporary paths replaced, and
    its hash is checked to be the SHA-256 of the configuration's canonical
    bytes, which pins it for any directory; the errors are pinned singly and
    in pairs, so the order of checks is too. A run keeps every file of its
    directory with times, durations, timing-derived figures (speed, harness
    overhead, rates, forecasts), byte offsets and hashes over time-bearing
    bytes removed; a scripted fixture plays legal games (checkmates both
    ways, move-limit draws), and the match keeps the fault path. Stable over
    repeated full-suite runs under parallel load; `docs/DEVELOPMENT.md`
    *Tests* names the bless switch. Suite: 612 passed.
  - Slice 2, 2026-11-22: every module of `colosseum-cli`'s library is
    private; public are only `run` and `command_spec` (the binary and
    `tools/docs`) and the six names the integration tests use
    (`ResolvedConfig`, `built_in_defaults`, `resolve_config`,
    `RunDirectory`, `RunRecorder`, `RunStatus`), so the compiler reports
    dead code from now on. Removed: `master_seed.rs` (superseded by the
    shared seed resolution; its three unit tests with it), `config.rs`'s
    seed helpers and the error only they built, `Participants::key_of`,
    `RunRecorder::record`, `RunWriter::clock` and 25 re-exports; test-only
    accessors (`canonical_json`, `resolve_path`, `append_log`,
    `add_anomaly`) compiled for tests only. The module comments of
    `spsa_driver.rs` and `match_runner.rs` say what the modules do now.
    `src/` 27,788 → 27,576 lines; goldens unchanged; suite 609 passed.
  - Slice 3, 2026-11-22: one hex encoder (`digest::hex`) in place of four
    copies and three inline `{:x}` formats; core's `PairGameResult` reads a
    result from White (`for_white`) and from the other side (`reversed`),
    and `MatchGame::result_for_a` gives engine A's, in place of
    `result_for_engine_a`, `result_for_a`, `result_for_plus` and two copies
    each of `white_outcome` and `invert`; `EngineLaunchSpec::display_name`
    in place of four copies (CLI and application). The two names that keep
    an empty file stem (`sprt.rs`, `spsa_driver.rs`) keep their behaviour.
    CLI `src/` 27,576 → 27,484; goldens unchanged; suite 611 passed.
  - Slice 4, 2026-11-22: `composition/conditions.rs` resolves what the
    game-playing commands share — the book guard, the master seed,
    adjudication, placement with the execution plan, the openings, the
    current directory and the paired path pointers — from a borrowed view
    of each command's own arguments (`SharedFlags`, built by one macro, as
    the five argument structs name the flags alike and keep their own help);
    `MatchConditions` resolves both clocks with pondering, one side's
    engine, and both engines with pondering. `match`, `sprt` and
    `tournament run` resolve in a `prepare_*` returning `Result<_, String>`,
    printed once as `configuration error: …` with exit 2, as `calibrate`
    already did; `spsa` uses the resolvers in place, its phase functions
    waiting for slice 8. Each command keeps its order of checks, notices and
    texts; `resolve_adjudication`, `resolve_match_engine` (and its lint
    allowance) are gone. CLI `src/` 27,484 → 27,266; `match_command.rs`
    828 → 736, `sprt.rs` 1,292 → 1,180, `calibrate.rs` 708 → 604,
    `tournament.rs` 1,288 → 1,200; goldens and the command reference
    unchanged; suite 611 passed.
  - Slice 5, 2026-11-22: `durable.rs` opens a durable run once
    (`open_run`: the directory, the archive notice, the journal) and starts
    it once (`OpenedRun::start`: the writer on the run's clock, failed-game
    incidents, the run record begun or resumed through the writer, the
    workflow), for `match`, `calibrate`, `sprt` and `tournament run`; each
    keeps its own journal step between the two, and builds its observer
    after them (building one writes nothing). `spsa` keeps its own
    prologue, as proposed. One progress loop (`with_progress`) and one
    final-block step (`publish_final`) for all five. Every message and exit
    code is the one it was (string literals compared before and after).
    `with_progress` borrows the run future its caller pinned: taken by
    value, it overflowed the debug build's main-thread stack on Windows.
    Measured: every command needs 898 KB of stack in a Windows debug build,
    before this slice and after, so headroom on the 1 MB main thread is
    about 126 KB; a command's future is 15–19 KB, about 1 KB more after this
    slice. Lines: the commands lose about 115, the session and loop add
    about 160 with their documentation, so CLI `src/` 27,266 → 27,311 — less
    than proposed; the gain is one start-up order instead of four. Goldens
    unchanged; suite 611 passed.
  - Slice 6, 2026-11-22: `DurableOutput<A>` in `durable.rs` is the commit
    path of all four observers (`match` and `calibrate`, `sprt`,
    `tournament`, `spsa`): `append` (the fault in `run.log`, then the
    journal line and the PGN game), `advance` (the aggregate, then a
    checkpoint when the cadence says so), `advance_and_checkpoint` (an
    invalid SPSA iteration, recorded at once), `finish` (the checkpoint, the
    command's own result files through a closure that keeps their order,
    then the last event), and reads of the aggregate for progress. Each
    command keeps its aggregate and checkpoint payload (`RunAggregate`), its
    unit, its PGN tags and its final files; the tournament checks for a
    duplicate game before writing, as it did; SPSA keeps its run record.
    The lock errors read as they did. CLI `src/` 27,311 → 27,343: the
    commit path with its documentation is about 110 lines, the observers
    lose about 80; the gain is one commit order instead of four. Goldens
    unchanged; suite 611 passed.
  - Slice 7, 2026-11-22: `match_runner::run_on_slots` is the slot loop of
    all four drivers, after the hook shape cutechess's `Tournament` and
    fastchess's `BaseTournament` share: `next` is asked for a unit only
    when a slot is free (`None`: stopping, spent, or the driver's rule —
    the SPRT boundary, a tournament's infrastructure fault), `launch` turns
    it into work on the lowest free slot, and `done` handles each finished
    unit on the loop task in join order, after its slot is given back. It
    ends drained, or abandoned when the run's cancellation abandons the
    units in flight; `spsa` passes no cancellation and keeps playing its
    mini-match out, as before (the defect found above stays open). The loop
    returns on an empty task set before it looks at the abandon signal, as
    the four loops did. The drivers keep their units (games, pairs, a
    mini-match's games, a tournament's games), their commit order and their
    status rules; only the three panic texts of an impossible slot
    exhaustion became one. Stack need unchanged (898 KB). CLI `src/`
    27,343 → 27,429: the shared loop and its documentation outweigh the
    four scaffolds; its value is one place for the slot and abandon rules.
    Oracle replay (the suite's statistics fixtures) and goldens unchanged;
    suite 611 passed. The parity matrix, a reference-host run, is owed on
    the final state of this step.
  - Slice 8, 2026-11-22: `composition/spsa.rs` (3,050 lines) is split by
    concern into `composition/spsa/` — `args` 283, `plan` 149, `inspect`
    104, `status` 224, `seed` 105, `arms` 107, `history` 192, `horizon` 117,
    `trajectory` 280, `output` 255, `report` 349, `run_command` 705 — with
    `spsa.rs` keeping the declarations, the re-exports and the unit tests
    (248). Items moved verbatim by `tools/split_module.py`, which refuses an
    item its plan does not place; a moved private item became
    `pub(super)`, and the four fields the tests build were widened the same
    way. `run_spsa_command` then resolves through two phase functions like
    the other commands: `spsa_horizon` (the stored horizon of a resumed run,
    said so, or a new one; it prints its own refusals) and `prepare_spsa`
    (`Result<_, String>`, printed once as `configuration error: …` with
    exit 2), so it is 738 → about 470 lines. String literals unchanged but
    for three that lost the prefix they now get at the one print; command
    reference and goldens unchanged; suite 611 passed. CLI `src/` 27,429 →
    27,512 (module headers and the phase structs).

  - Slice 9, 2026-11-22, in four commits. `colosseum-application`'s ten
    ports with no implementation or caller (`GameExecutor`,
    `ExecutionPool`, `ArtifactSink`, `OpeningSource`, `CpuPlacement`,
    `Clock`, `IdGenerator`, `MasterSeedSource`, `Cancellation`,
    `EngineExecutableResolver`) removed, with an amendment to ADR-0003; the
    desktop repository keeps its own copy of the crate and is untouched. The
    three cycles between composition modules broken: `finish_calibration`
    moved to `calibrate.rs`, `spsa read` became `spsa/read.rs`, and
    `RESULTS_FILE` moved to `stats.rs`. `match_runner.rs` (2,092 lines)
    split into `match_runner/` — `time_control` 45, `slots` 230, `game` 456,
    `faults` 150, `openings` 187, `execution` 197, `fixed` 359, with its
    tests (508) in the parent — and `stats_replay.rs` (1,799) into
    `stats_replay/` — `report` 275, `results` 238, `phases` 102, `replay`
    374, `sources` 312, `pgn` 180, tests 341 — behind re-exports, so no
    caller changed. Every composition module's `use super::*;` replaced by
    named imports from where each name is defined, grouped `std`, external,
    `crate`; `composition.rs` keeps only what it uses itself (its 65 lines of
    pass-through imports gone, 455 → 415). No module of `composition` is
    reached by a glob any more but for `spsa.rs`'s re-exports of its own
    children. The import lists cost about 400 lines. String literals,
    goldens and the command reference unchanged; suite 611 passed.

  *Sizes after* (lines in `src/`, inline unit tests included; before in
  brackets): `colosseum-cli` 28,001 (27,788), `colosseum-application`
  6,538 (6,603), `colosseum-core` 6,681 (6,641), `colosseum-engine` 8,951
  and `colosseum-uci` 2,708 (unchanged); `colosseum-cli`'s integration
  tests 11,024 (10,169), the golden tests. The CLI crate is about the
  size it was: some 470 lines of dead and duplicated code left it, and the
  shared machinery with its documentation, the module headers of the
  splits and the explicit imports came in. What changed is its shape. The
  largest file is 1,196 lines (`composition/tournament.rs`; was 3,108,
  `composition/spsa.rs`), and no file is over 1,500 (three were). The
  longest functions: `run_spsa_command` 443 (738), `run_sprt` 271 (525),
  `run_calibration` 270 (300), `run_tournament_command` 259 (557),
  `run_match` 230 (421). Conditions resolve in one module, durable runs
  start, commit and report progress through one session, one commit path
  and one progress loop, and every driver runs its units through one slot
  loop.

  Checks: the required suite (611 passed, 610 in `ci-release`), clippy,
  `colosseum-docs --check` and both boards current; the oracle replay (the
  suite's statistics fixtures) passes, and the goldens show no run
  directory, configuration or output byte moved. The parity matrix was
  repeated on the final state on the maintainer's development machine
  (`docs/architecture/phase-8-parity.md`, 2026-11-22). That machine has
  FastChess but not Cute Chess or the recorded Rarog build, so every arm
  used Rarog 2.3.2. The FastChess transcript is the recorded one. The
  Colosseum arm, built before the refactor (`56f14ea`) and after it, gives
  the recorded observation both times, with run directories identical but
  for timing. The recorded Colosseum command named `--preset gainer`, which
  step 1 removed, so the record now gives a repeat command with the design
  written out.

  Review before the pull request, 2026-12-14: the goldens, recorded on
  Windows, failed on Linux, where an engine process's held time, kernel
  time and page faults are not read. They also kept two things a busy host
  changes: the counts of searches held over 10 and 25 ms, and the PGN's
  line breaks, which move with a search time's digits. The comparison now
  leaves these out; nothing the CLI writes changed. The tests of kept
  engines count handshakes instead of process identifiers, and seven doc
  comments the import rewrite had left above a `use` line are back on
  their items. The suite passes on Windows and on Linux (Ubuntu 24.04),
  debug and `ci-release`; macOS first runs in the pull request.
- **3 Moves-per-period time controls — `I2`, DONE 2026-12-14.** Rarog
  request 4 (was 12.12).
  Per side, N moves in T, repeating, with an optional increment. A second
  request for it came on 2026-11-30, from a project whose engine has never
  played at CCRL's 40/15, which sends `movestogo`. Stockfish fixed time
  losses at cyclic controls in 2026-09 (its commit `4d65257b`, 557 timeouts
  at 40/1 before the fix, by the request's account), so the mode needs its
  own testing; the project runs these reads on FastChess (`tc=40/10`)
  meanwhile. It is the one experiment family an engine cannot run through
  the CLI today.
  - *Options.* `--a-moves-per-period 40 --a-base-ms 10000`, with
    `--a-increment-ms` if wanted, and the same for B; `--moves-per-period`
    where a command has one clock (`spsa`, `tournament run`, the gauntlet).
    Run files take the same keys. Every game-playing command — `match`,
    `sprt`, `calibrate`, `spsa`, `tournament run` and the gauntlet — takes
    it through the one clock resolver step 2 left.
  - *The clock.* When a side completes a period, the period's time is added
    to what it has left, so unused time carries over; an increment is added
    after every move. The mover's `go` carries `wtime` and `btime` (with
    `winc` and `binc`) and `movestogo`, its own moves left in its current
    period. FastChess 1.8.0-alpha counts it so (checked 2026-11-30 at
    `4/1+0.05`: each side's `movestogo` runs 4 down to 1, then the period's
    second is added to what it had left).
  - *What shows it.* The resolved configuration and `--dry-run --json`
    carry the control as a new time-control variant (the moves, the
    period's time, the increment), added after the existing variants so
    every existing configuration keeps its bytes and hash and its
    interrupted run still resumes. The PGN `TimeControl` tag gives the
    standard form in seconds, as FastChess writes it (`40/10`,
    `40/10+0.1`). A forfeit's forensic in `failed-games/` shows each
    search's `movestogo` beside its clock and deadline.
  - *Settled with the maintainer, 2026-12-14.* The `TimeControl` tag takes
    the standard form for every control, not only the new one, and two
    sides whose controls differ get `WhiteTimeControl` and
    `BlackTimeControl`, as FastChess writes them. A fixed time per move is
    FastChess's `0.1/move`; nodes and depth are `-`, with the depth in tags
    of its own beside the node budget's. A cyclic side may face a
    non-cyclic one. Outside this step: FastChess gives each side one increment
    before its first move (`wtime 1050` at `4/1+0.05`) and Colosseum does
    not, for every incremental control.

  Tests: at `10/5` each side receives `movestogo 10` on its first move and
  `1` on its tenth, and on its eleventh `movestogo 10` with what it had
  left plus 5 s; a side that runs out on the move completing a period
  forfeits, the period's time not yet added; an existing run file's dry
  run keeps its hash. Check: a fixture engine logging its `go` lines gets
  the same `movestogo` sequence from Colosseum as from FastChess at the
  same control, and the games carry the same `TimeControl` tag.

  Done. `TimeControl::MovesPerPeriod` holds the rules (`moves_to_go`,
  `credit_after`, `pgn_value`), the runner's clocks count each side's
  accepted moves, and `resolve_time_control` takes one struct of flags.
  - Tests: the count, the carry-over and the forfeit on a period's last
    move in `time.rs` and `runner.rs`; `tests/cli/moves_per_period.rs` reads
    every `go` from the engines' logs at `10/5`, plays a cyclic side against
    an incremental one in both colours, forfeits a period's last move and
    reads its forensic, and takes the flags in every game-playing command
    and a run file.
  - Existing configurations: the golden dry runs, hashes included, are
    unchanged. The golden run directories differ only in the `TimeControl`
    tag and the new depth tags.
  - FastChess 1.8.0-alpha, the fixture logging its `go` lines, twelve moves
    a side at `10/5`, `40/10+0.1` and `4/1+0.05`: both engines' `movestogo`
    sequences and the games' `TimeControl` tags are the same. The clocks
    differ by the increment FastChess gives before the first move, as noted
    above.
  - The `go` of every existing control is unchanged, so the parity matrix,
    which plays depth 1, has nothing new to compare; the oracle replay is
    the required suite's statistics fixtures.
  - Outside this repository: Basilisk's `replay_games.py` parses only the
    old tag and needs the new form before it reads a 0.6.0 PGN. Its
    `loss_by_cell.py` and Rarog's `loss_table.py` read both forms, but not
    sides with different controls.
- **4 SPSA without an iteration barrier — `R3`, then `I2`, DONE 2026-12-15.** Rarog request 1
  (was 12.13). Reopens 10.9t
  ([record](docs/architecture/phase-10-record.md), item (ad)) on Rarog's
  evidence (RAR-M88): tunes filled 80% of their slots against 98% for
  matches on the same slots, engine and clock, because an iteration lasts as
  long as its slowest slot; about 1.24× the games per hour are available.
  The research part, raised to `R3` by the maintainer (2026-12-15), chooses
  between (ad)'s overlapped iterations (one update
  stale, applied strictly in order) and a per-pair update as results arrive,
  and records it. Whatever is chosen keeps exact replay — the journal
  records for each unit the perturbation it played, the centre it was played
  at, and the order updates were applied — resume from the run directory,
  the gain schedule stated per update (scaled in the run file if the unit
  changes), the synchronous mode, unchanged, as an option, and the SPSA
  reads (`spsa read`, record 12.11), with the unit stated. (ad)'s
  fit-quality evidence is required before it becomes the default. Check:
  under RAR-M88's conditions slot fill above 95% and at least 1.15× its
  games per hour; a synchronous run identical to 0.5.0's. 10.9p stays
  deferred behind it.

  **Decided (`R3`, 2026-12-15):** overlapped iterations at a fixed lag,
  `--overlap L`, default 0 (by rule since step 17). Iteration `k`'s arms stand on
  the centre after
  `max(0, k − L)` updates, a function of `k` and `L` alone; updates are
  applied in iteration order from whole mini-matches; a game of iteration
  `k` is launched once iteration `k − L − 1` is committed, in game-number
  order. The iteration stays the unit of the schedule, the journal, the
  reads and every stop. A per-pair update is this mechanism at two games an
  iteration, and applying results as they arrive is declined: the same
  staleness, no slot time gained, and a tune that results alone no longer
  rebuild. The definitions, the reasons and the evidence are in
  [`spsa-overlap-decision.md`](docs/architecture/spsa-overlap-decision.md):
  on a recorded 1,529-iteration tune one update moves a centre by 0.67% of
  its perturbation in the mean; the zero-game study (item (ad)'s first
  requirement) finds no cost at lags 1 to 4 on five surfaces, the largest
  difference a hundredth of the spread between seeds; and that tune's own
  game spans, laid out under the rule, read 5,957 games an hour against
  4,726 (1.26×) at full slots. The implementation (`I2`) follows that
  document, and its *Verification* list is this step's exit evidence; items
  6 and 7 are real-machine runs. Item (ad)'s recovery tune is still owed
  before the default may change.

  **Implementation evidence (`I2`, 2026-12-15, branch
  `spsa-without-barrier`; items 6 and 7 owed):** `SpsaRunSettings` carries
  `overlap`, serialized only when non-zero, so the constructors and every
  synchronous artifact mean and read as before. `SpsaTuningState` keeps the
  newest `L + 1` centres, prepares any iteration up to `L` ahead on
  `θ[b(k)]` (`prepare`), and commits strictly in order, refusing an
  out-of-order commit, an iteration already committed and one beyond the
  window, and recomputing each commit's prepared arms. `run_spsa` is one
  slot loop over the tune: its `next` launches the lowest unlaunched game the
  rule allows, its `done` reassembles pairs per iteration and commits each
  whole iteration once every earlier one has; `run_on_slots` now aborts and
  awaits the units in flight on any early end, so a void tune or a failed
  write leaves no game alive. The resolved configuration takes `--overlap`
  (run-file key `overlap`); a resume uses the stored one, says so, and
  refuses an explicit other one naming both. The replay refuses a journal
  whose `center_updates` disagree with the rule. Clamp counts and
  `clamp_share` rebuild the arms on `θ[b(k)]`; `spsa status`, `history`,
  `read` and the report state a non-zero overlap; `spsa plan --overlap` and
  the dry run give `L + 1`, `(L + 1) × G`, whether that is twice the slots,
  the smallest overlap (at least 1) that is, and at such an overlap a wall
  time of games × seconds over slots, in place of the wave shape.
  Verification 1–5: the whole suite passes with no assertion, expected value
  or golden file changed; a synchronous run's files, configuration and hash
  carry no trace of the overlap (`spsa_overlap.rs`); driver tests on a
  paused clock with games whose results depend on their arms check, over
  adversarial and randomised completion orders, the recurrence computed from
  the kernel alone, at most `L + 1` iterations in flight, launches in number
  order, one game per slot and whole iterations journalled in order once;
  staged stop, interrupt, unit budget, grace expiry, second interrupt and a
  journal cut by a kill each resume to the uninterrupted tune; a void tune
  journals its invalid iteration and nothing behind it, with no game alive;
  a wrong `center_updates` is refused. Item 6's mechanism shows in a
  fixture-engine run at overlap 1: iterations begin before the previous one
  ends, no slot holds two games, and slot fill exceeds overlap 0's. On two
  stub-engine tunes of 72 uneven games (6 an iteration, 4 slots)
  `tools/spsa_slot_fill.py` measured a slot fill of 0.721 at overlap 0 and
  0.976 at overlap 1, and each run's replay of its own spans under its own
  rule gives 0.724 and 0.978: the driver launches as the rule the study
  replayed.

  **Exit evidence (2026-12-15, the review and items 6 and 7;
  [results](docs/architecture/spsa-overlap-decision.md)):** on Rarog's
  prepared `e17fit` tune (15 slots, `3+0.03`, 30 games an iteration, 510
  games a run, four runs alternated) overlap 1 filled 97.0% and 98.3% of its
  slots against 79.0% and 80.7%, and played 5,601 and 5,749 games an hour
  against 4,502 and 4,679: 1.244 and 1.229 times the synchronous run before
  it, with no fault and no time loss in 2,040 games. Against RAR-M88's
  4,864, measured on another binary, that is 1.152 and 1.182 by game spans,
  and 1.150 and 1.180 by a stopwatch round the whole process: the first run
  on the 1.15 line, the second past it. A synchronous tune from this build
  equals `master`'s in its configuration hash and every artifact but clock
  and slot fields, and on a copy of a recorded 0.5.0 tune of 1,529
  iterations `spsa history --csv` equals the 0.5.0 build's byte for byte.
  From outside the code, a logging engine was sent exactly the arms on
  `θ[b(k)]` in every game at overlap 0, 1, 2 and 5, and a tune killed three
  times and resumed ended as the uninterrupted one. The default stayed 0
  at this step; step 17 changed it.
- **5 Placement for engines with more than one thread — `I2`, DONE
  2026-12-15.** Rarog
  request 5 (was 12.14). An automatic slot holds both SMT siblings of its
  cores, and Windows packs a four-thread engine onto two or three cores'
  siblings in it (Rarog's 4T/1T ratio read 2.5–2.7 against 4.03
  sibling-free). When any engine in a slot runs more than one thread,
  `--placement auto` gives the slot one logical CPU per physical core and no
  sibling; the resolved configuration names the policy applied. Tests on
  synthetic topologies; Rarog's 4T/1T ratio near 4 is the field check. 10.9h
  stays deferred.

  Done. `CpuPlacementPolicy::Auto` carries a `SiblingPolicy`; with
  `one-logical-cpu-per-core` each selected core keeps its lowest-numbered
  allowed logical CPU, the sibling an explicit sibling-free list names, while
  the headroom stays whole cores. `placement_for_engines` sets it when any
  hosted engine's thread option (`is_thread_option`) is set above 1: both
  engines of a `match`, `sprt` or `calibrate`, every participant of a
  tournament or gauntlet, and an `spsa` engine planned with a tuned thread
  count at its maximum, as a tuned Hash already was. Off and explicit lists
  are unchanged. An engine with the option unset counts as one thread: its
  default is the engine's, unknown to the harness.
  - Tests: `placement.rs` on synthetic SMT topologies, shared and disjoint,
    a restricted allowed set keeping the upper sibling, a host without SMT
    unchanged, and the policy's serialization; `match_runner.rs` through
    `plan_execution_on` on a 16-core SMT host for either engine at four
    threads, a string count, unset and one-thread options, an explicit list
    kept, and a tournament's participants.
  - Existing configurations: the policy is written only when it applies
    (`siblings`, skipped when `all-siblings`), so every one-thread
    configuration keeps its bytes and hash; the golden dry runs and run
    directories are unchanged. A multi-thread `auto` run started earlier is
    refused on resume, as its CPUs change.
  - This host (5950X, 16 cores, 32 logical CPUs): the dry run of a 1T against
    4T `match` at `--concurrency 3 --cores-per-game 4 --placement auto`
    resolves to slots 2,4,6,8 / 16,18,20,22 / 24,26,28,30, RAR-M82's own
    explicit list; at 1T against 1T to the same cores with both siblings.
  - Field check here, 2026-12-15, idle host: Rarog `e164-pext-pgo` at one
    thread against itself at four, Hash 256 each, `10+0.1`, six games,
    `--concurrency 3 --cores-per-game 4 --placement auto`, seed 101, NPS as
    each side's nodes over its search time from the PGN comments. This
    branch, sibling-free: 4T/1T **4.04** (2.80 and 11.34 Mnps). The `master`
    build at `566cca9`, with siblings: 4.00 (2.92 and 11.66 Mnps), so six
    games on this binary did not reproduce RAR-M81's packing; the change is
    read on its placement, and Rarog's longer read in its own harness stays
    the field check of record.
  - What an engine receives and every one-thread allocation are unchanged,
    so the parity matrix has nothing new to compare; the oracle replay is
    the required suite's statistics fixtures. The `nps --scale-threads`
    sweep pins whole cores with their siblings on its own path and is not
    `--placement auto`; it is outside this step.
- **6 Host load, measured and reported — `R2`, then `I2`, DONE
  2026-12-16.** Rarog requests
  6 and 10, one sampler (was 12.15). The CLI alone knows the run's game
  CPUs and has the per-platform adapters, so the measurement is the CLI's.
  Whether a busy host is worth waiting for, or a game worth discarding, is
  the client's, so the CLI keeps no threshold (S3, *Numbers, not
  verdicts*); the wait is refused as 12. The definitions, the evidence and
  each platform's sources are in
  [`host-load-measurement.md`](docs/architecture/host-load-measurement.md).
  - *One sampler.* Off the game path, every 500 ms, each logical CPU's busy
    time and the CPU time of the run's engine processes and of every
    process they start. A slot's share outside the run over an interval is
    its covered CPUs' busy time less its engines' time, over the covered
    CPUs' time; a slot covers its CPUs and every SMT sibling of them that is
    in no slot, which carries no engine of the run. With placement off, and
    on macOS, where engines are not confined, the one group is every allowed
    CPU and every engine. Windows, Linux and macOS each have an adapter.
  - *A query.* `colosseum-cli host-load [--window S] [--cpus <list>]
    [--json]` is read-only. It reads each logical CPU's busy share over the
    window, the mean and the highest 500 ms interval, and with a run file or
    command line each slot's covered CPUs and their figures. A client can
    decide before it launches anything, and no client needs its own per-OS
    sampler.
  - *The start reading.* Before the first game, every run reads its covered
    CPUs over `--idle-window` (default 3 s, long enough to absorb a desktop
    application's bursts): each CPU's busy share, which is its share outside
    the run because nothing of the run runs yet, and each slot's, the mean
    and the highest interval, in the run record and the `--json` output, so
    a start is never unrecorded.
  - *During the run.* Each game's journal record carries the highest share
    outside the run its slot reached in any interval overlapping the game,
    and the run record and `status` keep each slot's figures over the run
    (time-weighted mean, 95th percentile, maximum). A client flags or
    discards games by its own threshold. A run never changes its own pace,
    so its timing stays comparable.
  - Run files take the same keys; none of them is part of the run's
    identity.

  **The `R2` part, 2026-12-15: measured; the maintainer accepted the
  contract above on 2026-12-16.** No platform splits a process's CPU time
  per CPU without privileged kernel tracing, and the scheduler moves an
  engine's threads within its slot (79/26% then 61/45% of two siblings in
  successive half-seconds), so the first text's figure per game CPU during
  the run does not exist. A slot's share outside the run is exact where
  engines are confined: in real games with planted loads, Windows read
  49.3–53.1% for an expected 50% and 24.8–25.1% for 25%, and a 5% burst
  never below 5.0%; Linux, in WSL 2, 49–51% and 24–26%. A free sibling's
  load is invisible to the slot's own CPUs (0.0–0.7% while it was 100%
  busy) yet cost a one-thread engine 32% of its speed, hence the covered
  CPUs. At 500 ms the quiet floor of this host in use was p95 7.3% and at
  most 11.0%, against 24.1% at 100 ms, and one reading of every CPU and
  eight engines costs 0.15 ms. The CLI's own process is not confined and
  counts as outside the run, 1.3–1.6% of one CPU. Evidence:
  [`host-load-measurement.md`](docs/architecture/host-load-measurement.md),
  reproduced by `tools/host_load_study.py`.
  Tests: a CPU-bound process started on one game CPU partway through shows
  in that slot's figures and in the games it overlapped, one on a free
  sibling in its slot's, and an undisturbed run's figures stay near zero;
  `host-load --json` reports a planted busy CPU.

  Done (`I2`, 2026-12-16). `colosseum-engine`'s `host_load` holds the
  sampler: a thread of its own, pinned with `--placement auto` to the CPUs
  no slot covers, reading every 500 ms each covered CPU and the run's engine
  processes, which the runner registers as it spawns them (with their job
  object on Windows, so a process an engine starts counts as the run's);
  per-platform readers on Windows (TSC cycles on x64, ticks on Arm64),
  Linux and macOS, a process's last moments recovered from a held handle or
  the CLI's reaped-children totals. The CLI's `host_load` builds the groups
  from the execution plan, reads the start window, keeps every write of the
  run record carrying the figures (schema 7; 5 and 6 still read), merges a
  resumed run's earlier figures when its groups are the same, and gives each
  game its `slot.outside_share_max`; `--json` output, `status` and the new
  `host-load` command (`-- <command>` reads that run's slots through its own
  dry run; a run file after `--` is the command's) report them.
  `--idle-window` (default 3, 0 skips) and `COLOSSEUM_IDLE_WINDOW` are in
  every game-playing command, outside the run's identity. Evidence:
  - The sampler's logic against scripted counters: a slot's figure shows a
    process taking part of its engine's CPU (12.5% for half a CPU of four)
    and one on its free sibling (25%), and not the run's own engines (0%),
    nor work on a CPU in no slot; a game's figure is its intervals'; the
    run's figures count only intervals in which a slot held a game; one
    group takes every engine when they are not confined; figures merge and
    their p95 is the nearest-rank step. Group building on synthetic
    topologies, the window parser, CPU ranges.
  - The real host, on Windows here and on Linux in WSL 2 (the CI's macOS
    cell runs the same tests): a spinner pinned to one CPU reads at least
    80% busy over a window, and once registered as the run reads below 50%
    outside its group while it spins, exits and is reaped; the tick-based
    Windows counters read. That test found the one defect: a busy count
    stepping back by a fraction of a millisecond on an idle CPU read as a
    wholly busy interval, now differenced as a signed amount.
  - The CLI (`tests/cli/host_load.rs`): a run of CPU-burning fixture games
    keeps a start reading of every covered CPU, one group of both slots with
    `--placement off`, figures within their definitions, every game longer
    than an interval with its share, the same `host_load` in the run record
    and `status`; a resumed run keeps two starts and more intervals;
    `host-load --json` reads a planted spinner's CPU at least 80% busy; a
    command line's and a run file's slots after `--`; a command that places
    no games refused.
  - Field, this host in use, release build, Rarog 2.8.0 against 2.7.0 at
    10+0.1: one-thread slots with a spinner on CPU 6 for 20 s, slot 2's
    overlapping games 51.4% and 49.7% (expected 50%), its next 2.5%;
    sibling-free two-thread slots with a spinner on CPU 3, slot 0 (CPUs 2–5)
    28.0% and 28.7% (one CPU of four and core 2's own load), its next 6.8%,
    every game within 0.2–1.2 points of the study tool sampling the same run
    ([`host-load-measurement.md`](docs/architecture/host-load-measurement.md),
    *As built*).
  - The golden runs mask `host_load` and `outside_share_max` with the host
    and the clock; nothing else in them changed but the record's schema.
    What an engine receives and how a game is played are unchanged, so the
    parity matrix has nothing new to compare.
- **7 The clock left on every move — `I1`, DONE 2026-12-15.** Rarog
  request 7 (was 12.16).
  The mover's clock after the move, in milliseconds, in each PGN move
  comment, with the annotation writer's version bumped. A test asserts each
  move's clock equals that side's previous one minus `t` plus the increment.

  Done. Each engine move's comment ends `c=<ms>ms`, the mover's clock after
  the charge, the increment and any period's time, which is the clock its
  next `go` is sent; the writer is `colosseum-move-comment/4`. A side off a
  clock (time per move, nodes, depth) and a forfeit carry no `c`. Evidence:
  - `every_move_comment_carries_the_mover_clock_after_the_move` plays a
    scripted game with 4 moves per 3 s + 0.05 s against 3 s + 0.03 s:
    every move's `c` is the previous one minus `t` plus the increment, and
    3 s more on each fourth move of the periodic side, within the 1 ms of
    both being rounded down; and each equals, exactly, the clock that
    side's next `go` was sent. `a_move_off_the_clock_carries_no_clock`
    covers time per move against depth; the writer's form is unit-tested,
    and `stats` telemetry passes over `c` (its unit test now carries one).
  - The golden runs mask `c` as they mask `t` and `h`; nothing else in
    them changed but the writer's name. What an engine receives and how a
    game is played are unchanged, so the parity matrix has nothing new to
    compare.
- **8 Release builds for Linux ARM64 and Intel macOS — `M`, DONE
  2026-12-15.** Rarog request
  3 (was 12.18). `aarch64-unknown-linux-gnu` and `x86_64-apple-darwin` in
  the release matrix if the maintainer wants those platforms, each asset
  smoked with `--version` and a short `match`; declaring them supported
  follows the recurring procedure.

  Done; the maintainer wanted both (2026-12-15). `release.yml` builds
  `linux-arm64` on `ubuntu-24.04-arm` and `macos-x64` on `macos-15-intel`,
  each natively so that its own executable is smoked, and the collect job
  checks six archives by name and count. The staging tool takes every
  operating system with both architectures (a test stages all six). The
  archive smoke gained a two-game `match` with the archive's executable as
  both engines through its hidden stub, which must complete with no fault,
  so every archive, not only the new two, now plays games before release.
  Evidence: the local Windows x64 archive passed the extended smoke, and
  the new platforms' evidence is the pull request's release candidate, a
  required check that builds and smokes all six before the merge. Like Windows ARM64, the two have no CI test cells; declaring them
  supported stays the recurring procedure.
- **9 Release CLI 0.6.0 — `M`.** Every request on `master` since 0.5.0 —
  record 12.5–12.11 and steps 1–8, the fixes 13–15 step 2 found and step
  16 — taken first, as the maintainer decided (2026-11-20), then released
  through pull-request delivery for the first time: the release pull
  request "Release 0.6.0" from a branch off `master`
  (version, `Cargo.lock`, the changelog dated), `cargo xtask release-check
  v0.6.0` there, the candidate green, squash-merged, and the annotated
  `v0.6.0` tag pushed by the maintainer (`docs/DEVELOPMENT.md` *Releases*).
  The changelog names what refuses a resume: an interrupted EPD-book run
  started by an earlier version, and an SPRT run started with a preset.
  **Exit:** the release published from `master`, its archives smoked.

  **Rarog's pre-release check, 2026-12-16: passed** (RAR-M98: Rarog's
  `docs/experiments/RAR-M98.md` at `8e662c7` and
  `analysis/colosseum_cli_060_2026-12-15.md`, run directories under
  `local/tools/results/cli060-preview/`). Build: `master` at `566cca9`,
  `colosseum-cli.exe` SHA-256 `D2362DBCE8000DE683FBA4F043EBFF73310A94E21315CAD5B253FEBA1BC6D0BB`;
  idle host, 15 slots, 3+0.03, one thread.
  - Slot check: `spsa`, 8 games an iteration at overlap 4, 120 iterations,
    960 games. No fault, journal rule clean, slot fill 0.995, 6,271 games
    an hour.
  - The Phase 10 qualification's recovery tune (section 4b), only the
    runner changed: 30 games an iteration at overlap 1, 1,500 iterations,
    45,000 games, seed 47. No fault, time loss, rail or clamp; every game's
    `center_updates` is `max(0, k − 1)`, at most two iterations in flight;
    slot fill 0.9998; 6,154 games an hour against the synchronous run's
    4,913 (1.25×). `spsa read` agrees with the checkpoint, `result.json`
    and Rarog's own reader (worst deviation 0.0).
  - Its gate as section 4c, `sprt --apply`, nElo [0, 10], seed 49: H1 at
    289 pairs, +45.9 ± 18.8 Elo (nElo +70.0 ± 28.3), pentanomial
    [8, 47, 119, 91, 24], no fault. The synchronous control accepted at
    252 pairs, +57.7 ± 22.4; the two cannot be ranked.

  The recovery tune found no cost, so step 17's overlap default stands
  ([`spsa-overlap-decision.md`](docs/architecture/spsa-overlap-decision.md),
  *The default*). Not covered: everything after `566cca9` (steps 5–8, 18
  and 19 on `master`, 6 and 16 open), and the tuned values against the
  engine's defaults, the full recovery of the detune's −56.2 ± 10.2 Elo,
  which is the project's to show. Before the tag, Rarog is given the
  release candidate's revision and repeats its cheap checks and the
  10-minute slot check (about 40 minutes); its 7-hour tune is repeated only
  if the candidate changes the SPSA scheduler or the journal. Nothing after
  `566cca9` touches the scheduler; step 6 adds one optional field to each
  game's journal record (`slot.outside_share_max`) and the run record's
  `host_load` (schema 7), which Rarog is told with the revision. Rarog's two
  notes: `execution.hash_memory.formula`'s ASCII `x` is intended and dates
  from 0.4.0 (2026-10-22), not this release; the EPD-book resume refusal is
  in the changelog already.
- **13 `spsa` abandons its mini-match when asked — `I2`, DONE
  2026-12-14.** Found in step 2,
  taken by the maintainer on 2026-11-22. A stopped tune plays its
  mini-match to the end: `play_mini_match` runs its games through the slot
  loop without the run's cancellation, so neither the end of
  `--stop-grace-secs` nor a second interrupt ends them, although the CLI
  prints that it is abandoning them and `docs/cli/run-directories.md` says
  every command stops the same way. The mini-match takes the cancellation
  the other drivers pass to the slot loop; an abandoned one commits nothing,
  the run records itself `cancelled` and exits 6, and a resume plays that
  iteration again from its start, as `docs/cli/spsa.md` already says. Tests,
  on the driver with a slow fixture engine: the grace period ending, and a
  second interrupt, each end the run within the grace with none of the
  mini-match's games in the journal; the resumed run ends at the centres of
  an uninterrupted run with the same seed. Done:
  - `play_mini_match` passes the cancellation to the slot loop and returns
    nothing when it abandoned the games, which the driver reports as it
    reports a stop between iterations. All four drivers now pass one, so the
    loop's option of none is removed.
  - The first interrupt does not stop the launches within the mini-match:
    cutting them would doom it at once, so its remaining games are played
    and the grace period covers the whole of it, as
    `docs/cli/run-directories.md` now says.
  - Abandoning the first mini-match exposed a defect of its own: a tune
    stopped with no iteration committed, or before its final window, had no
    result to compute and exited 3, recorded `aborted`. It is `cancelled`
    without tuned values.
  - Evidence: `composition/spsa/abandon_tests.rs` runs the whole command on
    a real run directory, its abandoned mini-match played by the fixture
    engine at ten minutes a move: the grace period's end and a second
    interrupt, after two iterations, and an interrupt in the first. Each
    run is `cancelled`, exit 6, with only the committed iterations' games in
    the journal, and resumes to the uninterrupted run's iterations and
    centres, on synthetic games whose results move them.
- **14 A tournament stopped on its last game is `completed` — `I1`, DONE
  2026-12-14.** Found
  in step 2, taken by the maintainer on 2026-11-22. An interrupt that
  arrives while a tournament's last game is being joined reports it
  `cancelled`, with exit 6, although every game was played; `match` and
  `sprt` report `completed` then (`match_status`: a stop is a stop only
  when it left work undone). The tournament takes the same rule: `cancelled`
  only when games were abandoned or the stop left games of the schedule
  unplayed. Tests: the status rule on its own, every game played under a
  stop giving `completed` and one game short giving `cancelled`. Done:
  `tournament_status` in `tournament_driver.rs` holds the rule with its unit
  test, faults outranking a stop as in `match_status`; `stop_boundaries.rs`
  stops a whole tournament on its last game, which is `completed` with
  exit 0.
- **15 `spsa` totals every fault class — `I1`, DONE 2026-12-14.** Found in
  step 2, taken by
  the maintainer on 2026-11-22. The SPSA observer adds an iteration's
  faults to the run's field by field and leaves out `infrastructure`, which
  `MatchFaultCounts::absorb` includes. Nothing shows it today, because a
  mini-match with an infrastructure fault ends the run before it is
  committed, so the count left out is always zero; the observer uses
  `absorb`, so a fault class added later is not dropped. No output changes,
  so no changelog entry. Test: the observer's totals after a committed and
  an invalid iteration equal `absorb`'s. Small enough to share step 13's
  branch. Done: both of the observer's sums are `absorb`, and
  `composition/spsa.rs` commits an iteration and an invalid one holding
  every class, an infrastructure fault in each, to a real run directory and
  compares the totals.
- **16 Durable, extendable cohort NPS reads — `R2`, then `I2`, DONE
  2026-12-16.** An engine
  project's request of 2026-12-04. Projects keep their own NPS harnesses
  beside the CLI because `nps` cannot run their two-step workflow: a frozen
  cohort of positions (40 benchmark FENs, 200 sampled from games), a short
  first pass of interleaved cycles extended in the same run only when it is
  ambiguous, each cycle checked for host disturbance, and proof from
  standard UCI that repeats and arms searched the same trees. Today `nps`
  takes repeated `--positions` FENs, runs `--repetitions` complete
  schedules (the request's cycles) and reports per-build medians, the arm
  median with a bootstrap CI and the per-round B/A SD, but writes no run
  directory, so nothing resumes or extends. Every addition is a figure; the
  thresholds — the ±0.5% and ±0.9% decisions, rejecting a cycle more than
  1% off — stay in the project (S3, *Numbers, not verdicts*), as do `bench`
  commands, build pools and waiting for an idle host (12).
  - *Positions from a file.* `--positions-file` reads FENs from `.epd`,
    `.fen` or `.jsonl` (a `fen` field), as an alternative to repeating
    `--positions`, with the node budget per file or from `--nodes`. The
    resolved configuration and run record keep its path, position count
    and SHA-256, as for `--book`.
  - *A durable run.* `--dir` writes a run directory under the durable-run
    contract (5.11): the resolved configuration and its hash, a journal of
    raw samples, a checkpoint and the summary. An interrupted run resumes; a
    completed one is extended with more cycles (`--dir D --cycles 6` after
    2) without repeating any, so the cycle count is not part of the run's
    identity; `status` and `--json` recompute from the samples, read-only.
  - *Per-cycle figures.* Each cycle's arm rates and each cycle's relative
    deviation from its arm's median, so a project can drop a disturbed cycle
    by its own rule; with step 6, the start and per-cycle busy share of the
    run's CPUs outside the run in the run record and JSON. With more than
    one build per arm, the difference of the arms' means of per-build
    medians with its Student-t interval and degrees of freedom, beside the
    bootstrap CI and the B/A SD.
  - *Same trees, from standard UCI.* Each `(position, arm)` repeat records
    `bestmove`, the last `info nodes` and the depth if reported; the
    summary counts repeats within an arm that differ in move or nodes, and
    positions where the two arms differ.
  - *A cold start warmed before the clock.* `--cold-init-depth D` with
    `--state cold`: `ucinewgame`, `isready`, `go depth D`, `ucinewgame`,
    `isready` before the charged `go nodes`, so lazy tables and hash pages
    are touched outside the timed interval.

  **The `R2` part, 2026-12-16: the maintainer accepted the contract in
  [`nps-cohort-reads.md`](docs/architecture/nps-cohort-reads.md), agreed
  with Rarog's and Basilisk's sessions.** It settles the questions this
  step left open. The journal holds every search, but only complete cycles
  count; an interrupted cycle is replayed whole, and `--warmup` passes (0
  allowed) rerun uncounted at each session. Each build searches each position
  once a cycle, in a rotation with strict A/B alternation and each cycle's
  order from its own stream; all pairs made a 4+4 cycle four times longer.
  `--cycles` replaces `--repetitions` and names the total, outside the
  identity. The identity covers builds by path and SHA-256 (checked at each
  session's start and end), per-arm options, positions by digest, nodes,
  state, warm-up, seed, deadline and the schedule's version; equal bytes
  within one arm are refused. A cycle's build rate is requested nodes over
  summed harness time; the estimate carries pooled and Welch t-intervals
  with exact quantiles, none with fewer than two builds an arm, and a paired
  difference when the arms hold the same bytes. The self pair's ±0.5%
  warning loses its default.

  The `R2` part also changed the step in three ways:
  - *The node check reports, never refuses.* Today `nps` refuses a search
    whose last `info nodes` is below the budget. Rarog, Basilisk, Ethereal,
    Berserk and Weiss report only completed iterations, so a probe found
    every one of their searches short of it while Stockfish, Reckless and
    Koivisto reached it. Every search's reported count is now a figure:
    searches that reached the budget, fell short or gave no count, and
    Σreported/Σrequested, per build and cycle, in every `nps` mode.
  - *A third state, `session`.* Basilisk prices the hash table as a game
    does: one fresh process per build per cycle, `ucinewgame` once, every
    position in the file's order with nothing cleared between them.
  - *A forward-compatible format.* The run directory stores arms as a list
    and contrasts as pairs, so more than two arms keeps the format.

  Later requests from the same answers, not step 16: more than two arms
  with named contrasts, a loaded read of many engines at once, and raised
  engine priority.

  Tests:
  - a planted file's digest and count are in the resolved configuration;
  - a run stopped mid-cycle resumes and replays that cycle whole;
  - a run extended from 2 to 6 cycles gives the same samples for cycles 1–2
    and the summary of all 6;
  - the schedule gives each build each position once a cycle, alternating,
    with unequal pools' unpaired builds rotating;
  - the t-intervals, the paired difference and per-cycle deviations match
    hand-computed fixtures;
  - a fixture engine that varies its `bestmove` or nodes on one position
    shows in the divergence counts;
  - one that reports short of the budget shows in the node figures and is
    not refused;
  - the cold warm search runs before the charged interval and never inside
    it;
  - `session` sends `ucinewgame` once a cycle and keeps the file's order.

  **Done 2026-12-16 (`I2`).** `nps --dir` keeps a read in a run directory
  (`searches.jsonl`, the checkpoint of complete cycles and sessions,
  `result.json`), resumes it replaying an interrupted cycle whole, and
  extends a completed one; `status` computes its figures from the journal.
  `colosseum-core` gained Student-t quantiles for any degrees of freedom;
  the host-load sampler measures overlapping groups and can count the CLI as
  the run. Evidence: `cargo test --workspace --all-targets`, 706 passed:
  - unit tests: the schedule (each build once a position a cycle, strict
    alternation, the rotation's partners, an unequal pool's unpaired build
    rotating, the file's order under `session`); published t quantiles;
    cycle rates, deviations, pooled, Welch and paired intervals against
    hand arithmetic; divergence and node counts; overlapping host-load
    groups;
  - CLI tests: a positions file's digest and count in the identity and its
    path not; equal bytes in one arm refused; a read stopped after five
    searches replays that cycle whole; 2 cycles extended to 6 keep the
    first two and `status` agrees; varying, short and missing node reports
    counted; the cold-init search before the charged one; one `ucinewgame`
    a session in the file's order.

  A real read: two byte-distinct copies of Rarog 2.8.0 an arm, arm B at
  `Hash=32`, four positions of Rarog's cohort at 50,000 nodes, `cold` with
  `--cold-init-depth 1`: every search's last count was short of the budget
  (reported over requested 0.547) and none was refused, no search diverged,
  the paired interval was given, and extending it from 2 to 3 cycles ran
  cycle 3 as session 2. The host was in use, so its rates are not a read.

- **17 `spsa` overlaps by default — `I1`, DONE 2026-12-15.**
  Maintainer decisions 2026-12-15, the day step 4 closed. *An overlap is the
  default of a new tune,* taken before item (ad)'s recovery tune, which
  step 4 and the Phase 10 record had required first: the lag's cost is nil
  in theory, in the zero-game study and on a recorded tune's update sizes,
  the mechanism is checked from outside the code, and a project that sees a
  problem passes `--overlap 0`. What that accepts: a fit that ended slightly
  worse would not show as a report, so the recovery tune is still run, after
  the change, with the projects' first overlapped tunes as further evidence;
  a cost found there returns the default to 0. *The default is chosen from
  the tune's shape, not fixed at 1:* there are two things a user wants, the
  synchronous tune or full slots, and a number that leaves slots idle at a
  small mini-match serves neither. `spsa_default_overlap` is
  `max(1, ⌈2 × slots / G⌉)`, the smallest overlap whose iterations ahead of
  the oldest hold twice the slots' games. On the recorded tune's spans it
  fills at least 99.7% of the slots at every one of 100 shapes (2 to 64
  games an iteration on 4 to 128 slots), where "twice the slots in flight"
  left a mini-match equal to the slot count at 96–98%; the study finds no
  cost at lags 8, 16 and 32
  ([`spsa-overlap-decision.md`](docs/architecture/spsa-overlap-decision.md),
  *The default*). That the number follows the slot count was first held
  against it (the same command a different tune on another machine) and
  dropped: the concurrency is already part of a run's configuration, and
  real games do not repeat across machines. What keeps a run determinate is
  that the number is resolved once, at the start, recorded as
  `settings.overlap`, and never chosen again on a resume. Nothing else
  changed: 0 is still written nowhere, so a run directory without an overlap
  is a synchronous tune, resumes as one, and refuses an overlap named on its
  resume. `spsa plan` takes the same default for its `--concurrency`; the
  overlap shape gained `games_ahead` (`L × G`), and its smallest overlap and
  its twice-the-slots test are now on those games. Tests: the rule at nine
  shapes; a default tune resolves the configuration and hash of the number
  the rule gives (1 at 32 × 1, 4 at 8 × 15, 3 at 2 × 3) and of no other; a
  synchronous run resumed with no overlap named stays synchronous, file for
  file, and ends as the uninterrupted synchronous run; the synchronous
  golden files are unchanged but for `--overlap 0` in their commands,
  `spsa-defaults` shows the default, and `runs/spsa-overlap.json` pins a
  default tune stopped and resumed. The tests of the synchronous abandon and
  of the wave model name `--overlap 0`.
- **18 A sibling-free `nps` scaling sweep — `I1`, DONE 2026-12-15.** Found
  while closing step 5: `nps --scale-threads` pins an N-thread point to N
  whole physical cores with both SMT siblings, on its own path rather than
  `--placement auto`, so the operating system may put two of the engine's
  threads on one core and the speedup measures their placement. The
  maintainer asked for it at once (2026-12-15). Each point now holds the
  first N cores of the pool with one logical CPU each, through the same
  `SiblingPolicy` as step 5 (`scaling_placement_policy`,
  `scaling_point_cpus`); larger points still extend smaller ones, the pool
  still included CPU 0 (headroom 0, until step 19), and the report's
  `pinned_physical_cores` is unchanged. The sweep keeps no run directory,
  so no resume is affected; its resolved CPUs change, and speedups read
  before are not comparable, which the changelog says.
  - Tests: `nps.rs` on an eight-core SMT topology, the 1-, 4- and 8-thread
    points on CPUs 0, 0–3 and 0–7 and no sibling.
  - This host's dry run of `--scale-threads 1,2,4,8`: CPUs 0 / 0,2 /
    0,2,4,6 / 0,2,…,14.
  - This host, idle, Rarog `e164-pext-pgo`, `--scale-threads 1,4`, Hash
    256 fixed-total, 20 M nodes, five repetitions over startpos and a
    middlegame FEN: sibling-free 2.43 and 9.24 Mnps, speedup **3.81**; the
    `master` build at `566cca9`, with siblings, 2.41 and 9.22 Mnps, 3.83. A
    lone sweep on an idle host was not packed before either, as step 5's
    six games were not; the change removes the possibility rather than a
    loss measured here.
- **19 The `nps` scaling sweep keeps a free core — `I1`, DONE 2026-12-15.**
  Found while closing step 18: the sweep planned `auto` with headroom 0, so
  its one-thread point ran on CPU 0, where Windows services most interrupts
  and which game placement leaves free. The maintainer asked for it at once
  (2026-12-15). The sweep takes `--headroom-cores N`, the game commands'
  flag and default (1, `DEFAULT_AUTO_HEADROOM_PHYSICAL_CORES`), accepted
  only with `--scale-threads`; the headroom is the lowest-numbered whole
  cores, as for game slots, and the resolved configuration records
  `headroom_cores`. A point with more threads than the cores left is
  refused, the headroom named; `--headroom-cores 0` is step 18's pool.
  - Tests: `nps.rs` on an eight-core SMT topology, headroom 1 putting the
    1-, 4- and 7-thread points on cores 1, 1–4 and 1–7, headroom 0 on all
    eight from core 0.
  - This host's dry run of `--scale-threads 1,2,4,8`: CPUs 2 / 2,4 /
    2,4,6,8 / 2,4,…,16; with `--headroom-cores 0`, 0 / 0,2 / … as before;
    `1,16` refused at 15 cores; `--headroom-cores` without a sweep refused
    by the parser. The command reference is regenerated.

**Exit criterion for each:** its tests pass, the command reference is
regenerated, `CHANGELOG.md` Unreleased names each change, and the run-file
schema, run-directory layout and every statistic are unchanged unless the
step says otherwise.

### Refused

Requests the CLI does not take, each with what it offers instead. A refused
step keeps its number.

- **10 The conversion read in `results.txt` — `I1`, REJECTED 2026-11-20.**
  Rarog request 8 (was 12.17): per engine, the draws and losses after it
  held at least a minor piece's material advantage for 12 plies, a lone
  minor excluded, per 1,000 games. The measure and both of its thresholds
  are one project's; every move of every game is in the PGN the CLI writes,
  which is all the measure needs.
- **11 SPSA stop verdicts and a checkpoint grid — `R2`, REJECTED
  2026-11-14.** The policy half of Rarog request 9: `spsa status` printing
  a checkpoint verdict and a run file registering checkpoints so a tune
  stops itself. A verdict read at a grid is a sequential decision whose
  error rates depend on the grid, and the ceiling and what a stop means are
  project process. The CLI gives `spsa read --json`; a project pauses a tune
  with `--stop-after-iteration` (record 12.11).
- **12 Waiting for an idle host — `I1`, REJECTED 2026-11-20.** The wait of
  Rarog requests 6 and 10 (part of 12.15): `--idle-wait`,
  `--idle-threshold` (20%), `--on-busy start|refuse` and
  `--disturbance-limit` (5%), with a progress line and a `results.txt` flag
  past the limit. Each is a threshold or a policy of one client. Step 6
  gives the figures, and `host-load --json` lets a client decide before it
  starts a run.

### Deferred

Not steps until reopened; each needs its own evidence first.

- **10.9h** — Placement per platform research note (Linux isolated cores
  and IRQ affinity, macOS advisory contract, WSL excluded). Reopens on a
  Linux or macOS placement report, or before CLI 1.0.0 —
  [record](docs/architecture/phase-10-record.md), item (r).
- **10.9p** — Two games per physical core for `spsa` and `match` only, as
  a measured experiment. Reopens only if step 4 leaves a margin worth it —
  [record](docs/architecture/phase-10-record.md), item (z).
- **10.9g probes** — the 2,000-game 3+0.03 scramble probe and the 100 ms,
  14-slot, 50,000-move outlier probe, maintainer-run, informative,
  recorded in `docs/architecture/phase-10-record.md` when done.
- **Asynchronous SPSA** (from Phase 10(x)): the next games start on free
  slots with the current parameters and results are applied as they return;
  it removes the iteration barrier at any mini-match size but updates on
  slightly stale parameters and gives up the one-iteration-one-update
  record, so it needs its own evidence that it reaches the same optimum for
  less game budget. Overlapped iterations (ad) are the bounded form of the
  same idea and come first. Step 4 chose them (2026-12-15) and declined
  this form, with its reasons, in
  [`spsa-overlap-decision.md`](docs/architecture/spsa-overlap-decision.md);
  it reopens only on evidence that a fixed lag leaves slots idle or costs a
  fit.

---

## S9. Risks

| Risk | Mitigation |
|---|---|
| Loss of runner independence for users who adopt this for everything | Phase 4B/8 parity against two external runners; recommend periodic cross-checks |
| macOS cannot enforce affinity | Advisory or unavailable, recorded per run; fail only when hard placement was explicitly requested |
| Clean Architecture becomes a rewrite | Current-to-target migration map; smallest boundary refactor; retain working runner/UCI logic |
| Name collision with an existing similar product | Accepted: Phase 0.8 chose coherent Colosseum naming and Phase 9.0 revalidated and kept it (ADR-0009) |
| Scope creep into engine-specific work | S4 boundary, S5.13 decision, S5.14 mechanism-vs-policy test |
| “No scripts” absorbs project CI/policy | Declarative configs and thin invocations explicitly remain with the engine |
| SPSA figures are mistaken for proof | Figures with their definitions and no threshold; no continue/abandon decision |
| Our defaults read as mandates | S3 tiers; committed run files; user docs name alternatives |
| Statistics change meaning silently over time | `stats_version` + changelog (5.8) |
| A derived constant is wrong and invisible | A5: assert written artifacts before play |
| A default change silently alters fixtures | Each change is a numbered step with its own fixture update, and the recurring procedure repeats the oracle replay and the parity matrix on the final state |
| Class-aware placement guesses a processor | S5.2 refuses on insufficient OS evidence and asks for an explicit list; fixtures cover hybrid and multi-domain hosts |

### Rejected, with reasoning

- **Engine fingerprint / bench-identity checks as a harness feature.** A
  node-count fingerprint proves two builds search identically, which SHA-256
  cannot: two different hashes may be behaviourally identical (a rebuild) or
  not, and the harness cannot tell. That is a real gap. It is nonetheless
  rejected: the command is engine-specific, not UCI, so the harness would either
  impose a convention or accept an arbitrary user-supplied command it cannot
  validate — and the check belongs to whoever builds the engine, who can run it
  far more cheaply than a match harness can. Users who want it run it themselves
  before invoking the tool. Revisit only if a UCI-standard mechanism appears.

---

## S10. Reference

| Path | What |
|---|---|
| `crates/colosseum-core/src/stats.rs` | SPRT, Elo, LOS, pentanomial and normalized Elo |
| `crates/colosseum-core/src/{ml_ratings,rating_error}.rs` | joint ML ratings and Fisher-information error bars |
| `crates/colosseum-engine/src/{runner,live,openings}.rs` | one-game runner, its live state (kept for `PLAN_GUI.md`, step A) and openings |
| `crates/colosseum-engine/src/{topology,affinity}*` | OS topology and affinity adapters behind the application ports |
| `crates/colosseum-cli/src/composition.rs`, `composition/` | parser, dispatch, shared resolvers; one module per command |
| `crates/colosseum-cli/src/{match_runner,sprt_runner,spsa_driver,tournament_driver}.rs` | the harness drivers |
| `docs/architecture/` | ADRs, phase exit documents, the Phase 0–9, Phase 10 and requests records, the qualification, the `spsa read` definitions |
| `docs/cli/` | user documentation; `command-reference.md` is generated by `colosseum-docs` |
| `docs/fixtures/` | per-phase acceptance manifests and the recorded parity commands |
| `tests/fixtures/` | vendored golden fixtures and the generator that produces them |
| `tools/release/` | tag/version/changelog validation, archive staging, the two archive smoke scripts |
| `tools/xtask/` | the one build entry point: `build`, `package`, `release-check`, called by both release workflows |
| `CLAUDE.md` | workspace conventions, including why engines are kept per slot |
