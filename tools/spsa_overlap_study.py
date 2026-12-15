#!/usr/bin/env python3
"""Zero-game study: does a tune end in the same place when each iteration's
arms stand on a centre that is a fixed number of updates old?

    python tools/spsa_overlap_study.py [--run-record <run-record.json>] ...

The kernel is the CLI's (PLAN S5.5): c_k = c0 / (k+1)^gamma,
a_k = a0 / (A+k+1)^alpha, r_k = a_k / c_k^2, A = N / 10, the two arms
round_half_away_from_zero(clamp(centre +/- c_k * sign)), and the update
centre += c_k * r_k * D * sign, clamped, with D the plus arm's wins minus its
losses over the mini-match. At lag L, iteration k's arms stand on the centre
after max(0, k - L) updates and its update is applied, in iteration order, to
the newest centre: `spsa --overlap L` (docs/architecture/spsa-overlap-decision.md).

The objective is a model, not an engine: Elo(theta) = -sum k_i x_i^2 less a
coupling of neighbouring knobs, x_i the distance from the optimum in units of
an eighth of the knob's range, the weights log-normal and scaled so that the
start is `--start-elo` below the optimum. Each game is drawn from the Elo
difference of the two arms at a fixed draw share. It compares launch rules on
equal terms: every rule sees the same surface, the same signs and the same
random numbers behind its games. It forecasts no tune.

The knobs are a tune's own, from `--run-record`, or a generated surface.
Standard library only.
"""

from __future__ import annotations

import argparse
import json
import math
import random
import statistics
from multiprocessing import Pool

ALPHA = 0.601
GAMMA = 0.102


def round_half_away(value: float) -> int:
    return math.ceil(value - 0.5) if value < 0 else math.floor(value + 0.5)


def make_knobs(count, iterations, r_end, rng, run_record):
    """Knobs as (min, max, c0, a0, initial): a tune's own, with its c_end kept
    and its schedule derived again for this horizon, or a generated surface
    whose first perturbation is an eighth of the range."""
    ends = []
    if run_record:
        with open(run_record, "r", encoding="utf-8") as handle:
            workflow = json.load(handle)["workflow"]
        initial = {
            bound["parameter"]["name"]: bound["parameter"]["initial"]
            for bound in workflow["bound_tune"]["parameters"]
        }
        source = workflow["schedule"]["knobs"]
        for knob in source[:count] if count else source:
            ends.append((knob["min"], knob["max"], knob["c_end"], float(initial[knob["name"]])))
    else:
        for _ in range(count):
            span = 10 ** rng.uniform(1.2, 4.5)
            low = round(rng.uniform(-0.5, 0.5) * span)
            high = low + max(8, round(span))
            c_end = (high - low) / 8.0 * iterations**-GAMMA
            ends.append((low, high, c_end, float(round((low + high) / 2))))
    c_scale = iterations**GAMMA
    a_scale = (0.1 * iterations + iterations) ** ALPHA
    return [
        (low, high, c_end * c_scale, r_end * c_end * c_end * a_scale, initial)
        for low, high, c_end, initial in ends
    ]


def make_objective(knobs, rng, start_elo, coupling):
    weights = [math.exp(rng.gauss(0.0, 1.0)) for _ in knobs]
    offsets = [rng.gauss(0.0, 1.0) for _ in knobs]
    scale = start_elo / sum(w * o * o for w, o in zip(weights, offsets))
    weights = [w * scale for w in weights]
    optimum = []
    units = []
    for (low, high, _c0, _a0, initial), offset in zip(knobs, offsets):
        unit = (high - low) / 8.0
        margin = 0.05 * (high - low)
        optimum.append(min(max(initial + offset * unit, low + margin), high - margin))
        units.append(unit)
    return weights, optimum, units, coupling


def elo(theta, objective) -> float:
    weights, optimum, units, coupling = objective
    x = [(t - o) / u for t, o, u in zip(theta, optimum, units)]
    total = -sum(w * xi * xi for w, xi in zip(weights, x))
    if coupling:
        for i in range(len(x) - 1):
            total -= 2.0 * coupling * math.sqrt(weights[i] * weights[i + 1]) * x[i] * x[i + 1]
    return total


