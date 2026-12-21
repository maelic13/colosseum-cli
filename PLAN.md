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

**This is the requests plan**: the CLI's policy, its binding architecture,
testing and platform requirements, and the open steps the CLI takes from
requests (S8). Finished work is not kept here: each step is recorded under
[`docs/architecture/`](docs/architecture/README.md) when it is done, and the
command specifications the CLI was built against are the
[specification record](docs/architecture/specification.md). The desktop
application's programme is a separate plan, [`PLAN_GUI.md`](PLAN_GUI.md),
under revision, with its board in [`GUIDE_GUI.md`](GUIDE_GUI.md); nothing
here waits for it.

**Document audiences.** This file and [`GUIDE.md`](GUIDE.md), the board of
its open steps, are maintainer-facing. `README.md` introduces the CLI and
[`docs/cli/`](docs/cli/README.md) documents every command; both are
user-facing and carry no step numbers, internal naming or method
argumentation.

---

## S1. Implemented state

**Published: CLI 0.1.0 (2026-09-22) to 0.6.0 (2026-12-16)**, tagged
`v0.1.0`–`v0.6.0`. Phases 0–10 built, accepted and corrected the CLI; the
engine projects' requests followed as 12.1–12.11 and then as this plan's
steps 1–22. The records: [Phases 0–9](docs/architecture/phases-0-9-record.md),
[Phase 10](docs/architecture/phase-10-record.md),
[requests 12.1–12.11](docs/architecture/requests-record.md),
[CLI 0.6.0, requests 1–22](docs/architecture/cli-0.6.0-record.md), the
release records, the phase exit documents and the
[ADRs](docs/architecture/adr/README.md). Since the split (2026-11-14,
[ADR-0011](docs/architecture/adr/0011-desktop-application-as-separate-cli-client.md),
[ADR-0012](docs/architecture/adr/0012-names-and-repositories-after-the-split.md))
this repository is the CLI alone; the desktop application is
[`maelic13/colosseum`](https://github.com/maelic13/colosseum).

**Colosseum is the identity of both products** (ADR-0012): the desktop
product and executable are **Colosseum** / `colosseum`; the CLI product,
Cargo package and executable are **Colosseum CLI** / `colosseum-cli`.
Shared packages keep their `colosseum-*` names.

The workspace: `colosseum-core` (domain and statistics),
`colosseum-application` (use cases and ports), `colosseum-uci` (protocol and
process management), `colosseum-engine` (the one-game runner, PGN, openings,
incident forensics, OS topology, affinity and host-load adapters) and
`colosseum-cli` (the composition root with its match, SPRT, SPSA, NPS and
tournament drivers). The required suite is hermetic and runs on Windows,
Linux and macOS in debug, and optimized on Linux.

Validation engines: two independently developed UCI engines, in different
languages and build systems. Any two UCI engines would serve; nothing in the
design depends on which.

Facts that govern new work:

- Each command's current contract is its user documentation and its tests;
  a step that changes a command says so in its own text, and the
  specification record keeps what the command was first built against.
- Adjudication is off unless asked for; `--engine-processes per-slot` is the
  default for every command, with `per-game` for engines that leak state
  across `ucinewgame`; Chess960 is refused.
- A game the runner could not play is unscorable: it is excluded from
  standings, ratings and the PGN export, and re-queued on the next start.
- A changed configuration never resumes: the refusal names each differing
  field, and `--dry-run` with `--dir` says beforehand what a directory would
  do.
- `cargo xtask build|package|release-check cli` is the one build entry
  point, and the release workflow calls it. Artifacts are
  `colosseum-cli-<version>-<windows|linux|macos>-<x64|arm64>`; tags are
  plain `v<semver>` (ADR-0012); a release is published only from a commit
  reachable from `master` (or a patch line from its `vX.Y.0`), and one from
  `master` claims Latest; no `SHA256SUMS` is published. Every build names
  its commit (`--version`, `capabilities`, run records).

---

## S2. Why this lives in this repository

The CLI was built on Colosseum's existing statistics, UCI handling,
scheduler and release pipeline rather than as a separate Python project,
which was proposed first and rejected after reading the code; the analysis
is in the [specification record](docs/architecture/specification.md), S2,
so the decision is not re-litigated.

**The one real cost, accepted with mitigation:** runner independence is
lost for anyone who uses this tool for both their gates and their
tournaments. Independent implementations catch each other's bugs; one
implementation cannot. The mitigation is the parity gate against **two**
external runners (fastchess and cutechess), repeated after any change to
how games are played, and the standing recommendation that users keep a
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
| Placement pool on hybrid hosts | `auto` refuses and lists each core type's CPUs | Which type a run should use depends on what it measures; the user names them (step 38, 2026-12-21) |
| SPSA estimator | the final centre vector, rounded | No checkpoint is selected after the fact; a tail-window mean is optional (S5.5) |
| SPSA horizon | 5,000 iterations | A useful default, not a floor; freely configurable |
| SPSA mini-match | 32 games/iteration | Same |
| SPSA overlap | the smallest, at least 1, whose iterations ahead hold twice the slots' games: `max(1, ⌈2 × slots / G⌉)`, 1 at 30 games on 15 slots | A slot does not wait for an iteration's slowest game: about 1.24× the games an hour on a full machine, and no measured cost at lags to 32 (steps 4 and 17, [CLI 0.6.0 record](docs/architecture/cli-0.6.0-record.md)). Resolved to a number at the start and recorded. `--overlap 0` is the synchronous tune |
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

### Decision rules

| Situation | Action |
|---|---|
| A step "works" but its exit criterion is not demonstrated | Not done. Do not proceed |
| An inner layer needs a GUI/SQLite/Tokio/OS type | Stop and introduce or correct an application port/adapter; dependencies point inward |
| Our statistic disagrees with a compatible external oracle | Root-cause before shipping — one of them is wrong and it may be ours |
| External tools disagree or do not expose the same model | Record the matrix limitation; prefer analytic fixtures; never average or compare unsupported fields |
| OS cannot support a capability (e.g. hard macOS affinity) | Record the advisory/off fallback in the run record and the plan; fail only if the capability was explicitly requested |
| Tempted to make one of our defaults mandatory | It belongs in Tier B with a reason, or Tier C as advice — Tier A needs a silent-wrong-number failure mode |
| A request asks for a project's threshold or verdict | Refuse it as a step, and offer the figures it needs instead (*Numbers, not verdicts*) |
| Feature exists in an external runner but not here | "Does a general engine developer need it?" is the tie-breaker |
| Tempted to add engine-specific logic | It belongs in the engine's own tooling, not here |
| Engine project still needs scheduling/statistics/tuning/recovery code | Generic mechanism gap: add or explicitly decline it |
| Engine project keeps a run file or thin CI command | Expected project policy, not a CLI gap |
| A figure looks stable | Report it; do not call it convergence or causation |
| A request concerns the desktop application | It belongs to `PLAN_GUI.md`; its decision rules are in `GUIDE_GUI.md` |

---

## S4. Architecture

The architecture follows the **Clean Architecture dependency rule**: source dependencies
point inward; policy does not depend on frameworks, storage, operating systems
or the command line.

| Layer | Responsibility | Allowed dependencies |
|---|---|---|
| Domain/entities | Scores, pair outcomes, statistical models, schedules, run-state invariants and opaque identity values | Side-effect-free value/math/serialization libraries only; no I/O, OS, clocks or entropy sources |
| Application/use cases | Match, SPRT, calibration, SPSA, NPS, tournament, suite, status; ports for engines, persistence, time, affinity and progress | Domain |
| Interface adapters | CLI parsing/config resolution, UCI adapter, run-directory adapter, PGN/external-log adapters | Application + domain |
| Frameworks/drivers | Tokio/processes, filesystem, OS topology/affinity, terminal | Adapters |

A separate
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
what keeps a rename bounded.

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

### Public capability surface

Inward-only shared layers, reviewed ADRs, and an independently versioned and
packaged CLI with this surface:

| Need | CLI surface |
|---|---|
| UCI/protocol diagnosis | `engine inspect`, `engine check`, `self-test` |
| Host diagnosis | `capabilities`, `host-load`, common `status` |
| Strength experiments | `match`, pair-atomic capped `sprt`, optional `calibrate` |
| Parameter tuning | `spsa`, `spsa plan`, `spsa status`, `spsa history`, `spsa read`, `sprt --apply` |
| Performance | `nps` A/B reads, durable and extendable, and thread-scaling sweeps |
| Multi-engine comparison | `tournament` round-robin/gauntlet |
| Experiment design/replay | `stats plan fixed|sprt`, `stats` |
| Input preparation | `book slice|hash|stats|verify`, `suite` |

The published CLI archive needs no GUI, separately installed language runtime,
engine manifest, bundled book, external script or writable installation
directory. The validation projects retain only declarative policy/CI glue plus
engine-specific responsibilities (S5.14, in the specification record).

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

---

## S5. Tool specifications

The command-by-command specifications and success criteria (5.0–5.15)
the CLI was built and accepted against are the
[specification record](docs/architecture/specification.md), which keeps
their numbers: a reference to S5.x elsewhere is to it. Each command's
current contract is its page in [`docs/cli/`](docs/cli/README.md) and its
tests. A request that changes or adds a command specifies the change in its
own step here, and the step's record keeps it once it is done.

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
   The recorded corpus is `docs/fixtures/statistics/`; its per-field oracle
   matrix is binding, so unsupported fields are excluded rather than guessed.
   Tests hold the values taken from it and name no tool or engine
   (`AGENTS.md`, *Comments and names*). A documented generator extends the
   corpus from any engine pair. A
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
11. **CI matrix: the debug suite on Windows, Linux and macOS, each on x64 and
    Arm64, the optimized one on Linux x64** (2026-12-21; before, both on one
    architecture of each). Debug is not
    optional — a debug build is far slower, a CI runner slower again, and that
    combination is exactly how a flat-timeout test passes locally for months and
    fails on a runner. One optimized leg shows what the suite does without debug
    and overflow checks; the release workflow builds and smokes the optimized
    binary on every platform. That leg runs the `ci-release` profile: the
    shipped release profile without the distribution-only LTO and single
    codegen unit, which change nothing the suite can observe.
12. **A test earns its time.** It fails for a bug no other test catches, shown
    by planting that bug when it is written or when another is removed for it.
    It stays under about 2 seconds and waits on the clock only where time is
    what it tests. The suite stays under 30 seconds here and a pull request's
    checks under 8 minutes of running; what passes that is shortened or merged
    before anything is added.
13. **No new `clippy` warnings**; the workspace lint wall stays at zero.
14. **Architecture tests enforce S4:** dependency inspection rejects GUI
    dependencies in the CLI and outward framework dependencies in inner crates;
    application tests use in-memory/fake ports; no CLI integration test reads
    GUI application directories.
15. **Published-artifact smoke tests** run `--version`, `--help`, `self-test`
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
here with its regression tests. Steps are numbered in the order they are
recorded and keep their number once given, done or refused; a step's text
names the request it answers. A request for a project's threshold or
verdict is refused, and the figures it needs are offered instead (S3,
*Numbers, not verdicts*).

A step changes no statistic and breaks no run-file schema or run-directory
layout unless its text says so; one that does is a minor release, said in
the changelog, never a patch. Added fields are compatible in both
directions and do not count as format changes. A step that changes what an
engine receives or how a game is played repeats the oracle replay and
parity checks (*Recurring procedures*) and says so in the changelog. Small
steps may share one branch and one pull request; a large one has its own.
Which steps ship in a release is the maintainer's choice.

The rhythm: take the board's **Now**, implement and test it, demonstrate its
exit criterion, then mark its head `DONE <date>`, drop its *Order of work*
row, regenerate the boards with `python tools/guide_board.py` and commit
before the next step (`AGENTS.md` is binding). A finished step's text moves
to its release's record under `docs/architecture/` when the release is
prepared, so this section holds open work only.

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

### History — CLOSED

Phases 0–10 built, accepted and corrected the CLI and published CLI 0.1.0;
the engine projects' requests 12.1–12.11 and steps 1–22 followed, published
as CLI 0.2.0–0.6.0, the last on 2026-12-16; steps 10, 11 and 12 were
refused. Evidence: [Phases 0–9](docs/architecture/phases-0-9-record.md),
[Phase 10](docs/architecture/phase-10-record.md),
[requests 12.1–12.11](docs/architecture/requests-record.md),
[CLI 0.6.0, steps 1–22](docs/architecture/cli-0.6.0-record.md), the phase
exit documents and the [ADRs](docs/architecture/adr/README.md).

### Requests

The steps left are the ones a project will use. On 2026-12-21 the maintainer
put every open step to Rarog's and Basilisk's sessions: the aim is that both
can take their speed reads from `nps`, and a step neither needs is closed.
For ordinary reads nothing is missing in the CLI: fixed-node reads of a
positions file can replace each project's own `bench` read, which each
qualifies and decides for itself. Step 25 is what Basilisk still lacks.

- **23 How many cores an engine kept busy — `R2`, REJECTED 2026-12-21.**
  Basilisk's request C2, withdrawn by Basilisk. The research found that the
  figure counts busy logical CPUs, so it cannot show threads that share a
  core, the case it was asked for. Four threads' speed over one thread's
  shows that case and too few CPUs as well. The measurements are kept in
  [`cpus-kept-busy.md`](docs/architecture/cpus-kept-busy.md).
- **24 NPS reads with more than two arms — `I2`, REJECTED 2026-12-21.**
  Basilisk's request C3a. Two reads, A against B and A against C, give both
  contrasts at the same precision, and one read would save host time only.
  Neither project needs it; Basilisk's last 21 reads had two arms each.
- **25 A loaded NPS read — `R2`, then `I2`, DONE 2026-12-21.** Basilisk's request C3b, as it
  narrowed it on 2026-12-21: many one-thread engines search at once, so both
  arms meet the memory traffic and shared cache of a full gate. It decides
  Basilisk's memory items, and `nps` cannot do it today. Rarog has no use
  for it.
  - *The read:* two arms in `--state session`; N engines, each pinned to a
    physical core of its own; each arm's cores run its builds in rotation,
    and the arms swap cores every cycle. All engines start their first
    counted search together. A limit says how many positions of the file
    count; an engine that finishes them searches later ones, uncounted,
    until every engine of the cycle has finished. The CLI keeps off the
    measured cores where it can.
  - *The clock:* each engine process's CPU time, read once before its first
    counted `go` and once after its last `bestmove`. By wall time 13 of
    Basilisk's 15 loaded reads fail its rule that cycles agree within 1%, by
    CPU time none; that wall time includes its Python harness's latency.
  - *Figures:* per engine and cycle the CPU-time rate, the wall-time rate
    and CPU time over wall time; from the CPU-time rates the same build
    medians, arm levels, intervals and cycle deviations as other reads. The
    outside load per cycle is recorded already. The caller sets N, the CPU
    list, nodes, options and cycles; a warm-up of 0 stays allowed.
  - *Platform:* Windows x64, from process cycles, because the tick-based
    `GetProcessTimes` is wrong on short searches
    ([`cpus-kept-busy.md`](docs/architecture/cpus-kept-busy.md)). Elsewhere
    a loaded read is refused with the reason until a project needs it.
  - *Not in it:* CPU time in the ordinary one-engine read, more than one
    thread per engine, child processes, more than two arms.
  - *Open (`R2`):* the assignment of builds and arms to cores, with unequal
    pools; what an interrupted cycle replays; the error of the cycle
    counter's calibration, taken once over 20 ms, which must be small
    against a 0.1% difference.

  **Exit:** on fixture engines, the schedule, the common start, the counted
  limit and every figure equal their hand-computed values, and a stopped
  read resumes; a loaded null read of one real engine holds zero in its
  interval by CPU time; ordinary reads are unchanged. Basilisk then
  compares it with its own reader on the same pools.

  **Settled (`R2`), with Basilisk's session, 2026-12-21.** The cores in the
  order given form neighbouring pairs, one core per arm. In cycle `c` from 0
  the arms exchange the pair's cores with `c`'s parity, and pair `k` holds
  build `(k + c/2) mod n` of an arm of `n` builds, so two cycles are an exact
  exchange and `2n` put every build on every pair, on both sides. Pools may
  differ in size; an arm has at most N/2 builds, so each runs in every cycle.
  An interrupted cycle runs again whole, as in other reads. The wall time
  covers the CPU time's span. The calibration takes each end of its 20 ms as
  the tightest of 50 readings: over 100 calibrations on an idle and on a fully
  busy host its error stayed below 5e-6, against up to 2e-5 before.

  **Done.** `nps --loaded N --cores <list> --count-positions K`, with the
  schedule `nps-loaded-v1`; an ordinary read's configuration and hash are as
  before. Every engine is ready before the first `go`; the engines are polled
  together, and one that has counted its positions searches on until the last
  has. The cycle's checkpoint keeps each engine's CPU and wall time, from which
  `status` computes the same figures. An engine is pinned while its process is
  still suspended, in every `nps` read with `--cores`, and the CLI moves to the
  cores that are not measured. Tests: on scripted engines the layout, the
  common start, the counted limit, the load after it, a stop, a fault and every
  figure against hand arithmetic (`nps/loaded.rs`); on fixture processes a
  stopped read that resumes, its figures recomputed from its checkpoint, the
  refusals and the pin before the start (`tests/cli/nps.rs`). Each of eight
  planted bugs fails one.

  *Null read:* Basilisk 1.12.0 against itself, four copies an arm that differ
  in appended bytes, 14 engines on CPUs 4 to 30, 200 positions at 150,000
  nodes, six cycles in 90 s: −0.13%, Welch −1.14% to +0.88%, no search
  differing. The interval is wide because the desktop was in use: CPUs 4 and
  12, whose siblings carried its work, ran 7.9% and 3.7% slow in every cycle.
  With each core cancelled over its 21 complete exchanges the difference is
  +0.04% ± 0.21%.

  *Against Basilisk's reader, 2026-12-21,* on one pair of pools, large pages
  off against on, four builds an arm, with Welch intervals. The maintainer ran
  both readers twice: +2.77% [+2.47, +3.07] against the CLI's +2.72% [+2.22,
  +3.22], then +2.55% [+2.21, +2.89] against +2.69% [+2.04, +3.35]. A third
  CLI read gave +2.81% [+2.24, +3.38]. No search differed. Both runs were void
  by the rule agreed before them, which allowed no cycle of the CLI's more than
  1% off its median: Windows started its idle maintenance during the CLI's
  half, just under four minutes after the start. Basilisk's own rule absorbs
  two such cycles an arm, and neither run had more. The maintainer accepted
  the check as passed, knowing this.
