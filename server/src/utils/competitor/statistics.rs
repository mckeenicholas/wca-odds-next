use std::f32::consts::PI;

// Max skew for a skew-normal distribution derived from Azzalini's skew-normal distribution properties.
const MAX_SKEW_LIMIT: f32 = 0.99527;

/// Weighted statistics result with named fields for clarity.
#[derive(Debug, Clone, Copy, Default)]
pub struct WeightedStats {
    pub mean: f32,
    pub variance: f32,
    pub stdev: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct SkewNormParams {
    /// Skewness parameter (alpha) - controls the asymmetry
    pub alpha: f32,
    /// Scale/shape parameter (omega) - controls the spread
    pub omega: f32,
    /// Location parameter (xi) - controls the center
    pub xi: f32,
}

pub fn calc_weighted_stats(data: &[(i32, f32)]) -> WeightedStats {
    let as_f32: Vec<(f32, f32)> = data.iter().map(|&(v, w)| (v as f32, w)).collect();
    calc_weighted_stats_f32(&as_f32)
}

pub fn calc_weighted_stats_f32(data: &[(f32, f32)]) -> WeightedStats {
    if data.is_empty() {
        return WeightedStats::default();
    }

    let (total_weight, weighted_sum, sum_w_sq) = data
        .iter()
        .fold((0.0f32, 0.0f32, 0.0f32), |(tw, ws, wsq), &(val, w)| {
            (tw + w, ws + (val * w), wsq + w.powi(2))
        });

    if total_weight <= 0.0 {
        return WeightedStats::default();
    }

    let mean = weighted_sum / total_weight;

    let weighted_sq_diff: f32 = data.iter().map(|&(val, w)| w * (val - mean).powi(2)).sum();

    let variance = if data.len() > 1 {
        let effective_n = total_weight.powi(2) / sum_w_sq;
        if effective_n > 1.001 {
            weighted_sq_diff / (total_weight * (effective_n - 1.0) / effective_n)
        } else {
            0.0
        }
    } else {
        0.0
    };

    WeightedStats {
        mean,
        variance,
        stdev: variance.sqrt(),
    }
}

/// Fit a skew-normal distribution to weighted data using method of moments.
///
/// `data` is `(value, weight)`. Values may be in any continuous space; the
/// log-space fit used for solve times goes through [`fit_weighted_log_skewnorm`].
pub fn fit_weighted_skewnorm_f32(data: &[(f32, f32)]) -> SkewNormParams {
    let stats = calc_weighted_stats_f32(data);
    if stats.stdev == 0.0 {
        // Degenerate input: every solve is identical. `omega` must be 0.0 so the
        // distribution collapses to a point. Returning 1.0 here would be harmless
        // in raw centiseconds but catastrophic in log space, where it becomes a
        // spread of e^±1 (roughly 0.37x to 2.7x).
        return SkewNormParams {
            alpha: 0.0,
            omega: 0.0,
            xi: stats.mean,
        };
    }

    let (total_weight, sum_cubed) = data.iter().fold((0.0f32, 0.0f32), |(tw, sc), &(val, w)| {
        let diff = (val - stats.mean) / stats.stdev;
        (tw + w, sc + w * diff.powi(3))
    });

    let weighted_skewness = if total_weight > 0.0 {
        sum_cubed / total_weight
    } else {
        0.0
    };

    // Constants for skew normal approximation
    let bounded_skew = weighted_skewness.clamp(-MAX_SKEW_LIMIT, MAX_SKEW_LIMIT);
    let abs_skew = bounded_skew.abs().powf(2.0 / 3.0);

    let delta_term = (PI / 2.0) * abs_skew / (abs_skew + ((4.0 - PI) / 2.0).powf(2.0 / 3.0));

    let delta = bounded_skew.signum() * delta_term.sqrt().clamp(-MAX_SKEW_LIMIT, MAX_SKEW_LIMIT);
    let alpha = delta / (1.0 - delta.powi(2)).sqrt();
    let omega = (stats.variance / (1.0 - 2.0 * delta.powi(2) / PI)).sqrt();
    let xi = stats.mean - omega * delta * (2.0 / PI).sqrt();

    SkewNormParams { alpha, omega, xi }
}

/// Fit a skew-normal distribution to the natural log of weighted solve times.
///
/// Fitting in log space is what keeps the model physically plausible:
///
/// * **Positive support by construction.** A skew-normal fitted to raw
///   centiseconds has support on all of ℝ, so a wide spread (bimodal BLD data,
///   for example) puts real probability mass below zero. Those samples had to be
///   clamped, and clamping to `1` produced 0.01-second solves that won rounds.
///   Exponentiating makes negative times unrepresentable.
/// * **Heavier right tail.** Real solve times have a slow tail that a raw-scale
///   skew-normal badly underestimates; on held-out solves this is worth ~49 nats
///   per observation.
///
/// Non-positive values are ignored: they carry no information about the
/// distribution of successful solves, and `ln` is undefined for them.
pub fn fit_weighted_log_skewnorm(data: &[(i32, f32)]) -> SkewNormParams {
    let log_data: Vec<(f32, f32)> = data
        .iter()
        .filter(|&&(val, _)| val > 0)
        .map(|&(val, w)| ((val as f32).ln(), w))
        .collect();

    fit_weighted_skewnorm_f32(&log_data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calc_weighted_stats_empty() {
        let stats = calc_weighted_stats(&[]);
        assert_eq!(stats.mean, 0.0);
        assert_eq!(stats.variance, 0.0);
        assert_eq!(stats.stdev, 0.0);

        let zero_weight_stats = calc_weighted_stats(&[(100, 0.0), (200, 0.0)]);
        assert_eq!(zero_weight_stats.mean, 0.0);
        assert_eq!(zero_weight_stats.variance, 0.0);
        assert_eq!(zero_weight_stats.stdev, 0.0);
    }

    #[test]
    fn test_calc_weighted_stats_single() {
        let stats = calc_weighted_stats(&[(1500, 1.0)]);
        assert_eq!(stats.mean, 1500.0);
        assert_eq!(stats.variance, 0.0);
        assert_eq!(stats.stdev, 0.0);
    }

    #[test]
    fn test_calc_weighted_stats_uniform() {
        let data = vec![(100, 1.0), (200, 1.0), (300, 1.0)];
        let stats = calc_weighted_stats(&data);
        assert!((stats.mean - 200.0).abs() < 1e-4);
        // Sample variance for [100, 200, 300] = (( -100)^2 + 0^2 + 100^2 ) / 2 = 20000 / 2 = 10000
        assert!((stats.variance - 10000.0).abs() < 1e-3);
        assert!((stats.stdev - 100.0).abs() < 1e-4);
    }

    #[test]
    fn test_calc_weighted_stats_weighted() {
        // Double weight on 100: mean = (100*2 + 200*1) / 3 = 400 / 3 = 133.333
        let data = vec![(100, 2.0), (200, 1.0)];
        let stats = calc_weighted_stats(&data);
        assert!((stats.mean - (400.0 / 3.0)).abs() < 1e-4);
        assert!(stats.variance > 0.0);
        assert!(stats.stdev > 0.0);
    }

    #[test]
    fn test_fit_weighted_skewnorm_zero_variance() {
        // omega must be 0.0, not 1.0: in log space omega = 1.0 would spread the
        // distribution by e^±1 (~0.37x to 2.7x) around a set of identical solves.
        let data = vec![(1000.0, 1.0), (1000.0, 1.0)];
        let params = fit_weighted_skewnorm_f32(&data);
        assert_eq!(params.alpha, 0.0);
        assert_eq!(params.omega, 0.0);
        assert_eq!(params.xi, 1000.0);
    }

    #[test]
    fn test_fit_weighted_skewnorm_symmetric() {
        // Symmetric data should have alpha ~ 0
        let data = vec![
            (800.0, 1.0),
            (900.0, 2.0),
            (1000.0, 4.0),
            (1100.0, 2.0),
            (1200.0, 1.0),
        ];
        let params = fit_weighted_skewnorm_f32(&data);
        assert!(params.alpha.abs() < 0.1);
        assert!((params.xi - 1000.0).abs() < 10.0);
        assert!(params.omega > 0.0);
    }

    #[test]
    fn test_fit_weighted_skewnorm_skewed() {
        // Right-skewed data (tail extends to the right)
        let data = vec![
            (800.0, 5.0),
            (850.0, 4.0),
            (900.0, 3.0),
            (1200.0, 1.0),
            (1600.0, 1.0),
        ];
        let params = fit_weighted_skewnorm_f32(&data);
        assert!(params.alpha > 0.0);
        assert!(!params.alpha.is_nan() && !params.alpha.is_infinite());
        assert!(!params.omega.is_nan() && !params.omega.is_infinite());
        assert!(!params.xi.is_nan() && !params.xi.is_infinite());
    }

    #[test]
    fn test_fit_weighted_log_skewnorm_ignores_non_positive() {
        // DNF (-1) and padding (0) values must not contribute to the log-space fit.
        let with_junk = vec![(1000, 1.0), (-1, 3.0), (0, 3.0), (1100, 1.0)];
        let clean = vec![(1000, 1.0), (1100, 1.0)];

        let a = fit_weighted_log_skewnorm(&with_junk);
        let b = fit_weighted_log_skewnorm(&clean);

        assert_eq!(a.xi, b.xi);
        assert_eq!(a.omega, b.omega);
        assert_eq!(a.alpha, b.alpha);
    }

    #[test]
    fn test_fit_weighted_log_skewnorm_is_log_space() {
        // xi must be the log-scale location, not the raw-scale one.
        let data = vec![(1000, 1.0), (1000, 1.0)];
        let params = fit_weighted_log_skewnorm(&data);

        assert!((params.xi - 1000f32.ln()).abs() < 1e-4);
        assert_eq!(params.omega, 0.0);
    }

    #[test]
    fn test_fit_weighted_log_skewnorm_wide_spread_stays_positive() {
        // Bimodal BLD-style data: a wide spread on the raw scale used to put
        // probability mass below zero. In log space every draw is positive.
        let data = vec![
            (2765, 1.0),
            (3078, 1.0),
            (3352, 1.0),
            (8481, 1.0),
            (9229, 1.0),
            (13842, 1.0),
        ];
        let params = fit_weighted_log_skewnorm(&data);

        // A draw is exp(xi + omega * z) for a standard normal-ish z; even four
        // standard deviations below the location stays comfortably positive.
        let four_sigma_low = params.xi - 4.0 * params.omega;
        assert!(
            four_sigma_low.exp() > 100.0,
            "4-sigma low draw {} should be a plausible time, not a clamped artifact",
            four_sigma_low.exp()
        );
    }
}