def run(job):
    (seed, label, knob_count, run_record, iterations, games, lag, r_end, draw_share, start_elo, coupling) = job
    surface_rng = random.Random(seed * 7919 + 1)
    knobs = make_knobs(knob_count, iterations, r_end, surface_rng, run_record)
    objective = make_objective(knobs, surface_rng, start_elo, coupling)
    sign_rng = random.Random(seed * 104729 + 2)
    game_rng = random.Random(seed * 1299709 + 3)
    n = len(knobs)
    big_a = 0.1 * iterations
    lows = [knob[0] for knob in knobs]
    highs = [knob[1] for knob in knobs]
    c0s = [knob[2] for knob in knobs]
    a0s = [knob[3] for knob in knobs]
    start = [knob[4] for knob in knobs]
    # The newest lag + 1 centres, oldest first.
    recent = [start]
    half_draw = draw_share / 2.0
    for k in range(iterations):
        step = k + 1.0
        c_factor = 1.0 / step**GAMMA
        a_factor = 1.0 / (big_a + step) ** ALPHA
        signs = [1 if sign_rng.getrandbits(1) else -1 for _ in range(n)]
        base = recent[max(0, len(recent) - 1 - lag)]
        plus = [0] * n
        minus = [0] * n
        for i in range(n):
            offset = c0s[i] * c_factor * signs[i]
            plus[i] = round_half_away(min(max(base[i] + offset, lows[i]), highs[i]))
            minus[i] = round_half_away(min(max(base[i] - offset, lows[i]), highs[i]))
        difference = elo(plus, objective) - elo(minus, objective)
        expected = 1.0 / (1.0 + 10.0 ** (-difference / 400.0))
        win = max(0.0, min(1.0 - draw_share, expected - half_draw))
        score = 0
        for _ in range(games):
            draw = game_rng.random()
            if draw < win:
                score += 1
            elif draw >= win + draw_share:
                score -= 1
        newest = recent[-1]
        updated = [0.0] * n
        for i in range(n):
            c = c0s[i] * c_factor
            r = a0s[i] * a_factor / (c * c)
            updated[i] = min(max(newest[i] + c * r * score * signs[i], lows[i]), highs[i])
        recent.append(updated)
        if len(recent) > lag + 1:
            recent.pop(0)
    final = recent[-1]
    return (label, seed, -elo(start, objective), -elo(final, objective))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--seeds", type=int, default=64)
    parser.add_argument("--iterations", type=int, default=6000)
    parser.add_argument("--games", type=int, default=30, help="games per iteration")
    parser.add_argument("--knobs", type=int, default=80, help="generated knobs; with --run-record, its first N (0: all)")
    parser.add_argument("--run-record", help="take the knobs from this tune's run-record.json")
    parser.add_argument("--r-end", type=float, default=0.00155)
    parser.add_argument("--gain-scale", type=float, default=1.0, help="multiply r_end, to find where a lag starts to matter")
    parser.add_argument("--draw-share", type=float, default=0.48)
    parser.add_argument("--start-elo", type=float, default=50.0)
    parser.add_argument("--coupling", type=float, default=0.0)
    parser.add_argument("--lags", default="0,1,2,4")
    parser.add_argument("--pair-lags", default="", help="also two-game iterations over the same games, at these lags")
    parser.add_argument("--processes", type=int, default=8)
    options = parser.parse_args()

    r_end = options.r_end * options.gain_scale
    jobs = []
    for seed in range(1, options.seeds + 1):
        for lag in [int(value) for value in options.lags.split(",") if value]:
            jobs.append((seed, f"{options.games} games, lag {lag}", options.knobs, options.run_record,
                         options.iterations, options.games, lag, r_end, options.draw_share,
                         options.start_elo, options.coupling))
        for lag in [int(value) for value in options.pair_lags.split(",") if value]:
            jobs.append((seed, f"2 games, lag {lag}", options.knobs, options.run_record,
                         options.iterations * options.games // 2, 2, lag, r_end, options.draw_share,
                         options.start_elo, options.coupling))
    with Pool(options.processes) as pool:
        results = pool.map(run, jobs, chunksize=1)

    by_rule: dict[str, dict[int, tuple[float, float]]] = {}
    for label, seed, start, final in results:
        by_rule.setdefault(label, {})[seed] = (start, final)
    reference = next(iter(by_rule))
    surface = f"the knobs of {options.run_record}" if options.run_record else f"{options.knobs} generated knobs"
    print(
        f"{surface}; {options.iterations} iterations of {options.games} games; r_end {options.r_end} x "
        f"{options.gain_scale}; draw share {options.draw_share}; coupling {options.coupling}; {options.seeds} seeds"
    )
    print("Elo below the optimum; the paired column is each seed's end less the first row's")
    print(f"{'rule':20s} {'start':>7s} {'end':>8s} {'sd':>6s} {'paired':>9s} {'se':>7s} {'worst':>7s}")
    for label, runs in by_rule.items():
        seeds = sorted(runs)
        ends = [runs[seed][1] for seed in seeds]
        paired = [runs[seed][1] - by_rule[reference][seed][1] for seed in seeds]
        se = statistics.stdev(paired) / math.sqrt(len(paired)) if len(paired) > 1 else 0.0
        print(
            f"{label:20s} {statistics.mean(runs[seed][0] for seed in seeds):7.2f} {statistics.mean(ends):8.3f} "
            f"{statistics.stdev(ends) if len(ends) > 1 else 0.0:6.3f} {statistics.mean(paired):+9.4f} {se:7.4f} {max(paired):+7.3f}"
        )


if __name__ == "__main__":
    main()