- **26 Engine processes at a raised priority — `R2`, REJECTED 2026-12-21.**
  Basilisk's request C3c. Neither project has a reading that shows priority
  changes a result. Reads pin their engines and record the outside load.
- **27 A warning when an engine's threads outnumber its CPUs — `I1`, DONE
  2026-12-21.** Found in the 0.6.0 adoption review (2026-12-16): with `Threads=2` and the
  default one core per game, `--placement auto` gives each engine one
  logical CPU and says nothing, so a two-thread engine runs on one CPU
  unless `--cores-per-game` or `--cores-per-engine` gives it more. The dry
  run and the run warn when an engine's recognised thread option is above
  the logical CPUs of its slot, and the run record keeps it as an anomaly;
  nothing is refused, because more threads than CPUs can be the user's
  choice. **Exit:** the warning in the dry run, on the run's standard error
  and in its record, with a test each; none at or below the slot's CPUs,
  with `--placement off`, or with an explicit CPU list.

  **Done.** The five commands that place games (`match`, `sprt`,
  `calibrate`, `spsa`, `tournament run`) warn on standard error in the dry
  run and at the start of the run; the dry run's JSON lists the engines as
  `thread_warnings`, absent when there is none, and the run record keeps
  each once, over resumes too, as a `threads-over-cpus` anomaly. The
  warnings stay out of the resolved configuration, so no configuration hash
  changes. A tournament checks every participant; a tuned thread count is
  taken at its largest value, as its slots are planned. Tests: the dry run
  of all five commands, and a run's standard error and record, silent at one
  thread and with `off` (`tests/cli/cpu_allocation.rs`, on Windows and
  Linux, since macOS cannot resolve `auto`); on a synthetic SMT host, every
  platform, the shared and disjoint slots, a third participant, and silence
  at and below the slot's CPUs, with the option unset, with `off` and with
  an explicit list (`match_runner`).
