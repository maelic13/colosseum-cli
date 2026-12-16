# Colosseum CLI

`maelic13/colosseum-cli`: Colosseum CLI, a headless tool for testing ordinary
UCI chess engines. GPL-3.0. The primary development machine is Windows.
Releases are plain `vX.Y.Z` tags.

The desktop application, Colosseum, is a separate product in its own
repository, `maelic13/colosseum` (local checkout `D:\code\colosseum`). Its
plan to drive this CLI through a process protocol (ADR-0011, ADR-0012) is
`PLAN_GUI.md`, under revision. The 1.x egui application, which once lived
here, is maintained there in `legacy/`; nothing of it remains in this
repository.

## Workspace

| Crate | Role |
|---|---|
| `colosseum-core` | Pure domain logic, no I/O: option, time, format and adjudication types, pairings, standings, rating math (`ml_ratings`, `performance_rating`, `rating_error`), SPRT/LOS and pentanomial statistics, SPSA, the RNG contract |
| `colosseum-application` | Runtime-neutral use cases, launch/run models and driven ports |
| `colosseum-uci` | UCI protocol + engine process management (spawn, handshake, search) |
| `colosseum-engine` | The one-game runner, PGN, openings, incident forensics (feature `runner`) and OS topology/allowed-CPU/affinity adapters (feature `platform`) |
| `colosseum-cli` | The headless composition root; ordinary UCI executables only. `composition.rs` holds the parser, dispatch and shared resolvers, with one module per command in `composition/` |

The Rust toolchain is pinned in `rust-toolchain.toml` (1.100.0); updating it is
its own pull request. Commands: `cargo check --workspace --tests`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo test --workspace --all-targets`; run the
CLI with `cargo run -p colosseum-cli -- --help`; builds and archives through
`cargo xtask build|package cli`. Before implementation work, read `AGENTS.md`,
`PLAN.md` and `GUIDE.md` (and `PLAN_GUI.md`, `GUIDE_GUI.md` for the desktop
programme). `PLAN.md` and `GUIDE.md` are the maintainer-facing requests plan
(policy, binding requirements and open steps) and the board of its open
steps; finished steps are recorded under `docs/architecture/`; `README.md`, `packaging/cli/README.md`, `docs/cli/` and
`CHANGELOG.md` are **user-facing** (keep them simple, no phase/internal-
method detail); `docs/DEVELOPMENT.md` holds implemented build, test, workspace
and release facts.

The user's real engine binaries are in `D:\chess\engines\` (37-entry library
incl. old, buggy engines — Rybka, Junior, Hydra — that crash/misbehave; treat
engine bugs as a real possibility when diagnosing, see the incident reports).

## Architecture in one paragraph

Every command resolves its inputs (command line over run file) into a run
directory: the resolved configuration and its hash, the engine executables'
hashes, one master seed, an append-only journal of committed games, the PGN,
checkpoints, a run record and the results. The drivers (`match_runner`,
`sprt_runner`, `spsa_driver`, `tournament_driver`) launch games up to the
concurrency limit on CPU slots from the placement plan, and each game is played
by `colosseum_engine::runner` through two UCI engine processes. Resume replays
the journal; a changed configuration is refused. Faults are classified and
counted, never folded into a score.

## Conventions that matter (learned the hard way)

- **Engine identity is "name version"** (e.g. `Basilisk 1.7.0`) wherever a
  single string names an engine; a client that keeps name and version
  apart passes the joined string as the label.
- **Ratings are always a joint ML recompute** (`ml_ratings`, Ordo-style,
  anchored to the participants' starting mean unless pinned) from the
  standings — never incremental K-factor Elo. Every engine carries
  `PRIOR_WEIGHT` virtual draws against its own prior (Bayesian damping — one
  win must not produce a capped ±400 split). Error bars via `rating_error`
  (Fisher information). The CLI computes; a client passes starting ratings,
  pins what must not move, and keeps the CLI's figures (`PLAN_GUI.md` §G1,
  ratings, 2026-09-29).
- **Numbers, not verdicts** (PLAN §S3, 2026-11-20): the CLI reports figures
  and their definitions; a project applies its own thresholds. A request
  for one project's threshold or verdict is refused, with the figures it
  needs offered instead.
- **UCI option mapping is allowlist-based**: thread/hash options are matched
  by exact (whitespace/case-insensitive) names (`is_thread_option`,
  `is_hash_option`) — substring heuristics corrupted options like Rybka's
  "CPU Usage" (a % throttle) before. An unrecognised name is a visible miss,
  not silent corruption.
- **Engine processes: kept per slot by default.** The CLI keeps each slot's
  engines between games (`--engine-processes per-slot`, the Phase 10 record,
  item (ae)), replacing one after any fault: fresh processes put an engine's
  one-time work inside a game's search (an engine's KPK bitbase forfeited games
  that way), and fastchess keeps its engines too. Tournaments and gauntlets
  keep them per slot too since CLI 0.3.0 (maintainer decision 2026-10-14):
  fast fixed-node games paid ~340 ms of spawn and handshake per
  ~0.75 s game; `--engine-processes per-game` restores fresh processes for
  old engines that leak state across `ucinewgame`.
- **Durable writes are never silent**: a failed journal, PGN or checkpoint
  write ends the run as an infrastructure error.
- Serde configs tolerate unknown/missing fields (`#[serde(default)]`), so
  added fields stay compatible with existing run files and run directories.

## Verifying changes

Unit/integration tests cover core math, committed statistics fixtures, the
drivers against fixture engines, and the CLI surface
(`cargo test --workspace --all-targets`). The required suite is
repository-only. Real-engine runner/UCI smoke targets require the explicit
`real-engine-smoke` feature and `COLOSSEUM_SMOKE_ENGINE`; they do not count as
release or platform evidence. A change to anything that plays games repeats the
oracle replay and parity checks (`PLAN.md` §S8, *Recurring procedures*).

## Implementation and commits

Steps are implemented in their plan's order of work (the boards in
`GUIDE.md` and `GUIDE_GUI.md`, generated from `PLAN.md` and `PLAN_GUI.md` by
`python tools/guide_board.py`), with the step's exit criterion demonstrated
before proceeding. The requests plan numbers its steps (1, 2, …) and the
GUI plan letters them (A, B, …). Complete one step—including tests,
documentation and status evidence—then commit it before starting the next.
Use a short imperative subject naming the outcome, preferably including the
step identifier. Never add `Co-authored-by` or assistant-attribution trailers.
Work happens on a short-lived branch from `master` that lands as one squash
commit through a pull request with a short, simple title and description
(no " (#N)" pull-request number in the squash subject);
nothing is pushed to `master` directly, and a release is an annotated `vX.Y.Z`
tag on the merged `master` (`docs/DEVELOPMENT.md` *Delivery* and
*Releases*). The full worktree, architecture and commit rules
are binding in `AGENTS.md`.
