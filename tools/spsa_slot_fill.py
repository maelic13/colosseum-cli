#!/usr/bin/env python3
"""Slot fill and games per hour of a recorded run, and of the same games
under other SPSA launch rules.

    python tools/spsa_slot_fill.py <run directory>

The run directory is only read. The first part is a measurement: every game's
slot span is in `games.jsonl`, so the wall time, the games per hour and the
share of slot time that held a game are facts of the run. It works for any
command's run directory.

The second part, for a tune, is a replay and not a measurement: the recorded
spans are laid out again, in schedule order, under the rule that a game of
iteration k may start once iteration k - L - 1 is committed (`--overlap L`;
0 is the synchronous rule), for several L and several shapes. It assumes a
game lasts as long under another rule as it did in the run. The synchronous
row is the check on that: it must reproduce the measured figures.

Standard library only.
"""

from __future__ import annotations

import argparse
import heapq
import json
import statistics
import sys
from pathlib import Path

# A pause between two games longer than this is a stop and a resume.
SESSION_GAP_SECONDS = 60.0


def load(run_directory: Path) -> list[dict]:
    games = []
    with open(run_directory / "games.jsonl", "r", encoding="utf-8") as handle:
        for line in handle:
            if not line.strip():
                continue
            game = json.loads(line)["game"]
            slot = game.get("slot")
            if slot is None:
                sys.exit(f"game {game['number']} has no slot span; the run predates them")
            games.append(
                {
                    "number": game["number"],
                    "iteration": game.get("iteration"),
                    "start": slot["started_unix_us"] / 1e6,
                    "end": slot["ended_unix_us"] / 1e6,
                }
            )
    if not games:
        sys.exit("the journal holds no game")
    return games


def measure(games: list[dict], slots: int) -> tuple[float, float]:
    """Wall seconds over the run's sessions and the slot time that held a
    game."""
    ordered = sorted(games, key=lambda game: game["start"])
    wall = 0.0
    session_start = ordered[0]["start"]
    latest_end = ordered[0]["end"]
    sessions = 1
    for game in ordered[1:]:
        if game["start"] - latest_end > SESSION_GAP_SECONDS:
            wall += latest_end - session_start
            session_start = game["start"]
            sessions += 1
        latest_end = max(latest_end, game["end"])
    wall += latest_end - session_start
    busy = sum(game["end"] - game["start"] for game in games)
    spans = sorted(game["end"] - game["start"] for game in games)

    def quantile(share: float) -> float:
        return spans[min(len(spans) - 1, int(share * len(spans)))]

    print(f"games {len(games)}, slots {slots}, sessions {sessions}")
    print(f"wall {wall / 3600:.3f} h, {len(games) / wall * 3600:.0f} games per hour")
    print(f"slot fill {busy / (slots * wall):.4f} (game spans over slots x wall)")
    print(
        "game span, seconds: mean %.2f, median %.2f, p05 %.2f, p95 %.2f, p99 %.2f, max %.2f"
        % (
            statistics.mean(spans),
            quantile(0.5),
            quantile(0.05),
            quantile(0.95),
            quantile(0.99),
            spans[-1],
        )
    )
    return wall, busy


def replay(spans: list[float], slots: int, per_iteration: int, overlap: int | None):
    """Lay the spans out again in schedule order. Returns wall seconds, slot
    fill and the share of iterations whose first game started while the
    iteration before was still uncommitted. `overlap=None` is no rule: a
    fixed match."""
    total = len(spans)
    iterations = total // per_iteration
    free = slots
    now = 0.0
    running: list[tuple[float, int]] = []
    next_game = 0
    finished = [0] * iterations
    committed = 0
    busy = 0.0
    overlapped_starts = 0
    while next_game < total or running:
        while free > 0 and next_game < total:
            iteration = next_game // per_iteration
            if overlap is not None and iteration > committed + overlap:
                break
            if next_game % per_iteration == 0 and iteration > committed:
                overlapped_starts += 1
            heapq.heappush(running, (now + spans[next_game], next_game))
            busy += spans[next_game]
            next_game += 1
            free -= 1
        now, game = heapq.heappop(running)
        free += 1
        finished[game // per_iteration] += 1
        while committed < iterations and finished[committed] == per_iteration:
            committed += 1
    return now, busy / (slots * now), overlapped_starts / iterations


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("run_directory", type=Path)
    options = parser.parse_args()

    record = json.loads((options.run_directory / "run-record.json").read_text(encoding="utf-8"))
    workflow = record["workflow"]
    slots = workflow["execution"]["concurrency"]
    games = load(options.run_directory)
    measure(games, slots)
    if record["command"] != "spsa":
        return

    settings = workflow["settings"]
    per_iteration = settings["games_per_iteration"]
    print(
        f"tune: {per_iteration} games per iteration, overlap {settings.get('overlap', 0)}, "
        f"{len(games) // per_iteration} iterations"
    )
    games.sort(key=lambda game: game["number"])
    spans = [game["end"] - game["start"] for game in games]
    spans = spans[: len(spans) // per_iteration * per_iteration]

    print()
    print("replay of these spans in schedule order, by launch rule:")
    print("rule                  wall h  games/h    fill  x sync  overlapped starts")
    base = None
    for label, overlap in [
        ("synchronous", 0),
        ("overlap 1", 1),
        ("overlap 2", 2),
        ("overlap 4", 4),
        ("no rule (a match)", None),
    ]:
        wall, fill, overlapped = replay(spans, slots, per_iteration, overlap)
        rate = len(spans) / wall * 3600
        base = base or rate
        print(
            f"{label:20s} {wall / 3600:7.3f} {rate:8.0f}  {fill:.4f}  {rate / base:6.3f}  {overlapped:.3f}"
        )

    print()
    print("slot fill at other shapes, the same spans (games per iteration x slots):")
    overlaps = [0, 1, 2, 4, 8, 16]
    print("  shape      " + "  ".join(f"L={overlap:<3d}" for overlap in overlaps))
    for shape_games, shape_slots in [
        (30, 15),
        (32, 14),
        (16, 15),
        (8, 15),
        (2, 15),
        (30, 30),
        (64, 30),
        (32, 60),
    ]:
        usable = spans[: len(spans) // shape_games * shape_games]
        if not usable:
            continue
        row = [replay(usable, shape_slots, shape_games, overlap)[1] for overlap in overlaps]
        print(f"  {shape_games:3d} x {shape_slots:3d}  " + "  ".join(f"{fill:.3f}" for fill in row))


if __name__ == "__main__":
    main()