- **28 A bestmove sent while pondering — `I1`, DONE 2026-12-21.** Basilisk's
  request P1 in the 0.6.0 adoption (2026-12-17): an engine that sends
  `bestmove` before `ponderhit` or `stop` breaks the UCI protocol, and 0.6.0
  hides it. The
  runner keeps the early move silently, plays it on a hit with no time
  charged, and drops it on a miss, so a broken ponder looks like a fast
  one. By default each early bestmove is counted per engine in the game's
  `games.jsonl` record, in `results.txt`, `result.json` and `stats`, and
  logged in `run.log`, and the game's play is unchanged; old engines that
  do this keep scoring as they do in 0.6.0. A flag makes it an engine
  fault of kind `protocol` instead, with a forensic in `failed-games/`.
  **Exit:** a fixture engine that answers early while pondering is counted
  on a hit and on a miss, and with the flag loses the game with a
  `protocol` fault and a forensic; an engine that waits for `ponderhit`
  or `stop` counts none, and games without `--ponder` are unchanged.

  **Done.** The count is `clock.white_ponder` and `clock.black_ponder` in the
  journal, `pondering` per engine in the results of all five commands and in
  `stats`, a `pondering:` block in `results.txt` (a tune writes no such file)
  and an `early-bestmove` event per game in `run.log`. Early is decided by the
  reader thread's stamp of the line against the moment before the command is
  sent, whether or not the harness had read the line; play, charge and score
  stay as they were. An early `bestmove` of an engine still pondering when the
  game ends counts too. The journal also has `early_bestmove_plies`, the
  half-move each ponder search was for, which Basilisk's session wished for in
  place of a forensic. Tests: a hit and a miss, each with the line read,
  unread and arriving after the command (`process.rs`); on the fixture engine
  one game with all three cases, with kept and with fresh engines, and one
  that ends on the opponent's illegal move, with the half-moves of each
  (`tests/cli/pondering.rs`). Each fails with its behaviour broken. No golden
  file changed.

  **The flag was withdrawn on 2026-12-21**, before any release, by the
  maintainer's decision after Rarog's and Basilisk's sessions both asked for
  the count alone. Neither would use it: Basilisk ponders only in short
  protocol checks and Rarog not at all, and the count fails such a check. A
  loss would score a protocol error as strength, and a wrapper that voids a run
  on any engine fault would lose a gauntlet to one early `bestmove`. That part
  of the exit criterion no longer applies.
