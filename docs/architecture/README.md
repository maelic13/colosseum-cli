# Architecture and evidence

Maintainer-facing. The binding policy and requirements and the open steps
are in [`PLAN.md`](../../PLAN.md), the requests plan, with the board of its
open steps in [`GUIDE.md`](../../GUIDE.md); the GUI programme is
[`PLAN_GUI.md`](../../PLAN_GUI.md) with [`GUIDE_GUI.md`](../../GUIDE_GUI.md).
This directory holds what they point at: the command specifications as
first built, the decisions, the definitions, and the record of every
finished step with the evidence that it met its exit criterion. The analyses of the repository before the split
(`current-state.md`, `dependency-inventory.md`, `target-architecture.md`,
`release-architecture.md`, `naming-decision.md`) and the GUI v2 research
(`gui-v2-research.md`) were removed on 2026-11-20; they are in the
repository's history at `56cbd00`, and their decisions are in the ADRs.

## Architecture

| Document | What |
|---|---|
| [`specification.md`](specification.md) | The command-by-command specifications and success criteria the CLI was built and accepted against (PLAN §S2 and §S5 as they stood at CLI 0.6.0, with their numbers) |
| [`fastchess-mechanics.md`](fastchess-mechanics.md) | Source study of fastchess's process, clock and pipe mechanics, with adopt/decline verdicts |
| [`spsa-read-definitions.md`](spsa-read-definitions.md) | The definitions `spsa read` computes, pinned against the engine projects' reference reader |
| [`spsa-overlap-decision.md`](spsa-overlap-decision.md) | SPSA without an iteration barrier: overlapped iterations at a fixed lag, their definitions, the alternatives declined and the evidence |
| [`host-load-measurement.md`](host-load-measurement.md) | What each platform can measure of a host's load outside a run, checked against disturbed runs; the slot figure, the covered CPUs and the 500 ms interval |
| [`nps-cohort-reads.md`](nps-cohort-reads.md) | What a project's cohort NPS read computes, set against `nps`; the schedule, the durable run, the node figures and the intervals agreed with Rarog and Basilisk |
| [`adr/`](adr/README.md) | Architecture decision records |

## Records and acceptance evidence

| Document | What |
|---|---|
| [`phases-0-9-record.md`](phases-0-9-record.md) | The PLAN text of Phases 0–9 as implemented: progress, accepted results, decisions |
| [`phase-10-record.md`](phase-10-record.md) | Every Phase 10 item with rationale and implementation evidence, including the maintainer decisions |
| [`phase-10-qualification.md`](phase-10-qualification.md) | Real-engine qualification: scale, verdict, ratings, tuning recovery and symmetry figures |
| [`requests-record.md`](requests-record.md) | The engine projects' first requests, 12.1–12.11, with their evidence |
| [`cli-0.6.0-record.md`](cli-0.6.0-record.md) | The requests plan's steps 1–22, released as CLI 0.6.0, with the projects' adoption review |
| [`cli-0.7.0-record.md`](cli-0.7.0-record.md) | The requests plan's steps 23–39, released as CLI 0.7.0: the loaded read, the platform gaps and placement on hybrid processors |
| [`cli-0.7.1-record.md`](cli-0.7.1-record.md) | The requests plan's step 40, released as CLI 0.7.1: options checked against the engine before play |
| [`cpus-kept-busy.md`](cpus-kept-busy.md) | How well each platform counts a process's CPU time, and why the CPUs an engine kept busy are not reported |
| `cli-0.3.0-record.md` … `cli-0.5.0-record.md` | What each CLI release changed and why |
| [`phase-0-review.md`](phase-0-review.md) | Phase 0 review of the architecture and release design |
| `phase-2-exit.md` … `phase-8-exit.md` | Exit evidence per phase |
| [`phase-8-parity.md`](phase-8-parity.md), [`phase-8-gap-decisions.md`](phase-8-gap-decisions.md) | Parity against external runners; feature-gap decisions |
| [`phase-9.4-candidate.md`](phase-9.4-candidate.md), [`phase-9.5-coverage.md`](phase-9.5-coverage.md), [`phase-9.6-usability.md`](phase-9.6-usability.md), [`phase-9.7-release-acceptance.md`](phase-9.7-release-acceptance.md) | Candidate identity, coverage acceptance, usability exercise, release acceptance |

The recorded parity commands and per-phase acceptance manifests are in
[`../fixtures/`](../fixtures/), with the statistics evidence recorded from
other runners in [`../fixtures/statistics/`](../fixtures/statistics/).
