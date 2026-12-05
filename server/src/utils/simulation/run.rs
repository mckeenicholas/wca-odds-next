use rand::{prelude::*, rngs::SmallRng};
use rand_distr::{Distribution, Normal};

use super::results::SimulationResult;
use crate::utils::{
    charts::{HistogramAccumulator, HistogramData, RankAccumulator},
    competitor::{Competitor, CompetitorStats},
    wca::{DNF_VALUE, EventType, calculate_average},
};

const HIST_INCLUDE_THRESHOLD: f64 = 0.0001;

/// Maximum rejection-sampling attempts before falling back to the floor.
///
/// The truncation bound sits near the 1st percentile of the fitted distribution,
/// so the per-attempt rejection rate is around 1% and this limit is never
/// reached in practice. It exists only so a degenerate distribution whose mass
/// lies entirely below the floor cannot spin forever.
const MAX_FLOOR_ATTEMPTS: usize = 64;

struct CompetitorAccumulator {
    hist_single: Option<HistogramAccumulator>,
    hist_average: Option<HistogramAccumulator>,
    ranks: RankAccumulator,
}

impl CompetitorAccumulator {
    fn new(num_competitors: usize, record_histograms: bool) -> Self {
        Self {
            hist_single: if record_histograms {
                Some(HistogramAccumulator::new())
            } else {
                None
            },
            hist_average: if record_histograms {
                Some(HistogramAccumulator::new())
            } else {
                None
            },
            ranks: RankAccumulator::new(num_competitors),
        }
    }

    fn record_single(&mut self, solve: i32, is_fmc: bool) {
        if let Some(hist) = &mut self.hist_single {
            let hist_value = Self::truncate_for_histogram(solve, is_fmc);
            hist.record(hist_value);
        }
    }

    fn record_average(&mut self, solve: i32, is_fmc: bool) {
        if let Some(hist) = &mut self.hist_average {
            let hist_value = Self::truncate_for_histogram(solve, is_fmc);
            hist.record(hist_value);
        }
    }

    fn add_rank(&mut self, rank: usize) {
        self.ranks.record_rank(rank);
    }

    fn finalize(self, simulation_count: u32, event_type: EventType) -> SimulationResult {
        let single_scale = 100 / event_type.num_solves() as i32;

        SimulationResult::new(
            self.ranks.into_rank_stats(simulation_count),
            self.hist_single.map_or_else(HistogramData::default, |h| {
                h.into_histogram_data(simulation_count, single_scale, HIST_INCLUDE_THRESHOLD)
            }),
            self.hist_average.map_or_else(HistogramData::default, |h| {
                h.into_histogram_data(simulation_count, 100, HIST_INCLUDE_THRESHOLD)
            }),
        )
    }

    fn truncate_for_histogram(input: i32, is_fmc: bool) -> i32 {
        if is_fmc { input } else { (input / 10) * 10 }
    }
}

/// Draw one solve from the competitor's fitted log-skew-normal distribution.
///
/// The parameters live in log space, so exponentiating makes the result positive
/// by construction. Samples below `stats.floor` are rejected and redrawn rather
/// than clamped: clamping would pile probability mass onto the bound, and the
/// previous clamp to `1` centisecond is what let impossible 0.01s solves win
/// rounds outright.
fn sample_log_skewnorm(stats: &CompetitorStats, rng: &mut SmallRng, normal: Normal<f32>) -> f32 {
    for _ in 0..MAX_FLOOR_ATTEMPTS {
        let u0 = normal.sample(rng);
        let v = normal.sample(rng);

        let u1 = stats.delta.mul_add(u0, stats.delta_factor * v);
        let z = if u0 >= 0.0 { u1 } else { -u1 };

        let value = z.mul_add(stats.shape, stats.location).exp();
        if value >= stats.floor {
            return value;
        }
    }

    stats.floor
}

fn generate_skewnorm_value(
    stats: &CompetitorStats,
    rng: &mut SmallRng,
    normal: Normal<f32>,
    include_dnf: bool,
) -> i32 {
    if !stats.is_valid {
        return DNF_VALUE;
    }

    if include_dnf && stats.dnf_rate > 0.0 && rng.random::<f32>() < stats.dnf_rate {
        return DNF_VALUE;
    }

    let result = sample_log_skewnorm(stats, rng, normal);
    (result as i32).max(1)
}

#[derive(Clone, Copy)]
struct RoundSettings {
    event_type: EventType,
    num_solves: usize,
    is_fmc: bool,
    include_dnf: bool,
}

#[derive(Clone, Copy)]
struct PreparedCompetitor {
    stats: Option<CompetitorStats>,
    manual_results: [i32; 5],
}