- **29 How soon a ponderhit came after `go ponder` — `I1`, DONE
  2026-12-21.** Basilisk's request P2 in the 0.6.0 adoption (2026-12-17): its
  BAS-C10 time forfeit came when the opponent answered at once, so `ponderhit`
  reached the engine a moment after its own `go ponder`. Each ponderhit search keeps its gap
  from the `go ponder` write to the `ponderhit` write, from the stamps the
  runner already takes: each side's gaps in the game's `games.jsonl` record,
  and per engine the number of ponderhits with the smallest and median gap
  in `results.txt`, `result.json` and `stats`. A figure only: Basilisk also
  asked for a count under a threshold it gives, which is refused (S3,
  *Numbers, not verdicts*), since the stored gaps let a project count its
  own. **Exit:** on a fixture engine whose opponent answers at once, the
  gaps are recorded and the summary equals the one computed by hand from
  `games.jsonl`; games without `--ponder` add no field.

  **Done.** The journal's `clock.white_ponder` and `clock.black_ponder` hold
  `ponderhit_gaps_ns`, and `pondering` per engine holds `ponderhits` with
  `ponderhit_gap_min_ns` and `ponderhit_gap_median_ns`, which the `pondering:`
  block of `results.txt` and `stats` prints in milliseconds. Both ends are the
  writer thread's stamps: each command has its own, so a `ponderhit` queued
  before its `go ponder` was written still gives the true gap. A search that
  lost on time keeps its gap. A ponder that had answered early has none,
  whether or not a `ponderhit` was sent. Tests: the gap against the clock
  around both writes, after an answer, a missed deadline and an early answer
  (`process.rs`); on two fixture engines that answer at once, the summary in
  every output equals the one computed from `games.jsonl`
  (`tests/cli/pondering.rs`); odd and even medians and the official sample
  (`run_analysis.rs`). Each fails with its behaviour broken. No golden file
  changed. On a real match for both steps, Basilisk 1.12.0 against itself at
  1+0.01 for 10 games, there was no fault and no early `bestmove`, and the
  736 gaps gave the summary of `results.txt`. They are as many as the PGN's
  searches without `h=`, which are the `ponderhit`s, and each is the
  opponent's charged time plus under 2 ms, but for one with 16 ms of uncharged
  time.

