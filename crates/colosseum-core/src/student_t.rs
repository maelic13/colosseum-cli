//! Student's t distribution: its distribution function and its quantile,
//! for any positive degrees of freedom, whole or not (Welch's are not).
//!
//! The distribution function is the regularized incomplete beta function,
//! evaluated by its continued fraction; the quantile inverts it by bisection
//! to the last representable digit, so no table of quantiles is needed.

/// The natural logarithm of the gamma function for `x > 0` (Lanczos, g = 7,
/// nine terms; relative error below 1e-15 on the range used here).
fn ln_gamma(x: f64) -> f64 {
    const COEFFICIENTS: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if x < 0.5 {
        // Reflection: Γ(x)Γ(1 − x) = π / sin(πx).
        return (std::f64::consts::PI / (std::f64::consts::PI * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut sum = COEFFICIENTS[0];
    for (index, coefficient) in COEFFICIENTS.iter().enumerate().skip(1) {
        sum += coefficient / (x + index as f64);
    }
    let t = x + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
}

/// The continued fraction of the incomplete beta function (modified Lentz).
fn beta_fraction(a: f64, b: f64, x: f64) -> f64 {
    const TINY: f64 = 1e-300;
    let (qab, qap, qam) = (a + b, a + 1.0, a - 1.0);
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < TINY {
        d = TINY;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=500 {
        let m = f64::from(m);
        let m2 = 2.0 * m;
        let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        h *= d * c;
        let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        let step = d * c;
        h *= step;
        if (step - 1.0).abs() < 1e-16 {
            break;
        }
    }
    h
}

/// The regularized incomplete beta function `I_x(a, b)`.
fn incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let front =
        (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        front * beta_fraction(a, b, x) / a
    } else {
        1.0 - front * beta_fraction(b, a, 1.0 - x) / b
    }
}

/// `P(T ≤ t)` for Student's t with `degrees_of_freedom > 0`; `None` for
/// degrees of freedom that are not positive and finite, or a `t` that is
/// not a number.
#[must_use]
pub fn student_t_cdf(t: f64, degrees_of_freedom: f64) -> Option<f64> {
    if !(degrees_of_freedom.is_finite() && degrees_of_freedom > 0.0) || t.is_nan() {
        return None;
    }
    let tail = 0.5
        * incomplete_beta(
            0.5 * degrees_of_freedom,
            0.5,
            degrees_of_freedom / (degrees_of_freedom + t * t),
        );
    Some(if t >= 0.0 { 1.0 - tail } else { tail })
}

/// The `probability` quantile of Student's t with `degrees_of_freedom > 0`:
/// the `t` with `P(T ≤ t) = probability`; `None` outside `0 < p < 1` or for
/// degrees of freedom that are not positive and finite.
#[must_use]
pub fn student_t_quantile(probability: f64, degrees_of_freedom: f64) -> Option<f64> {
    if !(probability > 0.0 && probability < 1.0) {
        return None;
    }
    if !(degrees_of_freedom.is_finite() && degrees_of_freedom > 0.0) {
        return None;
    }
    if probability < 0.5 {
        return student_t_quantile(1.0 - probability, degrees_of_freedom).map(|t| -t);
    }
    if probability == 0.5 {
        return Some(0.0);
    }
    let mut high = 1.0;
    while student_t_cdf(high, degrees_of_freedom)? < probability {
        high *= 2.0;
        if !high.is_finite() {
            return None;
        }
    }
    let mut low = 0.0;
    for _ in 0..200 {
        let middle = 0.5 * (low + high);
        if middle <= low || middle >= high {
            break;
        }
        if student_t_cdf(middle, degrees_of_freedom)? < probability {
            low = middle;
        } else {
            high = middle;
        }
    }
    Some(0.5 * (low + high))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two-sided 95% quantiles: published values for small degrees of freedom,
    /// and for 1000 the Cornish–Fisher expansion to its fifth term.
    #[test]
    fn quantiles_match_published_values() {
        for (df, expected) in [
            (1.0, 12.706_204_736_174_7),
            (2.0, 4.302_652_729_749_464),
            (3.0, 3.182_446_305_284_263),
            (6.0, 2.446_911_851_144_969),
            (10.0, 2.228_138_851_986_274),
            (30.0, 2.042_272_456_301_238),
            (1000.0, 1.962_339_080_826_408),
        ] {
            let got = student_t_quantile(0.975, df).unwrap();
            assert!(
                (got - expected).abs() < 1e-9,
                "df {df}: {got} against {expected}"
            );
            let lower = student_t_quantile(0.025, df).unwrap();
            assert!((lower + expected).abs() < 1e-9);
        }
    }

    #[test]
    fn fractional_degrees_of_freedom_invert_the_distribution_function() {
        for df in [0.7, 2.5, 5.3, 17.9] {
            for p in [0.6, 0.9, 0.975, 0.995] {
                let t = student_t_quantile(p, df).unwrap();
                assert!((student_t_cdf(t, df).unwrap() - p).abs() < 1e-12);
            }
        }
        // Between its whole neighbours.
        let between = student_t_quantile(0.975, 2.5).unwrap();
        assert!(between < 4.302_652_73 && between > 3.182_446_3);
    }

    #[test]
    fn the_domain_is_refused_outside_it() {
        assert_eq!(student_t_quantile(0.0, 5.0), None);
        assert_eq!(student_t_quantile(1.0, 5.0), None);
        assert_eq!(student_t_quantile(0.9, 0.0), None);
        assert_eq!(student_t_quantile(0.9, f64::NAN), None);
        assert_eq!(student_t_quantile(0.5, 3.0), Some(0.0));
    }
}