impl PreparedCompetitor {
    pub fn from_competitor(c: &Competitor) -> Self {
        let mut manual_results = [0; 5];

        for (slot, &res) in manual_results.iter_mut().zip(&c.entered_results) {
            if res != 0 {
                *slot = if res < 0 { DNF_VALUE } else { res };
            }
        }

        Self {
            stats: c.stats,
            manual_results,
        }
    }
}

fn simulate_round(
    competitor: &PreparedCompetitor,
    settings: RoundSettings,
    rng: &mut SmallRng,
    normal: Normal<f32>,
    acc: &mut CompetitorAccumulator,
) -> (i32, i32) {
    let mut solves = [DNF_VALUE; 5];

    for (i, solve_slot) in solves.iter_mut().take(settings.num_solves).enumerate() {
        let manual_time = competitor.manual_results[i];
        if manual_time != 0 {
            *solve_slot = manual_time;
            continue;
        }

        let Some(stats) = &competitor.stats else {
            continue;
        };

        let val = generate_skewnorm_value(stats, rng, normal, settings.include_dnf);
        let solve = if settings.is_fmc { val * 100 } else { val };
        *solve_slot = solve;

        if val < DNF_VALUE {
            acc.record_single(solve, settings.is_fmc);
        }
    }

    calculate_average(&solves, settings.event_type)
}

/// Encapsulates a competitor's round result (average and best single) bit-packed into a `u64`.
///
/// High 32 bits: `average` (primary ranking criterion)
/// Low 32 bits: `best` single (tie-breaker criterion)
///
/// Because all official WCA results and `DNF_VALUE` are non-negative integers fitting in `u32`,
/// the natural ordering of `u64` matches official WCA tie-break rules with zero branching overhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
struct CompetitorScore(u64);

impl CompetitorScore {
    #[inline(always)]
    fn new(average: i32, best: i32) -> Self {
        Self((u64::from(average.cast_unsigned()) << 32) | u64::from(best.cast_unsigned()))
    }
}

#[derive(Debug, Clone, Copy)]
struct RoundEntry {
    score: CompetitorScore,
    idx: usize,
}