**Platform gaps (30–37).** On 2026-12-21 the maintainer asked for the
platform gaps to close before 0.7.0. Three rules hold for all of them.
Windows x64, ordinary reads and games stay as they are on every platform.
What a platform cannot do is refused with the reason, in the command and in
`capabilities`. A figure from WSL shows that code works, never how accurate
it is, because Windows decides which real core a WSL process runs on.

- **30 Pin an engine before its first instruction on Linux — `I2`, DONE
  2026-12-21.** `nps`
  pins an engine while it is still suspended on Windows. On Linux the engine
  already runs when its mask is set, so its first instructions run on the
  CLI's CPUs, and an engine that sizes itself by its CPU mask reads the wrong
  one. The mask is set between fork and exec, and the adapter then sets and
  verifies it as before. Games start their engines as they do today.
  **Exit:** in WSL an engine's own first reading of its mask is the requested
  one while the later step has done nothing, and the test fails without the
  early mask.

  **Done.** `EngineProcess::spawn_with` takes the engine's CPUs, and on Linux
  `sched_setaffinity` runs in the child beside the parent-death signal, from a
  mask built before the fork. A mask the kernel refuses is left to the adapter,
  whose own request then fails with the reason. All `nps` reads with `--cores`
  and the scaling sweep use it; a game's engine starts as before. Tests, in
  WSL: a shell that prints its own mask first shows the requested CPU, and a
  refused mask is reported by the later step (`process.rs`). Each fails with
  its behaviour broken.
- **31 CPU time of an engine on Linux — `I2`, DONE 2026-12-21.** `held_ns`, `kernel_ns` and
  `page_faults` of a search, and with them `nps --loaded`, exist on Windows
  x64 only. Linux gives the CPU time by the process's CPU clock, which
  [`cpus-kept-busy.md`](docs/architecture/cpus-kept-busy.md) found right for
  short searches, and the other two in `/proc/<pid>/stat`. **Exit:** the
  loaded read's tests and the counters' tests pass in WSL as on Windows, and
  the documents name each platform's source and resolution.

  **Done.** `cpu_time.rs` names the platform's source and each platform has a
  file of its own under `cpu_time/`; a platform adds one and nothing else
  changes. The Windows x64 code moved there unchanged. The refusal and
  `capabilities` (`engine_cpu_time`) give the same reason. Tests, on Windows
  and in WSL: the counters move with work and with touched pages; a game's
  journal holds the three figures exactly where the clock exists, and an engine
  that sleeps is held; the loaded read stops, resumes and recomputes, and its
  refusals. The kernel fields are read past a process name with brackets. A
  loaded read's CPU time may exceed its wall time by half in the test on
  Linux, because WSL slows its wall clock to correct it. What a real Linux
  host reads is not measured yet.
- **32 Which cores are fast — `R2`, then `I2`, DONE 2026-12-21.** `capabilities` reports the
  core classes with the cores of each: on Linux also from the kernel's lists
  of an Intel hybrid's core types, since `cpu_capacity` is missing on older
  x86 kernels, and on macOS as counts from `hw.perflevel*`. *Open (`R2`):*
  what a host without either source may claim, and whether `--placement auto`
  should use the new source. **Exit:** on recorded host layouts each source
  gives the right classes, a virtual machine and an unclear host say why they
  have none, and no placement changes.

  **Settled (`R2`).** A type is claimed on evidence only. One type for all
  cores needs a sign of it: on Intel the single `cpu` counter unit, since the
  kernel names the units of a hybrid processor `cpu_core`, `cpu_atom` and
  `cpu_lowpower`; on AMD bit 30 of leaf 0x80000026, or no such leaf, which
  came with the first mixed parts. A capacity that is the same everywhere is
  no sign on x86: kernel 6.18 gives 1024 to every CPU in WSL. In a virtual
  machine nothing is claimed.
  `--placement auto` does not use the new source. It would move games of a
  hybrid Linux host from both core types to the fast one, and the scaling sweep
  with them, which changes how games are played. That is the maintainer's
  decision (*Deferred*).

  **Done.** `core_types.rs`, and `core_types` in `capabilities`. Tests on
  recorded layouts, on every platform: a hybrid processor with equal
  capacities, lists that miss a core, differing capacities, one type with and
  without evidence, a mixed processor the kernel does not split, a virtual
  machine; on the host itself every core is counted once. The macOS counts
  were read on a Mac in step 35. No Linux host outside WSL has been read.
- **33 Loaded and scaling reads without pinning — `R2`, then `I2`, DONE
  2026-12-21.** Apple
  offers no hard pinning, so both reads are refused on macOS. They can run
  unpinned, with at most as many engines or threads as the host has
  performance cores, when the output, the JSON and the documents say that
  nothing was pinned, and how much of the CPU time ran on efficiency cores
  where that can be read. Everything a platform must supply sits behind one
  description of the host, so a platform adds its readings and nothing else
  changes. `--cores` and hard placement stay refused. **Exit:** with a
  synthetic host both reads run unpinned on every platform with the right
  limits, labels and figures, `--cores` is refused where pinning is missing,
  and pinned reads and their hashes are unchanged.

  **Settled (`R2`).** The limit is the number of fast cores, a hard one: the
  system moves what exceeds it to slow cores, and the figure would be of
  another processor. The schedule stays the same, so builds still rotate, but
  the exchange of cores means nothing without pinning. Where the system can
  pin, an unpinned read stays refused: it would be a worse read of the same
  thing. No threshold judges the efficiency cores' share (S3).

  **Done.** `composition/read_host.rs` describes the host by four readings:
  pinning, the CPU clock, the topology and the core types. `NpsLoad` and a
  scaling point carry `pinned`, written only when false, and
  `efficiency_core_share`, which a session's CPU time gives where the platform
  has it. Tests, on Windows and in WSL: the figures and shares on scripted
  engines; both reads end to end on a host with pinning turned off by a hidden
  flag, with the labels in text and JSON, too many engines or threads and
  `--cores` refused. The dry runs of `nps` (single, pinned, session, loaded,
  scaling), `match` and `sprt` are byte for byte those of `master` on both
  systems, but for the loaded read that Linux used to refuse.
