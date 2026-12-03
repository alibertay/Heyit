//! Statistically valid adaptive sampling under a predeclared-looks Hoeffding
//! union bound. The guarantee is about the expectation of the sampled execution
//! distribution, not about an ideal hardware-independent value.
//!
//! For each predeclared look `k` with cumulative sample count `n_k`, bounded
//! outcomes in `[-W, W]` (range `2W`) satisfy
//!
//! ```text
//! radius_k = W * sqrt(2 * ln(2K/alpha) / n_k)
//! ```
//!
//! with `alpha = 1 - confidence`, and each look receiving `alpha / K` error
//! budget. This is a conservative union bound, not a variance-adaptive
//! confidence sequence; low-variance workloads do not automatically save shots.

use qrt_core::{Expectation, Interval, Result, RuntimeError};

pub trait PauliOutcomeSource {
    fn num_terms(&self) -> usize;
    /// Draw `count` independent outcomes for a single Pauli term. Outcomes must
    /// be in `{-1, +1}`.
    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveConfig {
    pub epsilon: f64,
    pub confidence: f64,
    pub max_shots: u64,
    pub min_shots: u64,
    pub max_looks: usize,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            epsilon: 0.02,
            confidence: 0.95,
            max_shots: 50_000,
            min_shots: 100,
            max_looks: 16,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LookRecord {
    pub samples: u64,
    pub mean: f64,
    pub radius: f64,
    pub target_met: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveReport {
    pub expectation: Expectation,
    pub target_met: bool,
    pub stop_reason: String,
    pub looks: Vec<LookRecord>,
    pub weight_bound: f64,
}

/// Run the predeclared-looks adaptive estimator. Stopping is based solely on the
/// union-bound radius; observing a small variance does not alter the guarantee.
pub fn estimate_adaptive(
    source: &mut impl PauliOutcomeSource,
    weights: &[f64],
    config: &AdaptiveConfig,
) -> Result<AdaptiveReport> {
    validate_config(config)?;
    if weights.is_empty() {
        return Err(RuntimeError::invalid("observable has no terms"));
    }
    if source.num_terms() != weights.len() {
        return Err(RuntimeError::invalid(
            "outcome source term count does not match observable weights",
        ));
    }
    for w in weights {
        if !w.is_finite() {
            return Err(RuntimeError::invalid("observable weight must be finite"));
        }
    }
    let weight_bound: f64 = weights.iter().map(|w| w.abs()).sum();
    let sizes = look_schedule(config);
    let looks_count = sizes.len() as f64;
    let alpha = 1.0 - config.confidence;
    let log_term = (2.0 * looks_count / alpha).ln();

    if weight_bound == 0.0 {
        let expectation = Expectation::exact(0.0, weights.len())?;
        return Ok(AdaptiveReport {
            expectation,
            target_met: true,
            stop_reason: "zero_operator_exact".to_string(),
            looks: Vec::new(),
            weight_bound,
        });
    }

    let mut sums = vec![0.0f64; weights.len()];
    let mut drawn: u64 = 0;
    let mut records = Vec::with_capacity(sizes.len());
    let mut final_mean = 0.0f64;
    let mut final_radius = f64::INFINITY;
    let mut final_n = 0u64;
    let mut target_met = false;

    for size in sizes {
        let delta = size - drawn;
        if delta > 0 {
            if delta > usize::MAX as u64 {
                return Err(RuntimeError::budget("adaptive sample batch is too large"));
            }
            let mut remaining = delta as usize;
            while remaining > 0 {
                let chunk = remaining.min(1 << 16);
                for (term, sum) in sums.iter_mut().enumerate() {
                    let outcomes = source.draw(term, chunk)?;
                    if outcomes.len() != chunk {
                        return Err(RuntimeError::internal(
                            "outcome source returned a wrong batch size",
                        ));
                    }
                    for outcome in outcomes {
                        if !outcome.is_finite() || outcome.abs() > 1.0 + 1e-12 {
                            return Err(RuntimeError::internal(
                                "outcome source returned a value outside [-1, 1]",
                            ));
                        }
                        *sum += outcome;
                    }
                }
                remaining -= chunk;
            }
            drawn = size;
        }
        let n = drawn as f64;
        let mut mean = 0.0f64;
        for (weight, sum) in weights.iter().zip(&sums) {
            mean += weight * (sum / n);
        }
        if !mean.is_finite() {
            return Err(RuntimeError::internal("adaptive mean is not finite"));
        }
        let radius = weight_bound * (2.0 * log_term / n).sqrt();
        target_met = radius <= config.epsilon;
        records.push(LookRecord {
            samples: drawn,
            mean,
            radius,
            target_met,
        });
        final_mean = mean;
        final_radius = radius;
        final_n = drawn;
        if target_met {
            break;
        }
    }

    let lower = (final_mean - final_radius).max(-weight_bound);
    let upper = (final_mean + final_radius).min(weight_bound);
    let interval = Interval::new(lower, upper, config.confidence)?;
    let expectation = Expectation::sampled(
        final_mean,
        interval,
        "hoeffding_predeclared_looks_weighted_pauli",
        final_n,
        weights.len(),
        format!(
            "Independent shots under a single declared execution distribution; union bound over {} prespecified looks; bounded weighted Pauli outcomes in [-{weight_bound}, {weight_bound}].",
            records.len()
        ),
    )?
    .with_observable_range([-weight_bound, weight_bound], weights.to_vec())?;
    Ok(AdaptiveReport {
        expectation,
        target_met,
        stop_reason: if target_met {
            "target_reached".to_string()
        } else {
            "max_shots_reached".to_string()
        },
        looks: records,
        weight_bound,
    })
}

fn look_schedule(config: &AdaptiveConfig) -> Vec<u64> {
    let mut sizes = Vec::new();
    let mut n = config.min_shots;
    loop {
        sizes.push(n);
        if n >= config.max_shots {
            break;
        }
        if sizes.len() >= config.max_looks {
            sizes.pop();
            sizes.push(config.max_shots);
            break;
        }
        let next = n.saturating_mul(2).min(config.max_shots);
        if next == n {
            break;
        }
        n = next;
    }
    sizes
}

fn validate_config(config: &AdaptiveConfig) -> Result<()> {
    if !config.epsilon.is_finite() || config.epsilon <= 0.0 {
        return Err(RuntimeError::invalid("epsilon must be finite and positive"));
    }
    if !(config.confidence > 0.0 && config.confidence < 1.0) {
        return Err(RuntimeError::invalid(
            "confidence must be strictly between 0 and 1",
        ));
    }
    if config.max_shots == 0 {
        return Err(RuntimeError::invalid("max_shots must be positive"));
    }
    if config.min_shots == 0 {
        return Err(RuntimeError::invalid("min_shots must be positive"));
    }
    if config.min_shots > config.max_shots {
        return Err(RuntimeError::invalid("min_shots exceeds max_shots"));
    }
    if config.max_looks == 0 {
        return Err(RuntimeError::invalid("max_looks must be positive"));
    }
    if config.max_shots > 100_000_000 {
        return Err(RuntimeError::budget("max_shots is unreasonably large"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    struct Bernoulli {
        probabilities: Vec<f64>,
        rng: Rng,
    }

    impl Bernoulli {
        fn new(probabilities: Vec<f64>, seed: u64) -> Self {
            Self {
                probabilities,
                rng: Rng::from_seed(seed),
            }
        }
    }

    impl PauliOutcomeSource for Bernoulli {
        fn num_terms(&self) -> usize {
            self.probabilities.len()
        }

        fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
            let p = self.probabilities[term];
            Ok((0..count)
                .map(|_| if self.rng.next_f64() < p { 1.0 } else { -1.0 })
                .collect())
        }
    }

    fn config(epsilon: f64, confidence: f64, max_shots: u64) -> AdaptiveConfig {
        AdaptiveConfig {
            epsilon,
            confidence,
            max_shots,
            min_shots: 64,
            max_looks: 8,
        }
    }

    fn coverage(probabilities: &[f64], weights: &[f64], reps: u64, seed: u64) -> f64 {
        let truth: f64 = weights
            .iter()
            .zip(probabilities)
            .map(|(w, p)| w * (2.0 * p - 1.0))
            .sum();
        let mut covered = 0u64;
        for rep in 0..reps {
            let mut source = Bernoulli::new(probabilities.to_vec(), seed + rep * 7919);
            let report = estimate_adaptive(&mut source, weights, &config(0.12, 0.9, 4096)).unwrap();
            let interval = report.expectation.interval.unwrap();
            if interval.lower <= truth && truth <= interval.upper {
                covered += 1;
            }
        }
        covered as f64 / reps as f64
    }

    #[test]
    fn coverage_is_consistent_for_representative_distributions() {
        let cases: Vec<(Vec<f64>, Vec<f64>)> = vec![
            (vec![0.5], vec![1.0]),
            (vec![0.01], vec![1.0]),
            (vec![0.99], vec![1.0]),
            (vec![1.0], vec![1.0]),
            (vec![0.0], vec![1.0]),
            (vec![0.2, 0.7], vec![0.5, -0.5]),
        ];
        for (i, (p, w)) in cases.into_iter().enumerate() {
            let observed = coverage(&p, &w, 500, 1000 + i as u64 * 104_729);
            assert!(
                observed >= 0.85,
                "coverage {observed} too low for probabilities {p:?} weights {w:?}"
            );
        }
    }

    #[test]
    fn max_shots_unmet_is_reported() {
        let mut source = Bernoulli::new(vec![0.5], 42);
        let report = estimate_adaptive(&mut source, &[1.0], &config(1e-6, 0.95, 256)).unwrap();
        assert!(!report.target_met);
        assert_eq!(report.stop_reason, "max_shots_reached");
        assert_eq!(report.looks.last().unwrap().samples, 256);
    }

    #[test]
    fn deterministic_target_reached_and_interval_contains_truth() {
        let mut source = Bernoulli::new(vec![1.0], 7);
        let report = estimate_adaptive(&mut source, &[1.0], &config(0.1, 0.95, 4096)).unwrap();
        assert!(report.target_met);
        let interval = report.expectation.interval.unwrap();
        assert_eq!(interval.upper, 1.0);
        assert!(interval.lower <= 1.0);
    }

    #[test]
    fn invalid_configurations_fail() {
        let mut source = Bernoulli::new(vec![0.5], 1);
        for config in [
            AdaptiveConfig {
                epsilon: 0.0,
                ..AdaptiveConfig::default()
            },
            AdaptiveConfig {
                confidence: 1.0,
                ..AdaptiveConfig::default()
            },
            AdaptiveConfig {
                min_shots: 10,
                max_shots: 5,
                ..AdaptiveConfig::default()
            },
            AdaptiveConfig {
                max_looks: 0,
                ..AdaptiveConfig::default()
            },
        ] {
            assert!(estimate_adaptive(&mut source, &[1.0], &config).is_err());
        }
    }

    #[test]
    fn deterministic_replay_for_fixed_seed() {
        let config = config(0.1, 0.9, 2048);
        let mut a = Bernoulli::new(vec![0.3], 123);
        let mut b = Bernoulli::new(vec![0.3], 123);
        let ra = estimate_adaptive(&mut a, &[1.0], &config).unwrap();
        let rb = estimate_adaptive(&mut b, &[1.0], &config).unwrap();
        assert_eq!(ra, rb);
    }

    #[test]
    fn zero_operator_is_exact() {
        let mut source = Bernoulli::new(vec![0.5], 1);
        let report = estimate_adaptive(&mut source, &[0.0], &AdaptiveConfig::default()).unwrap();
        assert!(report.expectation.exact);
        assert_eq!(report.expectation.value, 0.0);
        assert!(report.target_met);
    }
}