pub fn run_simulations(
    competitors: &[Competitor],
    event_type: EventType,
    include_dnf: bool,
    simulation_count: u32,
    record_histograms: bool,
) -> Vec<SimulationResult> {
    let num_competitors = competitors.len();
    let mut rng = SmallRng::from_rng(&mut rand::rng());
    let normal = Normal::new(0.0f32, 1.0f32).expect("Failed to init normal dist");
    let settings = RoundSettings {
        event_type,
        num_solves: event_type.num_solves(),
        is_fmc: event_type.is_fmc(),
        include_dnf,
    };

    let prepared: Vec<PreparedCompetitor> = competitors
        .iter()
        .map(PreparedCompetitor::from_competitor)
        .collect();

    let mut accumulators: Vec<CompetitorAccumulator> = (0..num_competitors)
        .map(|_| CompetitorAccumulator::new(num_competitors, record_histograms))
        .collect();
    let mut round_results = Vec::with_capacity(num_competitors);

    for _ in 0..simulation_count {
        round_results.clear();

        for (idx, (comp, acc)) in prepared.iter().zip(&mut accumulators).enumerate() {
            let (avg, best) = simulate_round(comp, settings, &mut rng, normal, acc);

            if avg != DNF_VALUE {
                acc.record_average(avg, settings.is_fmc);
            }

            round_results.push(RoundEntry {
                score: CompetitorScore::new(avg, best),
                idx,
            });
        }

        round_results.sort_unstable_by_key(|entry| entry.score);

        // Track running rank to handle tied scores correctly
        if let Some(first) = round_results.first() {
            let mut current_rank = 0;
            let mut prev_score = first.score;
            for (i, entry) in round_results.iter().enumerate() {
                if entry.score != prev_score {
                    current_rank = i;
                    prev_score = entry.score;
                }
                accumulators[entry.idx].add_rank(current_rank);
            }
        }
    }

    accumulators
        .into_iter()
        .map(|acc| acc.finalize(simulation_count, event_type))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::competitor::DatedCompetitionResult;

    #[test]
    fn test_simulation_tie_ranking() {
        // Create competitors with specific entered_results to test tie-breaker scenarios.
        // We will run simulations with 1 count, so results are exact and deterministic.

        // Competitor A: Ao5 solves = [1000, 1000, 1000, 1000, 1000] -> Avg = 1000, Best = 1000
        let comp_a = Competitor {
            name: "A".to_string(),
            id: "2026A".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![1000, 1000, 1000, 1000, 1000],
            stats: None,
        };

        // Competitor B: Ao5 solves = [900, 1000, 1000, 1000, 1100] -> Avg = 1000, Best = 900
        // (Ao5 drops 900 and 1100, leaving 1000, 1000, 1000 -> avg = 1000, best = 900)
        let comp_b = Competitor {
            name: "B".to_string(),
            id: "2026B".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![900, 1000, 1000, 1000, 1100],
            stats: None,
        };

        // Competitor C: Ao5 solves = [950, 1050, 1050, 1050, 1150] -> Avg = 1050, Best = 950
        let comp_c = Competitor {
            name: "C".to_string(),
            id: "2026C".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![950, 1050, 1050, 1050, 1150],
            stats: None,
        };

        // Competitor D: Ao5 solves = [900, 1000, 1000, 1000, 1100] -> Avg = 1000, Best = 900 (Identical to B)
        let comp_d = Competitor {
            name: "D".to_string(),
            id: "2026D".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![900, 1000, 1000, 1000, 1100],
            stats: None,
        };

        let competitors = vec![comp_a, comp_b, comp_c, comp_d];
        let event_type = EventType::Ao5;

        // Run 1 simulation
        let results = run_simulations(&competitors, event_type, false, 1, true);

        // Under WCA tie-breaker rules:
        // - B and D have Avg = 1000, Best = 900
        // - A has Avg = 1000, Best = 1000
        // - C has Avg = 1050, Best = 950
        // Expected ordering:
        // Rank 0: B and D (tied, since their averages are 1000 and bests are 900)
        // Rank 2: A (Avg = 1000, but Best = 1000 which is worse than 900)
        // Rank 3: C (Avg = 1050, which is worse than 1000)
        //
        // Let's verify the ranks recorded (probabilities[0] should correspond to rank 0, probabilities[2] to rank 2, etc.)

        // Competitor B (index 1) and D (index 3) should have rank 0 (100% win probability)
        assert_eq!(results[1].win_probability(), 1.0);
        assert_eq!(results[3].win_probability(), 1.0);

        // Competitor A (index 0) should have rank 2 (100% probability for rank 2, i.e., third place 0-indexed rank 2)
        assert_eq!(results[0].rank_stats().as_slice()[2], 1.0);

        // Competitor C (index 2) should have rank 3 (100% probability for rank 3, i.e., fourth place 0-indexed rank 3)
        assert_eq!(results[2].rank_stats().as_slice()[3], 1.0);
    }

    #[test]
    fn test_simulation_with_manual_dnf() {
        // Competitor with manual DNF solve: -1 is converted to DNF_VALUE
        let comp_dnf = Competitor {
            name: "DNFer".to_string(),
            id: "2026DNF1".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![-1, -1, 1000, 1000, 1000],
            stats: None,
        };
        let comp_clean = Competitor {
            name: "Clean".to_string(),
            id: "2026CLN1".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![1200, 1200, 1200, 1200, 1200],
            stats: None,
        };

        let competitors = vec![comp_dnf, comp_clean];
        let results = run_simulations(&competitors, EventType::Ao5, false, 1, true);

        // comp_dnf has 2 DNFs in Ao5 -> DNF average. comp_clean has 1200 avg.
        // comp_clean should win (rank 0), comp_dnf should be rank 1.
        assert_eq!(results[1].win_probability(), 1.0);
        assert_eq!(results[0].win_probability(), 0.0);
    }

    #[test]
    fn test_simulation_with_stats_generation() {
        let stats = CompetitorStats::new(1000.0f32.ln(), 0.05, 0.0, 0.0, 1000.0, 100, 700.0);

        let comp = Competitor {
            name: "StatCompetitor".to_string(),
            id: "2026STAT".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![],
            stats: Some(stats),
        };

        let results = run_simulations(&[comp], EventType::Ao5, false, 100, true);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].win_probability(), 1.0); // Only 1 competitor, so 100% win
        assert!(results[0].average_histogram().key_range().is_some());
    }

    #[test]
    fn test_simulation_fmc_scaling() {
        let comp_fmc1 = Competitor {
            name: "FMC1".to_string(),
            id: "2026FMC1".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![2500, 2600, 2700], // 25, 26, 27 moves -> avg = 2600
            stats: None,
        };
        let comp_fmc2 = Competitor {
            name: "FMC2".to_string(),
            id: "2026FMC2".to_string(),
            country_iso2: "US".to_string(),
            entered_results: vec![2800, 2900, 3000], // 28, 29, 30 moves -> avg = 2900
            stats: None,
        };

        let results = run_simulations(&[comp_fmc1, comp_fmc2], EventType::Fmc, false, 1, true);
        assert_eq!(results[0].win_probability(), 1.0);
        assert_eq!(results[1].win_probability(), 0.0);
    }

    /// Regression test for the OC2026 333bf outlier.
    ///
    /// Sora Sato's (2018SATO01) 3x3x3 blindfolded results in the year to
    /// 2026-12-05 are strongly bimodal: mostly 72-138s, plus a cluster of
    /// 27-35s from his last two competitions. Fitting a skew-normal to those raw
    /// centiseconds gave omega ~= xi, which put ~1.9% of the distribution's mass
    /// below zero. Those samples were clamped to 1 centisecond by `.max(1)`,
    /// producing 0.01-second "solves" that won ~10% of simulated rounds despite
    /// an expected rank of 12.1 and a fastest real solve of 27.65s.
    ///
    /// This asserts the structural property that makes that impossible: no
    /// sampled solve may fall below the truncation floor, and none may collapse
    /// to the 1-centisecond sentinel.
    #[test]
    fn test_bimodal_bld_competitor_cannot_sample_impossible_times() {
        // Real 333bf attempts, days_since measured from 2026-12-05. -1 is a DNF.
        let results = vec![
            DatedCompetitionResult {
                days_since: 364,
                results: vec![7270, -1, -1],
            },
            DatedCompetitionResult {
                days_since: 364,
                results: vec![-1, -1, -1],
            },
            DatedCompetitionResult {
                days_since: 329,
                results: vec![9173, -1, -1, 8748, 9158],
            },
            DatedCompetitionResult {
                days_since: 329,
                results: vec![-1, -1, -1, -1, -1],
            },
            DatedCompetitionResult {
                days_since: 315,
                results: vec![-1, -1, -1, 13842, -1],
            },
            DatedCompetitionResult {
                days_since: 231,
                results: vec![-1, -1, 8481, -1, 10046],
            },
            DatedCompetitionResult {
                days_since: 231,
                results: vec![-1, -1, -1, 9377, -1],
            },
            DatedCompetitionResult {
                days_since: 196,
                results: vec![7927, -1, 9046, 9229, 9228],
            },
            DatedCompetitionResult {
                days_since: 196,
                results: vec![-1, -1, -1, 8174, -1],
            },
            DatedCompetitionResult {
                days_since: 105,
                results: vec![3409, 3078, -1, 3352, 3483],
            },
            DatedCompetitionResult {
                days_since: 105,
                results: vec![3127, 2765, -1, -1, -1],
            },
            DatedCompetitionResult {
                days_since: 84,
                results: vec![3271, -1, -1, -1, -1],
            },
        ];

        let comp = Competitor::new(
            "Sora Sato".to_string(),
            "2018SATO01".to_string(),
            "AU".to_string(),
            &results,
            180.0,
        );

        let stats = comp.stats.expect("Sato has 20 successful solves in window");
        assert_eq!(stats.num_non_dnf_results, 20);

        // Fastest real solve is 2765, so the floor is 0.7 * 2765 = 1935.5.
        let fastest = 2765.0;
        assert!(
            (stats.floor - 0.7 * fastest).abs() < 1.0,
            "floor {} should be ~0.7x the fastest observed solve",
            stats.floor
        );

        let mut rng = SmallRng::seed_from_u64(0x5A70);
        let normal = Normal::new(0.0f32, 1.0f32).unwrap();

        let mut min_sampled = i32::MAX;
        let mut clamped_to_one = 0;
        for _ in 0..20_000 {
            let val = generate_skewnorm_value(&stats, &mut rng, normal, false);
            min_sampled = min_sampled.min(val);
            if val <= 1 {
                clamped_to_one += 1;
            }
        }

        assert_eq!(
            clamped_to_one, 0,
            "no solve may collapse to the 1-centisecond sentinel"
        );
        assert!(
            min_sampled as f32 >= stats.floor,
            "sampled solve {min_sampled} fell below the truncation floor {}",
            stats.floor
        );
        // And the floor itself must be a plausible time for this competitor,
        // not merely a bound that happens to be satisfied.
        assert!(
            min_sampled > 1900,
            "fastest simulated solve {min_sampled} is faster than anything Sato has done"
        );
    }

    /// A competitor whose every solve is identical must simulate that exact
    /// solve, not a spread around it. Guards the log-space zero-variance path,
    /// where omega = 1.0 would have meant a spread of e^±1.
    #[test]
    fn test_constant_competitor_samples_constant_time() {
        let results = vec![DatedCompetitionResult {
            days_since: 0,
            results: vec![1000, 1000, 1000],
        }];

        let comp = Competitor::new(
            "Constant".to_string(),
            "2026CONS01".to_string(),
            "AU".to_string(),
            &results,
            180.0,
        );
        let stats = comp.stats.expect("three identical solves are valid");

        let mut rng = SmallRng::seed_from_u64(7);
        let normal = Normal::new(0.0f32, 1.0f32).unwrap();

        for _ in 0..1_000 {
            let val = generate_skewnorm_value(&stats, &mut rng, normal, false);
            assert!(
                (999..=1001).contains(&val),
                "constant competitor sampled {val}, expected ~1000"
            );
        }
    }
}
