//! Maximum-likelihood ratings recomputed from the full standings, so the order
//! of the games does not matter. [`performance_rating`] rates one engine
//! against fixed opponents, and [`rating_error`] gives the error bars.

use std::collections::HashMap;

use crate::{ids::EngineId, standings::Standings};

/// Expected score of `ra` against `rb` under the logistic Elo model.
fn expected(ra: f64, rb: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf((rb - ra) / 400.0))
}

/// Performance rating: the rating whose expected score against these fixed
/// opponents equals the score achieved. `results` holds
/// `(opponent_rating, points, games)`. A score of 0% or 100% has no finite
/// solution and is capped 800 points beyond the weakest or strongest opponent.
#[must_use]
pub fn performance_rating(results: &[(f64, f64, u32)]) -> Option<f64> {
    let total_games: u32 = results.iter().map(|r| r.2).sum();
    if total_games == 0 {
        return None;
    }
    let total_points: f64 = results.iter().map(|r| r.1).sum();
    let played = || results.iter().filter(|r| r.2 > 0).map(|r| r.0);
    let min_opp = played().fold(f64::INFINITY, f64::min);
    let max_opp = played().fold(f64::NEG_INFINITY, f64::max);
    if total_points <= 0.0 {
        return Some(min_opp - 800.0);
    }
    if total_points >= f64::from(total_games) {
        return Some(max_opp + 800.0);
    }

    // The expected total rises strictly with the rating, so bisect.
    let expected_total = |r: f64| -> f64 {
        results
            .iter()
            .map(|&(opp, _, games)| f64::from(games) * expected(r, opp))
            .sum()
    };
    let mut lo = min_opp - 1000.0;
    let mut hi = max_opp + 1000.0;
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if expected_total(mid) < total_points {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(0.5 * (lo + hi))
}

/// Bayesian prior of [`ml_ratings`]: virtual draws each engine plays against
/// its own prior rating. They keep a few games from giving a capped rating, and
/// fade below the rating error after a few dozen games.
const PRIOR_WEIGHT: u32 = 6;

/// Joint maximum-likelihood ratings: each engine's [`performance_rating`]
/// against the others' current ratings, iterated until it settles. Games fix
/// only the differences, so the mean of the engines that played is held at the
/// mean of their priors. An engine without games keeps its prior.
#[must_use]
pub fn ml_ratings(standings: &Standings, priors: &[(EngineId, f64)]) -> HashMap<EngineId, f64> {
    let mut ratings: HashMap<EngineId, f64> = priors.iter().copied().collect();
    let played: Vec<EngineId> = priors
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| standings.standing(*id).games() > 0)
        .collect();
    if played.len() < 2 {
        return ratings;
    }
    let prior_mean: f64 = priors
        .iter()
        .filter(|(id, _)| played.contains(id))
        .map(|(_, r)| r)
        .sum::<f64>()
        / played.len() as f64;

    for _ in 0..200 {
        // Every rating is computed from the previous round's and damped by
        // half, so that the iteration converges.
        let mut next = ratings.clone();
        let mut max_change: f64 = 0.0;
        for &id in &played {
            let mut results: Vec<(f64, f64, u32)> = played
                .iter()
                .filter(|&&opp| opp != id)
                .map(|&opp| {
                    let h2h = standings.head_to_head(id, opp);
                    (ratings[&opp], h2h.points(), h2h.games())
                })
                .collect();
            // The virtual draws are against the prior: against the current
            // estimate they would drift with the iteration.
            let prior = priors
                .iter()
                .find(|(pid, _)| *pid == id)
                .map_or(1500.0, |(_, p)| *p);
            results.push((prior, f64::from(PRIOR_WEIGHT) * 0.5, PRIOR_WEIGHT));
            if let Some(perf) = performance_rating(&results) {
                let old = ratings[&id];
                let new = 0.5 * old + 0.5 * perf;
                max_change = max_change.max((new - old).abs());
                next.insert(id, new);
            }
        }
        let mean: f64 = played.iter().map(|id| next[id]).sum::<f64>() / played.len() as f64;
        for id in &played {
            *next.get_mut(id).unwrap() += prior_mean - mean;
        }
        ratings = next;
        if max_change < 0.01 {
            break;
        }
    }
    ratings
}