- **34 End the engines when the CLI is killed on macOS — `I2`, DONE
  2026-12-21.** Windows ends
  them with a job object and Linux with a parent-death signal. macOS has
  neither, so an engine lives on until it notices that its input closed.
  **Exit:** on a Mac, a killed CLI leaves no engine behind, even one that
  ignores the end of its input, and an ordinary stop still works.

  **Done.** `engine_guard.rs` forks a small process before the first engine. It
  holds the read end of a pipe and a list of the engines' process groups; the
  system closes the CLI's end when the CLI dies, and the guard kills the groups
  still listed. It is out of the terminal's reach, holds none of the CLI's files
  and ends with it. An engine started in the instant before the CLI is killed can
  miss the list, and then ends with its input as before. The test that kills the
  CLI uses engines that ignore a closed input
  (`engines_are_reaped_when_the_harness_is_killed` in `engine_processes.rs`).

  *On a Mac, 2026-12-21* (Apple M4, macOS 27.3): both tests pass, and each fails
  with its bug planted, engines never registered and a guard that kills nothing.
  By hand, Basilisk 1.11.0 against Rarog 2.7.0, two games at once: after the
  ordinary end, Ctrl-C from a terminal, `kill -9` of the CLI and the terminal's
  closing, no engine and no guard was left, and a pipe reading the CLI's output
  closed, within 1 ms of the kill. While the match ran, the guard held its own
  pipe open and nothing else, and had used 0.01 s of CPU time.
- **35 The readings of macOS — `V`, then `I2`, DONE 2026-12-21.** The CPU
  time, page faults and efficiency-core time of a process, and the counts of
  performance and efficiency cores, written from Apple's published headers.
  **Exit:** on an Apple Silicon Mac the CPU time of a spinning process agrees
  with wall time at 5 ms and 50 ms, the efficiency-core time is right for a
  process kept there, the suite passes, and a loaded null read is recorded
  with its spread.

  **Done.** `cpu_time/macos.rs` reads `proc_pid_rusage`, version 6 with the
  time on performance cores and version 4 before macOS 13, and the page faults of
  `proc_pidinfo`; `core_types.rs` reads `hw.perflevel*`. Measured on an Apple M4
  with four performance and six efficiency cores, macOS 27.3:

  - *Core types:* `capabilities` gives 4 performance, then 6 efficiency, as
    `sysctl` does.
  - *The clock:* the times are in Mach units, as assumed. CPU over wall time of a
    spinning fixture is 0.997 to 0.999 at 50 ms and 0.989 to 0.995 at 5 ms, with
    no steps, so one search is resolved.
  - *Efficiency cores:* a fixture under `taskpolicy -b` has a share of 1.0 in
    all 16 engine cycles, and without it of 0.0023 at most.
  - *Rosetta:* the whole suite runs as an Intel build. The new tests failed there:
    a translated process is told that a Mach unit is 1 ns while the kernel still
    counts 24 MHz units, so every CPU time was 41.7 times too small, in the host
    load as well, which has been so since it was added. Such a process now takes
    the rate from `hw.tbfrequency`, and Intel and Arm builds of the CLI read
    Intel and Arm engines alike. Native processes convert as before. This says
    nothing of a real Intel Mac, which was not read.

  Tests: the CPU time against `getrusage`, which counts in microseconds, in both
  places that convert it, and a background process whose time is on efficiency
  cores (`cpu_time/macos.rs`, `host_load/os.rs`). Each fails with its bug planted:
  no conversion, and the performance-core time taken as the share.

  *Loaded null reads:* Basilisk 1.11.0, copies that differ in appended bytes, 120
  positions at 150,000 nodes, 64 MB, six cycles in 26 to 31 s. The reads ran in
  the order of the columns 1, 3, 2, 4, with only the desktop running beside them.
  A cycle's rate here is the mean over all its engines.

  | | 2 engines | 2 again | 4 engines | 4 again |
  |---|---|---|---|---|
  | B against A | −0.049% | −0.025% | +0.005% | −0.037% |
  | Welch 95% | one build an arm | one build an arm | −0.14% to +0.15% | −0.17% to +0.10% |
  | median cycle rate, MNPS | 4.14 | 4.13 | 3.55 | 3.43 |
  | cycles from their median | −0.45% to +0.35% | −0.05% to +0.03% | −2.0% to +6.3% | −2.1% to +4.8% |
  | CPU over wall, median | 0.9988 | 0.9987 | 0.9972 | 0.9970 |
  | CPU over wall, lowest | 0.9973 | 0.9986 | 0.9970 | 0.9930 |
  | efficiency share, mean | 0.14% | 0.03% | 0.85% | 1.45% |
  | efficiency share, highest | 0.75% | 0.06% | 1.78% | 3.50% |

  No search differed. With all four fast cores the engines stayed on them, but
  each was 14 to 17% slower and its rate fell in every cycle of both reads. Shared
  cache and a falling processor clock are both possible causes; neither was
  measured. Both arms slowed alike, so the difference held. `docs/cli/nps.md`
  advises to leave two fast cores free; the limit stays at their number.
