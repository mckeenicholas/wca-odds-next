use super::statistics::{
    SkewNormParams, WeightedStats, {self},
};

/// Sampled solves are truncated at this multiple of the competitor's fastest
/// observed solve. See [`Competitor::calculate_stats_iter`].
const FASTEST_SOLVE_FLOOR_FACTOR: f32 = 0.7;

#[derive(Debug, Clone)]
pub struct DatedCompetitionResult {
    pub days_since: i32,
    pub results: Vec<i32>,
}

#[derive(Debug, Clone, Copy)]
pub struct CompetitorStats {
    /// Location parameter (xi) from the skew-normal fit, in **log** centiseconds.
    pub location: f32,
    /// Scale/shape parameter (omega) from the skew-normal fit, in **log** centiseconds.
    pub shape: f32,
    /// Rate of DNF results (0.0 to 1.0)
    pub dnf_rate: f32,
    /// Weighted arithmetic mean of non-DNF times, in centiseconds.
    ///
    /// This is the mean of the *observed* times and is reported to clients as
    /// `mean_no_dnf`. It is deliberately not the mean of the fitted log-skew-normal,
    /// which is higher because the log-space fit has a heavier right tail.
    pub mean: f32,
    /// Number of non-DNF results used in the calculation
    pub num_non_dnf_results: u32,
    /// Precalculated delta: alpha / sqrt(1 + alpha^2)
    pub delta: f32,
    /// Precalculated delta factor: sqrt(1 - delta^2)
    pub delta_factor: f32,
    /// Lower bound for sampled solves, in centiseconds. Samples below this are
    /// rejected rather than clamped, so no probability mass piles up at the bound.
    pub floor: f32,
    /// Pre-validated flag for NaN / Inf
    pub is_valid: bool,
}