/// [`ml_ratings`] with anchors: only `updatable` engines move, and every other
/// one stays at its prior. The anchors fix the scale, so nothing is re-centred.
#[must_use]
pub fn ml_ratings_anchored(
    standings: &Standings,
    priors: &[(EngineId, f64)],
    updatable: &[EngineId],
) -> HashMap<EngineId, f64> {
    let mut ratings: HashMap<EngineId, f64> = priors.iter().copied().collect();
    let moving: Vec<EngineId> = priors
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| updatable.contains(id) && standings.standing(*id).games() > 0)
        .collect();
    if moving.is_empty() {
        return ratings;
    }
    let all: Vec<EngineId> = priors.iter().map(|(id, _)| *id).collect();

    for _ in 0..200 {
        let mut next = ratings.clone();
        let mut max_change: f64 = 0.0;
        for &id in &moving {
            let mut results: Vec<(f64, f64, u32)> = all
                .iter()
                .filter(|&&opp| opp != id)
                .map(|&opp| {
                    let h2h = standings.head_to_head(id, opp);
                    (ratings[&opp], h2h.points(), h2h.games())
                })
                .collect();
            let prior = priors
                .iter()
                .find(|(pid, _)| *pid == id)
                .map_or(1500.0, |(_, p)| *p);
            results.push((prior, f64::from(PRIOR_WEIGHT) * 0.5, PRIOR_WEIGHT));
            if let Some(perf) = performance_rating(&results) {
                let old = ratings[&id];
                let new = 0.5 * old + 0.5 * perf;
                max_change = max_change.max((new - old).abs());
                next.insert(id, new);
            }
        }
        ratings = next;
        if max_change < 0.01 {
            break;
        }
    }
    ratings
}