- **36 The readings of Windows Arm64 — `V`, then `I2`, DONE 2026-12-21.** `held_ns` and
  `nps --loaded` need a CPU clock that resolves a search. Windows x64 counts
  a process's cycles against the time-stamp counter; whether the same call
  has a usable, constant rate on Arm64 is not known, and it is not guessed.
  **Exit:** the rate is measured on such a PC, on each of its core types; if
  it is constant the reads are enabled there with that evidence, and if not
  the refusal and the documents say what was found.

  **Done.** Windows counts a thread's cycles at one constant rate there,
  whatever the core type and the clock speed, so its cycles are CPU time as on
  x64. `cpu_time/windows_arm64.rs` measures the rate at the start and
  `cpu_time/windows.rs` does the rest for both; its x64 code is unchanged.
  Measured on a Snapdragon X X1P64100, Windows 11 build 26300, balanced power
  plan, on mains unless said: CPUs 0 to 3 are efficiency class 0, CPUs 4 to 9 class 1.

  - *By CPU*, `tools/cycle_rate.py`, the highest round of each CPU in MHz:

    | | CPU 0 | CPUs 1 to 3 | CPUs 4 to 9 |
    |---|---|---|---|
    | 100 ms, three runs | 2,912 to 2,936 | 2,958 to 2,973 | 2,949 to 2,970 |
    | 100 ms on battery, two runs | 2,895 to 2,932 | 2,943 to 2,965 | 2,929 to 2,972 |
    | 5 ms, two runs | 2,968 to 2,971 | 2,969 to 2,974 | 2,969 to 2,974 |
    | 5 ms on battery, two runs | 2,953 to 2,974 | 2,973 to 2,975 | 2,971 to 2,992 |
    | 100 ms, CPUs 1, 5 and 9 busy | 2,921 | 2,973 to 2,979 | 2,968 to 2,973 |

    The last row is without the three busy CPUs, which read half, as they should.
    The first battery row is without one round on CPU 2, where the process read
    3,070 MHz. Its measuring thread read at most 2,957 there, and at most 2,978 in
    any round on battery, so another thread of the tool ran too.
    Long rounds read low because each contains interruptions, CPU 0 the most.
  - *Against the clock speed.* That tool cannot tell a constant rate from a clock
    that stays the same, so a probe compared it with the processor's own cycle
    counter, in slices of about 250 µs in which a chain of multiplies shows that
    the thread was not interrupted. The processor ran between 700 and 3,400 MHz,
    the slow slices after a sleep, on both core types. The median rate stayed
    between 2,960 and 2,975 MHz at every speed, and was 2,974.9 MHz on every CPU
    at full speed. On battery every CPU ran at five or more speeds from 700 MHz up,
    and the median rate stayed between 2,968 and 2,976 MHz at each.
  - *The measured rate:* the mean of the windows that lost nothing gave 2,975.3
    to 2,976.0 MHz in 40 measurements on a quiet host and 2,975.5 to 2,976.0 with
    three busy processes on the same CPU, an error below 0.03%. A resumed read
    measures it again; within one process it is the same for both arms.
  - *A waiting process* collected 79,162 cycles in a second, 27 µs.
  - *Loaded reads* of the fixture, six cycles on each of three pairs of cores:
    searches that spin for 50 ms read 49.7 to 50.1 ms of CPU time, and those of
    5 ms 4.93 to 5.10 ms.
  - *CPU over wall time* is 0.99 at 50 ms and 0.96 at 5 ms with the engines in
    different clusters of cores, and 0.96 and 0.71 in one. In one cluster each
    search waits about 2 ms more, because the others fall asleep and must
    wake up: with one CPU of each kept busy the wait is 0.2 ms again. It is wall
    time outside the engine's CPU time, so the rate does not contain it.
  - *Loaded reads on battery* gave 47.2 to 50.1 ms and 4.8 to 5.6 ms of CPU time,
    and a median CPU over wall time of 0.91 to 0.93 and 0.56 to 0.70. After a wait
    the processor starts at 700 MHz there, so waking and everything beside the
    spinning take longer.

  Not measured: another Arm64 processor, and an x64 build of the CLI under
  emulation. The x64 build was not compiled on this PC.

  Tests: a process that spins uses as much CPU time as wall time, and interrupted
  windows do not lower the rate (`windows_arm64.rs`); the counters' and the loaded
  read's tests now run there too; a loaded read without a CPU clock is refused, on
  every platform (`composition/nps.rs`). Each new test fails with its bug planted.

  The host load stays on its 15.6 ms ticks there. With a constant rate it could
  become exact, as on x64, if the idle cycles of a CPU count at the same rate,
  which was not measured.
- **37 Tests on the three platforms that have none — `I1`, DONE 2026-12-21.**
  Linux Arm64,
  Windows Arm64 and macOS Intel get an archive and a smoke test but no test
  run. **Exit:** the suite runs on all three in every pull request within the
  8 minutes of S6, or the cheapest useful form does, with its cost recorded.

  **Done.** `ci.yml` runs the debug suite on `ubuntu-24.04-arm`,
  `windows-11-arm` and `macos-15-intel` too, beside the other jobs. The
  repository is public, so its runners cost nothing, and the macOS Intel job is
  the only test on real Intel Mac hardware. In the two runs of pull request #25
  the new jobs took 43 s to 1 min 11 s (Linux Arm64), 2 min 5 s to 2 min 53 s
  (Windows Arm64) and 2 min 25 s to 3 min 35 s (macOS Intel), against 52 s to
  1 min 46 s for the old test jobs; the whole CI workflow of the green run,
  `ece7087`, took 4 min 14 s, and its slowest jobs remain the archives, up to
  3 min 59 s. The first run's macOS Intel job failed on a test of step 38's that
  planned CPUs given by hand on the real host, which macOS now refuses; the test
  was fixed on a Mac (`c97099f`). A pondering test that failed in 2 of 60 runs
  on a crowded host, on `master` too, gives the harness 50 ms to read the early
  answer.

- **38 `--placement auto` without a choice between core types — `R2`, then
  `I2`, DONE 2026-12-21.** The maintainer's decision of 2026-12-21, after the
  review of step 32: `auto` takes the highest class where classes differ, so
  Windows and Linux behave differently on a hybrid processor, and on Linux only
  some kernels tell the classes. Which cores a run should use depends on what
  it measures, and only the user knows that. **Exit:** `auto` counts cores
  alike everywhere; where the cores it may use are of more than one known type
  it refuses with each type's CPUs and all of them; a host known to mix types
  without saying which is refused too; one that tells nothing is taken as it is;
  a system that cannot pin says so; `nps --scale-threads` follows and takes
  `--cores`.

  **Settled (`R2`).** A refusal and not a warning: a user who types `auto`
  asks the CLI to choose, and a warning would let a resumed run move to other
  cores unnoticed. The user's own list is always accepted, mixed or not, which
  is how a long tournament uses every core on purpose. Other runners do not
  tell core types apart at all; fishtest has an open request to warn of them.
  The default stays `--placement off`. Core types are recognised without a
  list of processors: Windows' efficiency classes, every counter unit of the
  Linux kernel that lists its CPUs, differing capacities, and the processor's
  own mixed-types flag on AMD.

  **Done.** `placement.rs` (`one_core_type`) checks the cores `auto` may use,
  after the allowed set and before the headroom, against `core_types`; the rule
  that kept the highest class is gone. `HostCpus` and the scaling sweep pass
  the core types, `pinning_available` gives the reason where nothing can be
  pinned, and a sweep with `--cores` takes one CPU of each listed core. The
  recorded hybrid layout in `docs/fixtures/phase3/topologies.json` now expects
  the refusal. Tests: the refusal with its lists, a one-type allowed set and a
  mixed list of the user's own (`placement.rs`); a host known to mix types, a
  class known for some cores only, counter units of any name (`core_types.rs`);
  `match` planning on a hybrid host and without pinning (`match_runner.rs`);
  the sweep on listed cores and the refusal of two CPUs of one core
  (`tests/cli/nps.rs`); the macOS refusal, which runs only there
  (`tests/cli/cpu_allocation.rs`). Each fails with its bug planted. Games with
  `off`, a list or `auto` on a host of one type are planned as before; only
  `auto` on a hybrid host changes. The maintainer's Snapdragon X Plus reports
  two efficiency classes (step 36), so `auto` is refused there, the one real
  hybrid at hand.

  *On both machines, 2026-12-21.* Snapdragon X Plus, at c97099f: `capabilities`
  gives 6 cores of efficiency class 1 and 4 of class 0; `match --placement
  auto` exits 2 with "efficiency class 1 4-9; efficiency class 0 0-3" and
  "(0-9)", and each of the three lists is accepted; `nps --scale-threads` is
  refused the same way and runs with `--cores 4,5`. Two tests of
  `tests/cli/cpu_allocation.rs` expected `auto` to succeed and failed there.
  They now expect the refusal where the allowed CPUs are of several types, and
  fail with that branch taken out; restricted to the CPUs of either type alone,
  `auto` is accepted and they check the thread warning. Apple M4, macOS 27.3,
  at e6d98b6: `--placement auto`, `--placement 0-3` and `--a-cores 0
  --b-cores 1` each exit 2 with "this system cannot pin a process to a CPU" and
  the reason, and `--placement off` exits 0; the dry run of an unpinned sweep
  has `"pinned": false`, and `--cores 0` is refused.