impl CompetitorStats {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        location: f32,
        shape: f32,
        skew: f32,
        dnf_rate: f32,
        mean: f32,
        num_non_dnf_results: u32,
        floor: f32,
    ) -> Self {
        let is_valid = location.is_finite()
            && shape.is_finite()
            && skew.is_finite()
            && floor.is_finite()
            && floor >= 1.0;

        let delta = if is_valid {
            skew / (1.0 + skew.powi(2)).sqrt()
        } else {
            0.0
        };

        let delta_factor = if is_valid {
            (1.0 - delta.powi(2)).max(0.0).sqrt()
        } else {
            1.0
        };

        Self {
            location,
            shape,
            dnf_rate,
            mean,
            num_non_dnf_results,
            delta,
            delta_factor,
            floor: if is_valid { floor } else { 1.0 },
            is_valid,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Competitor {
    pub name: String,
    pub id: String,
    pub country_iso2: String,
    pub entered_results: Vec<i32>,
    pub stats: Option<CompetitorStats>,
}

impl Competitor {
    pub fn new(
        name: String,
        id: String,
        country_iso2: String,
        results: &[DatedCompetitionResult],
        halflife: f32,
    ) -> Self {
        let stats = Self::calculate_stats(results, halflife);
        Self::from_stats(name, id, country_iso2, stats)
    }

    pub fn from_stats(
        name: String,
        id: String,
        country_iso2: String,
        stats: Option<CompetitorStats>,
    ) -> Self {
        Self {
            name,
            id,
            country_iso2,
            entered_results: vec![],
            stats,
        }
    }

    pub fn calculate_stats_iter<'a, I>(results: I, halflife: f32) -> Option<CompetitorStats>
    where
        I: IntoIterator<Item = (i32, &'a [i32])>,
    {
        let decay_rate = std::f32::consts::LN_2 / halflife;
        let mut valid_times = Vec::new();
        let mut total_w = 0.0f32;
        let mut dnf_sum = 0.0f32;

        for (days_since, solves) in results {
            let weight = (-decay_rate * days_since as f32).exp();
            for &val in solves {
                total_w += weight;
                if val < 0 {
                    dnf_sum += weight;
                } else if val > 0 {
                    valid_times.push((val, weight));
                }
            }
        }

        if valid_times.is_empty() {
            return None;
        }

        let dnf_rate = if total_w > 0.0 {
            dnf_sum / total_w
        } else {
            0.0
        };

        let num_non_dnf_results = valid_times.len() as u32;
        let stats: WeightedStats = statistics::calc_weighted_stats(&valid_times);

        // Fit in log space. Outlier trimming is deliberately not applied: it was
        // tuned for the raw-scale fit, and on log scale it discards genuine slow
        // solves and measurably hurts calibration (held-out log-likelihood -34.9
        // with trimming vs -14.3 without).
        let params: SkewNormParams = statistics::fit_weighted_log_skewnorm(&valid_times);

        // Truncation bound: nobody simulates a solve meaningfully faster than the
        // fastest one they have actually recorded. 0.7 leaves room for genuine
        // improvement without letting the fit invent times the person has never
        // come close to. The bound sits near the 1st percentile of the fitted
        // distribution, so rejection sampling costs ~1% extra draws.
        let fastest = valid_times.iter().map(|&(val, _)| val).min().unwrap_or(1);
        let floor = (fastest as f32 * FASTEST_SOLVE_FLOOR_FACTOR).max(1.0);

        Some(CompetitorStats::new(
            params.xi,
            params.omega,
            params.alpha,
            dnf_rate,
            stats.mean,
            num_non_dnf_results,
            floor,
        ))
    }

    pub fn calculate_stats(
        results: &[DatedCompetitionResult],
        halflife: f32,
    ) -> Option<CompetitorStats> {
        Self::calculate_stats_iter(
            results.iter().map(|r| (r.days_since, r.results.as_slice())),
            halflife,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_competitor_empty_results() {
        let comp = Competitor::new(
            "Test Person".to_string(),
            "2020TEST01".to_string(),
            "US".to_string(),
            &[],
            30.0,
        );
        assert_eq!(comp.name, "Test Person");
        assert_eq!(comp.id, "2020TEST01");
        assert_eq!(comp.country_iso2, "US");
        assert!(comp.entered_results.is_empty());
        assert!(comp.stats.is_none());
    }

    #[test]
    fn test_competitor_all_dnf() {
        let results = vec![DatedCompetitionResult {
            days_since: 0,
            results: vec![-1, -1, -1],
        }];
        let comp = Competitor::new(
            "Test Person".to_string(),
            "2020TEST01".to_string(),
            "US".to_string(),
            &results,
            30.0,
        );
        assert!(comp.stats.is_none());
    }

    #[test]
    fn test_competitor_stats_calculation() {
        let results = vec![
            DatedCompetitionResult {
                days_since: 0,
                results: vec![1000, 1100, 900],
            },
            DatedCompetitionResult {
                days_since: 30,
                results: vec![1200, -1], // -1 is DNF
            },
        ];
        let comp = Competitor::new(
            "Test Person".to_string(),
            "2020TEST01".to_string(),
            "US".to_string(),
            &results,
            30.0, // halflife = 30 days
        );

        assert!(comp.stats.is_some());
        let stats = comp.stats.unwrap();

        // 4 non-DNF results
        assert_eq!(stats.num_non_dnf_results, 4);
        // DNF rate: at day 0, weights are 1.0 (total 3.0). At day 30, weights are 0.5 (total 1.0: 0.5 valid, 0.5 DNF).
        // Total weight = 3.0 + 1.0 = 4.0. DNF weight = 0.5. dnf_rate = 0.5 / 4.0 = 0.125
        assert!((stats.dnf_rate - 0.125).abs() < 1e-4);
        assert!(stats.mean > 0.0);
        assert!(!stats.location.is_nan());
        assert!(!stats.shape.is_nan());
        assert!(!stats.delta.is_nan());
        assert!(!stats.delta_factor.is_nan());
    }
}
