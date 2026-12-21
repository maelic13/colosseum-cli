# Colosseum CLI — development guide

<!-- board: generated from PLAN.md by `python tools/guide_board.py`; edit PLAN.md, never this block -->
**Now:** no step in the order of work.

## History — CLOSED

Phases 0–10 built, accepted and corrected the CLI and published CLI 0.1.0;
the engine projects' requests 12.1–12.11 and steps 1–22 followed, published
as CLI 0.2.0–0.6.0, the last on 2026-12-16; steps 10, 11 and 12 were
refused. Evidence: [Phases 0–9](docs/architecture/phases-0-9-record.md),
[Phase 10](docs/architecture/phase-10-record.md),
[requests 12.1–12.11](docs/architecture/requests-record.md),
[CLI 0.6.0, steps 1–22](docs/architecture/cli-0.6.0-record.md), the phase
exit documents and the [ADRs](docs/architecture/adr/README.md).

## Requests

- [x] **23** How many cores an engine kept busy — REJECTED 2026-12-21
- [x] **24** NPS reads with more than two arms — REJECTED 2026-12-21
- [x] **25** A loaded NPS read — DONE 2026-12-21
- [x] **26** Engine processes at a raised priority — REJECTED 2026-12-21
- [x] **27** A warning when an engine's threads outnumber its CPUs — DONE 2026-12-21
- [x] **28** A bestmove sent while pondering — DONE 2026-12-21
- [x] **29** How soon a ponderhit came after `go ponder` — DONE 2026-12-21
- [x] **30** Pin an engine before its first instruction on Linux — DONE 2026-12-21
- [x] **31** CPU time of an engine on Linux — DONE 2026-12-21
- [x] **32** Which cores are fast — DONE 2026-12-21
- [x] **33** Loaded and scaling reads without pinning — DONE 2026-12-21
- [x] **34** End the engines when the CLI is killed on macOS — DONE 2026-12-21
- [x] **35** The readings of macOS — DONE 2026-12-21
- [x] **36** The readings of Windows Arm64 — DONE 2026-12-21
- [x] **37** Tests on the three platforms that have none — DONE 2026-12-21
- [x] **38** `--placement auto` without a choice between core types — DONE 2026-12-21
- [x] **39** Speed and depth by side — DONE 2026-12-21
<!-- end of generated board -->

The board of the requests plan's open steps, generated from
[`PLAN.md`](PLAN.md) by `python tools/guide_board.py` (never by hand; CI runs
`python tools/guide_board.py --check`). Everything else is in `PLAN.md`: the
policy and its decision rules, the architecture and testing requirements,
each open step in full, the deferred items and the recurring procedures.
Finished work is recorded under
[`docs/architecture/`](docs/architecture/README.md). The desktop
application's programme is [`PLAN_GUI.md`](PLAN_GUI.md) with
[`GUIDE_GUI.md`](GUIDE_GUI.md); nothing here waits for it.

## Where things stand

`master` holds **CLI 0.7.0-dev**, reopened after **CLI 0.6.0** (2026-12-16),
the latest release, tagged `v0.6.0`; releases are plain `vX.Y.Z` tags, cut
by the maintainer ([`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) *Releases*).
Work lands on `master` as one squash pull request per piece. The next step is the board's
**Now**; the order of work is a proposal the maintainer may change.

## Current model mapping

PLAN §S8 records each step's stable capability class; this table maps the
classes to the current Claude model and thinking mode and is the only place
model names appear. `PLAN_GUI.md` uses the same classes. Edit it when model
generations change; do not rewrite the roadmap. These are maintainer
judgements, not measured rankings.

| Class | Capability | Claude |
|---|---|---|
| `R3` | Frontier causal/architecture research | Claude Fable 5.1 — High |
| `R2` | Bounded correctness-sensitive reasoning | Claude Opus 5 — High |
| `I2` | Difficult implementation | Claude Opus 5 — High |
| `I1` | Well-specified implementation | Claude Sonnet 5 — Medium |
| `M` | Mechanical/docs/provenance | Claude Sonnet 5 — Medium |
| `V` | Verification/measurement | Claude Sonnet 5 — High |