- **39 Speed and depth by side — `I1`, DONE 2026-12-21.** Basilisk's answer
  to the 0.7.0 adoption question (2026-12-21): its `smp_read.py sides` reads,
  for every multi-thread comparison, each side's rate over its own time, its
  depth and the ratio of the sides, over the run and over each fifth of the
  games, from the CLI's own move comments. Nothing in it is Basilisk's, and
  which ratio counts stays with the project. **Exit:** `stats`, `result.json`
  and `results.txt` give those figures, equal to hand arithmetic on a recorded
  run, and nothing else changes.

  **Done.** `pgn_telemetry.rs`: each engine's `engine_time_nps`, total nodes
  over the summed `t - h` of the moves where it is positive, and `sides` for a
  run of two engines with the ratio B over A and the fifths, ordered by the
  journal and with its start and end stamps. `nodes_per_second` keeps its
  meaning. Tests: six games written in another order than they ended, with an
  answer whose overhead exceeded its time, give the speeds, the ratio, every
  fifth's games, window and depths by hand (`pgn_telemetry.rs`); the date of a
  stamp, a leap day included (`composition/stats.rs`). Each fails with its bug
  planted: the non-positive time kept, the PGN's order, the ratio inverted, the
  charged time. The golden run files gain only `sides` and the new lines of
  `results.txt`, whose times the comparison masks. In WSL, Rarog against itself
  for 10 games at 40 ms: 1.81M and 1.78M NPS over their own time against 1.53M
  and 1.49M over the charged time, ratio 0.986, five fifths of two games.

### Deferred

Not steps until reopened; each needs its own evidence first.

- **10.9h** — Placement per platform research note (Linux isolated cores
  and IRQ affinity, macOS advisory contract, WSL excluded). Reopens on a
  Linux or macOS placement report, or before CLI 1.0.0 —
  [record](docs/architecture/phase-10-record.md), item (r).
- **Replicates of one binary in an NPS arm** — an explicit opt-in that takes
  several copies of the same bytes, with the interval labelled "between
  replicates of one binary, build variation not included"; today they are
  refused. For two option settings of one binary, and for reproducible
  builds. Reopens when a project plans such a read (Rarog, 2026-12-21).

Closed on 2026-12-21, as no project has asked for them: 10.9p, two games per physical
core, and the 10.9g probes
([record](docs/architecture/phase-10-record.md)); and asynchronous SPSA, which
[`spsa-overlap-decision.md`](docs/architecture/spsa-overlap-decision.md) had
already declined.

### Recurring procedures

Not steps: they are never done.

**Declaring a platform supported.**

- Full test suite green there, debug **and** optimized
  (`cargo test --workspace --all-targets --profile ci-release`).
- Affinity, process, timer and filesystem capabilities or fallbacks
  implemented, tested and documented there.
- The exact released CLI artifact passes `--version`, `--help`, headless
  `self-test` and one deterministic JSON-mode workflow.

**After changing anything that runs games.**

- Re-run the oracle replay and controlled live parity on compatible shared
  fields (`docs/fixtures/`), and repeat the release-candidate matrix.
- Consider a real-machine calibration after material clock, scheduling or
  affinity changes; it is evidence, not a release or usage prerequisite.
- Bump the harness version in run records, and `stats_version` if any
  reported statistic changed definition — with a changelog entry.

**After completing a generic workflow.**

- Migrate the corresponding validation-engine harness workflows.
- Compare old and new resolved inputs, schedule, durable artifacts and
  statistics.
- Archive the old generic implementation only after parity; retain
  declarative configs and thin project-policy and CI invocations.
- Record an exception as either a CLI mechanism gap or intentional
  engine-specific policy.

**Cutting a release** is [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md)
*Releases*: the release commit on a branch from `master` (version,
`Cargo.lock`, the changelog dated, `cargo xtask release-check vX.Y.Z`), a
pull request titled "Release X.Y.Z" green in both required checks and
squash-merged, then the annotated tag on the merged `master`. The finished
steps' text moves to the release's record under `docs/architecture/`. The
next pull request that changes the product reopens the version at the next
`-dev`.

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
| `crates/colosseum-cli/src/{match_runner,sprt_runner,spsa_driver,tournament_driver,nps_driver}.rs` | the harness drivers |
| `crates/colosseum-cli/src/{run_directory,run_record,config_diff}.rs`, `build.rs` | run directories, resume previews, run records and the build's identity |
| `docs/architecture/` | ADRs, the specification record, the Phase 0–9, Phase 10, requests and release records, the qualification, the design records (`spsa read` definitions, overlap, host load, cohort NPS reads) |
| `docs/cli/` | user documentation; `command-reference.md` is generated by `colosseum-docs` |
| `docs/fixtures/` | per-phase acceptance manifests and the recorded parity commands |
| `docs/fixtures/statistics/` | statistics recorded from other runners, with provenance, and the oracle matrix |
| `tests/fixtures/` | recorded tunes and the annotated PGN that tests read |
| `tools/release/` | tag/version/changelog validation, archive staging, the two archive smoke scripts |
| `tools/xtask/` | the one build entry point: `build`, `package`, `release-check`, called by both release workflows |
| `CLAUDE.md` | workspace conventions, including why engines are kept per slot |
