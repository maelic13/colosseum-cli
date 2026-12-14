# Phase 8.1 — release-candidate runner parity

The controlled Phase-4B live comparison was repeated on 2026-09-22 against
current FastChess and Cute Chess releases and the source the release is cut
from. Each run used the same Rust engine 2.3.1 executable on both arms, depth 1, four
colour-reversed pairs, no opening book, concurrency 1 and deliberately early
draw adjudication. Each runner finished in seconds.

The matrix was first recorded on 2026-08-03 against a release candidate. It was
re-recorded here because that candidate is not the source being released, and
because the Rust engine 2.3.1 build the original hashes belong to (SHA-256
`2a95390d…`) is no longer on the reference host: a record nobody can reproduce
is not evidence. Both external runners are the exact binaries recorded before,
and **both external transcripts came back byte-identical** to the ones recorded
in August — the deliberately early draw rule ends all eight games the same way
whatever the engine plays, and the transcripts carry no timing. Only the
Colosseum observation moved, onto the source being released.

## Reproducible identities

| Component | Version / commit | SHA-256 |
|---|---|---|
| FastChess | 1.8.0-alpha, CI commit `072859b` | `8444e73965ae44e716cde1bb546a7d7c8c9fc7a442a44194a0c71a3bffa7dd0d` |
| Cute Chess CLI | 1.5.1, Qt 6.8.3 | `8889f9582dc688c567704cf083f6025baf77f791cde903698c70b3420caf5d7e` |
| Colosseum CLI | 0.1.0 release source, Phase 10.10 | `3206ce79a6aab188c2b2f6b90ac6d6739c0f99f55265d9b88ba5ea6cf45a646f` |
| Rust engine | 2.3.1 Windows PEXT PGO | `033f66334385e30ad358293a411e72508fa5edf04d6fc57310bc545b39046898` |

The versions were checked against the official
[FastChess 1.8.0-alpha release](https://github.com/Disservin/fastchess/releases/tag/v1.8.0-alpha)
and [Cute Chess 1.5.1 release](https://github.com/cutechess/cutechess/releases/tag/v1.5.1).

## Commands

Paths are represented by stable placeholders because executable location is
not part of runner semantics.

```text
<fastchess> -engine cmd=<engine> name=A -engine cmd=<engine> name=B -each depth=1 -rounds 4 -repeat -concurrency 1 -draw movenumber=5 movecount=2 score=10000 -ratinginterval 8

<cutechess-cli> -engine cmd=<engine> name=A -engine cmd=<engine> name=B -each proto=uci tc=inf depth=1 -rounds 4 -games 2 -repeat -concurrency 1 -draw movenumber=5 movecount=2 score=10000 -ratinginterval 8

<colosseum-cli> sprt <engine> <engine> --max-pairs 4 --model normalized --elo0 0 --elo1 5 --alpha 0.05 --beta 0.05 --a-depth 1 --b-depth 1 --draw-adjudication --draw-move 5 --draw-moves 2 --draw-score-cp 10000 --dir <run-dir> --json --seed 123 --placement off
```

### Repeating this comparison

Run the commands exactly as written; they are the commands that run, against
the binaries the table above names. The 2026-09-22 run named its SPRT design
`--preset gainer`; the presets were removed in requests step 1 (2026-11-20),
so the command above writes out the values the preset stood for — normalized
Elo, nElo [0, 5], alpha and beta 0.05 — and is the same test. The Colosseum
one carries
`--draw-adjudication` because adjudication is off unless asked for; the
2026-08-03 run used the same arguments without that flag, which then enabled
adjudication implicitly. The record was repaired on 2026-09-21 and re-recorded
on 2026-09-22 with the whole matrix, so the command, the hashes and the
observation now describe one run of the released source.

Do not drop the draw parameters to make the command parse. The deliberately
early draw rule is what makes all eight games draw and gives the three runners
one outcome to compare. Without it the games play out, and the comparison is
against different conditions — which reads as a parity divergence that is not
one. The FastChess and Cute Chess commands are unaffected.

## Result and boundary

All three runners agree on every shared oracle field: eight games, four
complete colour-reversed pairs, 0/8/0 W/D/L, 100% draws, draw-adjudication
termination and zero engine faults. FastChess and Colosseum additionally agree
on pentanomial `[0, 0, 4, 0, 0]`.

Two differences are expected and are not parity failures:

- FastChess and Cute Chess completed fixed matches with exit 0. Colosseum ran a
  deliberately capped SPRT, so it correctly returned `INCONCLUSIVE` and exit 4.
- The all-draw sample has zero variance. External display of NaN/infinity and
  Colosseum's typed unavailability are presentation differences, not finite
  statistics to compare.

## Repeated for requests step 2, 2026-11-22

The refactor of `colosseum-cli` (requests step 2) was checked against this
matrix on the maintainer's Windows 11 Pro development machine, where FastChess
1.8.0-alpha (the hash above) is installed but neither Cute Chess nor the
recorded Rarog 2.3.1 build is. Every arm used Rarog 2.3.2 (SHA-256
`b6c4bd19…`), which the early draw rule makes immaterial.

- FastChess, run as written: the transcript is the recorded one, byte for
  byte once its Windows line endings and one trailing blank line are
  removed, as the committed copy has them.
- Colosseum, with the repeat command above, built from the source before the
  refactor (`56f14ea`) and after it, each run in the same directory: exit 4,
  `inconclusive`, eight adjudicated draws in four complete pairs,
  pentanomial `[0, 0, 4, 0, 0]`, zero faults. The two run directories and
  outputs are identical except for timing: elapsed times and the games-per-hour
  rate.
- Cute Chess was not run. Its transcript does not depend on Colosseum, and the
  Colosseum arm it is compared with did not move.

The exact evidence, hashes, commands and exclusions live in
[`docs/fixtures/phase8/parity.json`](../fixtures/phase8/parity.json). The
Colosseum projection is
[`tests/fixtures/statistics/external/phase8-colosseum.json`](../../tests/fixtures/statistics/external/phase8-colosseum.json).
The acceptance test verifies both external transcripts, colour reversal,
artifact hashes, candidate identity and every recorded decision without
requiring external binaries during ordinary test runs.