/// 95% half-width of a maximum-likelihood rating in Elo: `1.96 / sqrt(I)`, with
/// the Fisher information `I = Σ e(1 − e)(ln 10 / 400)²` over the games and `e`
/// the expected score. A draw counts like a decisive game, which overstates the
/// error when many are drawn. `None` without games.
#[must_use]
pub fn rating_error(
    standings: &Standings,
    ratings: &HashMap<EngineId, f64>,
    engine: EngineId,
) -> Option<f64> {
    const SCALE: f64 = std::f64::consts::LN_10 / 400.0;
    let r = *ratings.get(&engine)?;
    let mut information = 0.0f64;
    for (&opp, &opp_r) in ratings {
        if opp == engine {
            continue;
        }
        let games = standings.head_to_head(engine, opp).games();
        if games == 0 {
            continue;
        }
        let e = expected(r, opp_r);
        information += f64::from(games) * e * (1.0 - e) * SCALE * SCALE;
    }
    if information <= 0.0 {
        return None;
    }
    Some(1.96 / information.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{GameResult, Termination};
    use crate::standings::GameOutcome;

    const EPS: f64 = 1e-9;

    #[test]
    fn expected_is_symmetric_and_centered() {
        assert!((expected(1500.0, 1500.0) - 0.5).abs() < EPS);
        let ea = expected(1600.0, 1400.0);
        let eb = expected(1400.0, 1600.0);
        assert!((ea + eb - 1.0).abs() < EPS);
        assert!(ea > 0.5 && eb < 0.5);
    }

    #[test]
    fn performance_rating_matches_even_score() {
        let r = performance_rating(&[(1500.0, 2.0, 4)]).unwrap();
        assert!((r - 1500.0).abs() < 0.01, "got {r}");
    }

    #[test]
    fn performance_rating_beats_stronger_field() {
        // A 75% score is +190.8 Elo on the logistic curve.
        let r = performance_rating(&[(1500.0, 7.5, 10)]).unwrap();
        assert!((r - 1690.8).abs() < 1.0, "got {r}");
        // 25% is -190.8.
        let r = performance_rating(&[(1500.0, 2.5, 10)]).unwrap();
        assert!((r - 1309.2).abs() < 1.0, "got {r}");
    }

    #[test]
    fn performance_rating_caps_perfect_and_zero_scores() {
        assert_eq!(
            performance_rating(&[(1500.0, 4.0, 4), (1700.0, 2.0, 2)]),
            Some(2500.0)
        );
        assert_eq!(
            performance_rating(&[(1500.0, 0.0, 4), (1300.0, 0.0, 2)]),
            Some(500.0)
        );
        assert_eq!(performance_rating(&[]), None);
        assert_eq!(performance_rating(&[(1500.0, 0.0, 0)]), None);
    }

    #[test]
    fn performance_rating_weights_mixed_opposition() {
        let r = performance_rating(&[(1400.0, 1.0, 2), (1600.0, 1.0, 2)]).unwrap();
        assert!((r - 1500.0).abs() < 2.0, "got {r}");
    }

    fn game(w: EngineId, b: EngineId, result: GameResult) -> GameOutcome {
        GameOutcome {
            white: w,
            black: b,
            result,
            termination: Termination::Checkmate,
            white_nps: None,
            black_nps: None,
            white_depth: None,
            black_depth: None,
            white_move_ms: None,
            black_move_ms: None,
        }
    }

    #[test]
    fn ml_even_score_converges_ratings_and_keeps_anchor() {
        let a = EngineId::new();
        let b = EngineId::new();
        let mut s = Standings::with_engines(&[a, b]);
        s.record(game(a, b, GameResult::WhiteWin));
        s.record(game(b, a, GameResult::WhiteWin));
        // The prior draws keep two games from closing the whole gap.
        let r = ml_ratings(&s, &[(a, 1500.0), (b, 1700.0)]);
        assert!(r[&a] > 1500.0 && r[&a] < 1600.0, "a={}", r[&a]);
        assert!(r[&b] < 1700.0 && r[&b] > 1600.0, "b={}", r[&b]);
        assert!(((r[&a] + r[&b]) / 2.0 - 1600.0).abs() < 0.5);
    }

    #[test]
    fn ml_single_game_is_damped() {
        let a = EngineId::new();
        let b = EngineId::new();
        let mut s = Standings::with_engines(&[a, b]);
        s.record(game(a, b, GameResult::WhiteWin));
        // The prior draws keep one win from giving a capped split.
        let r = ml_ratings(&s, &[(a, 1500.0), (b, 1500.0)]);
        let diff = r[&a] - r[&b];
        assert!(diff > 10.0 && diff < 120.0, "diff={diff}");
    }

    #[test]
    fn ml_orders_by_strength_and_preserves_mean() {
        let a = EngineId::new();
        let b = EngineId::new();
        let c = EngineId::new();
        let mut s = Standings::with_engines(&[a, b, c]);
        for _ in 0..2 {
            s.record(game(a, b, GameResult::WhiteWin));
            s.record(game(a, c, GameResult::WhiteWin));
            s.record(game(b, c, GameResult::WhiteWin));
        }
        let priors = [(a, 1500.0), (b, 1500.0), (c, 1500.0)];
        let r = ml_ratings(&s, &priors);
        assert!(r[&a] > r[&b] && r[&b] > r[&c]);
        let mean = (r[&a] + r[&b] + r[&c]) / 3.0;
        assert!((mean - 1500.0).abs() < 1.0, "mean={mean}");
    }

    #[test]
    fn ml_75_percent_approaches_logistic_gap_with_volume() {
        let a = EngineId::new();
        let b = EngineId::new();
        // 75% over 10 games, damped by the prior draws.
        let mut small = Standings::with_engines(&[a, b]);
        for _ in 0..7 {
            small.record(game(a, b, GameResult::WhiteWin));
        }
        small.record(game(a, b, GameResult::Draw));
        small.record(game(b, a, GameResult::WhiteWin));
        small.record(game(b, a, GameResult::WhiteWin));
        let r = ml_ratings(&small, &[(a, 1500.0), (b, 1500.0)]);
        let small_diff = r[&a] - r[&b];
        assert!(
            small_diff > 90.0 && small_diff < 190.0,
            "small={small_diff}"
        );
        assert!(((r[&a] + r[&b]) / 2.0 - 1500.0).abs() < 0.5);

        // 75% over 400 games, close to the undamped gap of 190.8.
        let mut large = Standings::with_engines(&[a, b]);
        for _ in 0..280 {
            large.record(game(a, b, GameResult::WhiteWin));
        }
        for _ in 0..40 {
            large.record(game(a, b, GameResult::Draw));
        }
        for _ in 0..80 {
            large.record(game(b, a, GameResult::WhiteWin));
        }
        let r = ml_ratings(&large, &[(a, 1500.0), (b, 1500.0)]);
        let large_diff = r[&a] - r[&b];
        assert!((large_diff - 190.8).abs() < 8.0, "large={large_diff}");
        assert!(large_diff > small_diff);
    }

    #[test]
    fn ml_engine_without_games_keeps_prior() {
        let a = EngineId::new();
        let b = EngineId::new();
        let c = EngineId::new();
        let mut s = Standings::with_engines(&[a, b, c]);
        s.record(game(a, b, GameResult::Draw));
        let r = ml_ratings(&s, &[(a, 1500.0), (b, 1600.0), (c, 2400.0)]);
        assert!((r[&c] - 2400.0).abs() < EPS);
        // One draw against six prior draws moves a and b slightly together.
        assert!(r[&a] > 1500.0 && r[&b] < 1600.0 && r[&a] < r[&b]);
        assert!(((r[&a] + r[&b]) / 2.0 - 1550.0).abs() < 0.5);
    }

    #[test]
    fn anchored_ml_moves_only_the_updatable_engine() {
        let a = EngineId::new();
        let b = EngineId::new();
        let mut s = Standings::with_engines(&[a, b]);
        // a scores 80% against b.
        for _ in 0..8 {
            s.record(game(a, b, GameResult::WhiteWin));
        }
        s.record(game(b, a, GameResult::WhiteWin));
        s.record(game(b, a, GameResult::WhiteWin));
        let priors = [(a, 1500.0), (b, 1500.0)];
        let r = ml_ratings_anchored(&s, &priors, &[a]);
        assert!((r[&b] - 1500.0).abs() < EPS, "b={}", r[&b]);
        assert!(r[&a] > 1550.0 && r[&a] < 1500.0 + 260.0, "a={}", r[&a]);
    }

    #[test]
    fn rating_error_shrinks_with_more_games() {
        let a = EngineId::new();
        let b = EngineId::new();
        let mut few = Standings::with_engines(&[a, b]);
        let mut many = Standings::with_engines(&[a, b]);
        for i in 0..40 {
            let g = game(a, b, GameResult::Draw);
            if i < 10 {
                few.record(g);
            }
            many.record(g);
        }
        let ratings: HashMap<EngineId, f64> = [(a, 1500.0), (b, 1500.0)].into();
        let e_few = rating_error(&few, &ratings, a).unwrap();
        let e_many = rating_error(&many, &ratings, a).unwrap();
        // Four times the games halve the standard error.
        assert!((e_few / e_many - 2.0).abs() < 0.01, "{e_few} vs {e_many}");
        // Ten games between equals: a standard error of 110 Elo, ±215 at 95%.
        assert!((e_few - 215.3).abs() < 1.0, "got {e_few}");
    }

    #[test]
    fn rating_error_none_without_games() {
        let a = EngineId::new();
        let b = EngineId::new();
        let s = Standings::with_engines(&[a, b]);
        let ratings: HashMap<EngineId, f64> = [(a, 1500.0), (b, 1500.0)].into();
        assert_eq!(rating_error(&s, &ratings, a), None);
        assert_eq!(rating_error(&s, &ratings, EngineId::new()), None);
    }
}
