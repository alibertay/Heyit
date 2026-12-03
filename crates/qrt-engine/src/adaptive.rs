//! Deterministic adaptive Pauli expectation engine with two statistically valid
//! interval families:
//!
//! * fixed-N and prespecified-look Hoeffding union bounds over every term, and
//! * an anytime-valid confidence sequence obtained from a normal-mixture
//!   supermartingale.
//!
//! The prespecified-look bound allocates a global error budget across all terms
//! and looks. The anytime construction uses the following fact. For independent
//! observations `X_i in [-1, 1]` with mean `mu`, set `Y_i = X_i - mu` and
//! `S_n = sum Y_i`. Hoeffding's lemma gives
//! `E[exp(lambda Y_i - lambda^2 c^2 / 2)] <= 1` with `c = 2` for every real
//! `lambda`. Mixing over `lambda ~ N(0, sigma^2)` yields
//!
//! ```text
//! M_n(mu) = (1 + n c^2 sigma^2)^(-1/2)
//!           * exp( S_n^2 sigma^2 / (2 (1 + n c^2 sigma^2)) )
//! ```
//!
//! for which `E[M_n(mu)] <= 1` and `M_n(mu)` is a nonnegative supermartingale at
//! the true mean. Ville's inequality therefore gives
//! `P(exists n: M_n(mu) >= 1/alpha) <= alpha`, and inverting
//! `M_n(mu) < 1/alpha` gives a time-uniform confidence sequence. We use the
//! discrete-scale mixture variant below, whose log-martingale is a log-sum-exp
//! over a fixed lambda grid. The fixed grid is chosen before observing data, so
//! the supermartingale and therefore the guarantee remain valid. No fixed-N
//! interval is ever reused at a data-dependent stopping time.
//!
//! Variance-aware allocation uses independent pilot draws only to choose a
//! deterministic production-shot split proportional to `|weight| * sigma`, the
//! minimizer of the weighted estimator variance for a fixed shot budget. Pilot
//! samples are excluded from inference, so the confidence guarantee is
//! unaffected by the allocation rule. Low-variance terms can still receive a
//! configured floor; no term receives zero production samples.

use serde::{Deserialize, Serialize};

use qrt_core::{
    CancelToken, Circuit, Expectation, Interval, Limits, PauliSum, Result, RuntimeError,
};

pub const ADAPTIVE_SCHEMA_VERSION: u32 = 2;

/// Fixed lambda scales for the normal-mixture style confidence sequence. The
/// grid is symmetric around zero and fixed before data collection; each scale
/// receives equal prior weight. Covering many scales keeps the sequence usable
/// from a handful of shots to the configured ceiling without a data-dependent
/// prior.
const LAMBDA_SCALES: [f64; 11] = [
    0.00001, 0.00003, 0.0001, 0.0003, 0.001, 0.003, 0.01, 0.03, 0.1, 0.3, 1.0,
];

const BOUNDED_RANGE: f64 = 2.0;
const MAX_SHOTS_CEILING: u64 = 100_000_000;
const MAX_CHUNK: usize = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopRule {
    FixedN,
    PrespecifiedLooks,
    AnytimeConfidenceSequence,
}

impl StopRule {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FixedN => "fixed_n",
            Self::PrespecifiedLooks => "prespecified_looks",
            Self::AnytimeConfidenceSequence => "anytime_confidence_sequence",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationPolicy {
    Uniform,
    VarianceAware,
}

impl AllocationPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::VarianceAware => "variance_aware",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveEngineConfig {
    pub epsilon: f64,
    pub confidence: f64,
    pub min_shots: u64,
    pub max_shots: u64,
    pub max_looks: usize,
    pub stop_rule: StopRule,
    pub allocation: AllocationPolicy,
    /// Independent pilot draws per term used only for allocation.
    pub pilot_shots: u64,
    /// Minimum production draws per term after the pilot phase.
    pub min_term_shots: u64,
}

impl Default for AdaptiveEngineConfig {
    fn default() -> Self {
        Self {
            epsilon: 0.02,
            confidence: 0.95,
            min_shots: 64,
            max_shots: 50_000,
            max_looks: 16,
            stop_rule: StopRule::AnytimeConfidenceSequence,
            allocation: AllocationPolicy::VarianceAware,
            pilot_shots: 32,
            min_term_shots: 16,
        }
    }
}

impl AdaptiveEngineConfig {
    pub fn baseline(epsilon: f64, confidence: f64, max_shots: u64, min_shots: u64) -> Self {
        Self {
            epsilon,
            confidence,
            min_shots,
            max_shots,
            max_looks: 16,
            stop_rule: StopRule::PrespecifiedLooks,
            allocation: AllocationPolicy::Uniform,
            pilot_shots: 0,
            min_term_shots: 1,
        }
    }

    pub fn validate(&self, num_terms: usize) -> Result<()> {
        if !self.epsilon.is_finite() || self.epsilon <= 0.0 {
            return Err(RuntimeError::invalid(
                "adaptive epsilon must be finite and positive",
            ));
        }
        if !(self.confidence > 0.0 && self.confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "adaptive confidence must be strictly between 0 and 1",
            ));
        }
        if self.min_shots == 0 || self.max_shots == 0 || self.min_shots > self.max_shots {
            return Err(RuntimeError::invalid("adaptive shot bounds are invalid"));
        }
        if self.max_shots > MAX_SHOTS_CEILING {
            return Err(RuntimeError::budget(
                "adaptive max_shots is unreasonably large",
            ));
        }
        if self.max_looks == 0 {
            return Err(RuntimeError::invalid("adaptive max_looks must be positive"));
        }
        if self.max_looks > 4096 {
            return Err(RuntimeError::budget("adaptive max_looks is too large"));
        }
        if num_terms == 0 {
            return Err(RuntimeError::invalid("observable has no terms"));
        }
        if self.max_shots < num_terms as u64 {
            return Err(RuntimeError::budget(
                "shot budget cannot give every observable term one sample",
            ));
        }
        if matches!(self.allocation, AllocationPolicy::VarianceAware) {
            if self.pilot_shots < 2 {
                return Err(RuntimeError::invalid(
                    "variance-aware allocation requires at least two pilot shots per term",
                ));
            }
            if self.min_term_shots == 0 {
                return Err(RuntimeError::invalid(
                    "variance-aware allocation requires a positive per-term floor",
                ));
            }
            let pilot_total = (num_terms as u64)
                .checked_mul(self.pilot_shots)
                .ok_or_else(|| RuntimeError::budget("pilot shot count overflows"))?;
            let remaining = self.max_shots.checked_sub(pilot_total).ok_or_else(|| {
                RuntimeError::budget(
                    "pilot shot budget leaves no production samples for every term",
                )
            })?;
            if remaining < num_terms as u64 {
                return Err(RuntimeError::budget(
                    "pilot phase leaves too few production samples for every term",
                ));
            }
        }
        if self.min_shots < num_terms as u64 {
            // The controller raises the first look to one draw per term; this is
            // recorded rather than silently violating the user lower bound.
        }
        Ok(())
    }
}

pub trait BoundedTermSource {
    fn num_terms(&self) -> usize;
    /// Draw `count` independent outcomes for one term. Outcomes must be finite
    /// and inside `[-1, 1]`.
    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermEstimate {
    pub index: usize,
    pub weight: f64,
    pub pilot_samples: u64,
    pub samples: u64,
    pub mean: Option<f64>,
    pub sample_variance: Option<f64>,
    pub half_width: f64,
    pub lower: f64,
    pub upper: f64,
    pub alpha: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookSummary {
    pub samples: u64,
    pub value: f64,
    pub lower: f64,
    pub upper: f64,
    pub half_width: f64,
    pub target_met: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveEngineReport {
    pub schema_version: u32,
    pub value: f64,
    pub lower: f64,
    pub upper: f64,
    pub half_width: f64,
    pub target_met: bool,
    pub stop_reason: String,
    pub method: String,
    pub stop_rule: StopRule,
    pub allocation: AllocationPolicy,
    pub confidence: f64,
    pub epsilon: f64,
    pub weight_bound: f64,
    pub pilot_shots: u64,
    pub samples: u64,
    pub total_shots: u64,
    pub alpha_spent: f64,
    pub seed: Option<u64>,
    pub terms: Vec<TermEstimate>,
    pub looks: Vec<LookSummary>,
    pub assumptions: String,
}

impl AdaptiveEngineReport {
    pub fn to_expectation(&self, num_terms: usize) -> Result<Expectation> {
        let interval = Interval::new(self.lower, self.upper, self.confidence)?;
        let mut expectation = Expectation::sampled(
            self.value,
            interval,
            self.method.clone(),
            self.total_shots,
            num_terms,
            self.assumptions.clone(),
        )?;
        expectation.stop_reason = Some(self.stop_reason.clone());
        if self.weight_bound.is_finite() && self.weight_bound > 0.0 {
            expectation = expectation
                .with_observable_range([-self.weight_bound, self.weight_bound], Vec::new())?;
        }
        Ok(expectation)
    }
}

/// Parse backend options into an engine configuration. `Ok(None)` means the
/// caller should retain the existing predeclared-look simulator estimator. Any
/// option with an `adaptive_` prefix is owned by this engine and must parse.
pub fn config_from_options(
    epsilon: f64,
    confidence: f64,
    max_shots: u64,
    min_shots: u64,
    max_looks: usize,
    options: &std::collections::BTreeMap<String, String>,
) -> Result<Option<AdaptiveEngineConfig>> {
    let relevant = options.keys().filter(|key| key.starts_with("adaptive_"));
    if relevant.count() == 0 {
        return Ok(None);
    }
    let mut config = AdaptiveEngineConfig {
        epsilon,
        confidence,
        min_shots,
        max_shots,
        max_looks,
        stop_rule: StopRule::AnytimeConfidenceSequence,
        allocation: AllocationPolicy::Uniform,
        pilot_shots: 32,
        min_term_shots: 16,
    };
    let estimator = options.get("adaptive_estimator").map(String::as_str);
    if let Some(estimator) = estimator {
        match estimator {
            "baseline" | "hoeffding_prespecified" => return Ok(None),
            "prespecified" | "prespecified_looks" => {
                config.stop_rule = StopRule::PrespecifiedLooks;
                config.allocation = AllocationPolicy::Uniform;
            }
            "anytime" | "anytime_cs" => {
                config.stop_rule = StopRule::AnytimeConfidenceSequence;
                config.allocation = AllocationPolicy::Uniform;
            }
            "variance_anytime" | "variance_aware_anytime" => {
                config.stop_rule = StopRule::AnytimeConfidenceSequence;
                config.allocation = AllocationPolicy::VarianceAware;
            }
            "variance_prespecified" | "variance_aware_prespecified" => {
                config.stop_rule = StopRule::PrespecifiedLooks;
                config.allocation = AllocationPolicy::VarianceAware;
            }
            other => {
                return Err(RuntimeError::unsupported(format!(
                    "unknown adaptive estimator '{other}'"
                )))
            }
        }
    }
    if let Some(rule) = options.get("adaptive_stop_rule").map(String::as_str) {
        config.stop_rule = match rule {
            "fixed_n" | "fixed" => StopRule::FixedN,
            "prespecified" | "prespecified_looks" => StopRule::PrespecifiedLooks,
            "anytime" | "anytime_cs" => StopRule::AnytimeConfidenceSequence,
            other => {
                return Err(RuntimeError::unsupported(format!(
                    "unknown adaptive stop rule '{other}'"
                )))
            }
        };
    }
    if let Some(policy) = options.get("adaptive_allocation").map(String::as_str) {
        config.allocation = match policy {
            "uniform" => AllocationPolicy::Uniform,
            "variance_aware" | "variance" => AllocationPolicy::VarianceAware,
            other => {
                return Err(RuntimeError::unsupported(format!(
                    "unknown adaptive allocation '{other}'"
                )))
            }
        };
    }
    if let Some(value) = options.get("adaptive_pilot_shots") {
        config.pilot_shots = value.parse().map_err(|_| {
            RuntimeError::invalid("adaptive_pilot_shots must be a nonnegative integer")
        })?;
    }
    if let Some(value) = options.get("adaptive_min_term_shots") {
        config.min_term_shots = value.parse().map_err(|_| {
            RuntimeError::invalid("adaptive_min_term_shots must be a positive integer")
        })?;
    }
    for key in options.keys() {
        if key.starts_with("adaptive_")
            && !matches!(
                key.as_str(),
                "adaptive_estimator"
                    | "adaptive_stop_rule"
                    | "adaptive_allocation"
                    | "adaptive_pilot_shots"
                    | "adaptive_min_term_shots"
                    | "adaptive_controller"
                    | "adaptive_batch_overhead_ms"
                    | "adaptive_replan_variance"
                    | "adaptive_drift_threshold"
                    | "adaptive_drift_window"
                    | "adaptive_bias_bound"
            )
        {
            return Err(RuntimeError::unsupported(format!(
                "unknown adaptive backend option '{key}'"
            )));
        }
    }
    config.validate(1)?;
    Ok(Some(config))
}

/// Run the adaptive controller against a generic bounded outcome source.
pub fn run_adaptive<S: BoundedTermSource>(
    source: &mut S,
    weights: &[f64],
    config: &AdaptiveEngineConfig,
    seed: Option<u64>,
    cancel: &CancelToken,
) -> Result<AdaptiveEngineReport> {
    config.validate(weights.len())?;
    if source.num_terms() != weights.len() {
        return Err(RuntimeError::invalid(
            "bounded outcome source term count does not match observable weights",
        ));
    }
    let mut weight_bound = 0.0f64;
    for weight in weights {
        if !weight.is_finite() {
            return Err(RuntimeError::invalid("observable weight must be finite"));
        }
        weight_bound += weight.abs();
    }
    if !weight_bound.is_finite() {
        return Err(RuntimeError::invalid(
            "observable weight bound is not finite",
        ));
    }
    if weight_bound == 0.0 {
        let expectation = Expectation::exact(0.0, weights.len())?;
        return Ok(AdaptiveEngineReport {
            schema_version: ADAPTIVE_SCHEMA_VERSION,
            value: expectation.value,
            lower: 0.0,
            upper: 0.0,
            half_width: 0.0,
            target_met: true,
            stop_reason: "zero_operator_exact".to_string(),
            method: "exact_zero_operator".to_string(),
            stop_rule: config.stop_rule,
            allocation: config.allocation,
            confidence: config.confidence,
            epsilon: config.epsilon,
            weight_bound,
            pilot_shots: 0,
            samples: 0,
            total_shots: 0,
            alpha_spent: 0.0,
            seed,
            terms: Vec::new(),
            looks: Vec::new(),
            assumptions: "The weighted Pauli operator is exactly zero.".to_string(),
        });
    }

    let terms = weights.len();
    let alpha = 1.0 - config.confidence;
    let mut pilot_counts = vec![0u64; terms];

    // Pilot phase: allocation only, never inference.
    if matches!(config.allocation, AllocationPolicy::VarianceAware) {
        let mut pilot_sums = vec![0.0f64; terms];
        let mut pilot_sums_sq = vec![0.0f64; terms];
        for term in 0..terms {
            draw_checked(
                source,
                term,
                config.pilot_shots,
                &mut pilot_sums,
                &mut pilot_sums_sq,
                &mut pilot_counts,
                cancel,
            )?;
        }
        let mut importances = Vec::with_capacity(terms);
        for term in 0..terms {
            let n = pilot_counts[term] as f64;
            let variance = if pilot_counts[term] >= 2 {
                let mean = pilot_sums[term] / n;
                let numerator = (pilot_sums_sq[term] - n * mean * mean).max(0.0);
                numerator / (n - 1.0)
            } else {
                1.0
            };
            let importance = weights[term].abs() * variance.max(0.0).sqrt();
            importances.push(if importance.is_finite() && importance > 0.0 {
                importance
            } else {
                0.0
            });
        }
        if importances.iter().all(|value| *value <= 0.0) {
            importances = vec![1.0f64; terms];
        }
        let pilot_importances = importances;
        return run_adaptive_with_importances(
            source,
            weights,
            config,
            seed,
            cancel,
            pilot_counts,
            pilot_importances,
            alpha,
            weight_bound,
        );
    }
    let importances = vec![1.0f64; terms];
    run_adaptive_with_importances(
        source,
        weights,
        config,
        seed,
        cancel,
        pilot_counts,
        importances,
        alpha,
        weight_bound,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_adaptive_with_importances<S: BoundedTermSource>(
    source: &mut S,
    weights: &[f64],
    config: &AdaptiveEngineConfig,
    seed: Option<u64>,
    cancel: &CancelToken,
    pilot_counts: Vec<u64>,
    importances: Vec<f64>,
    alpha: f64,
    weight_bound: f64,
) -> Result<AdaptiveEngineReport> {
    let terms = weights.len();
    let mut term_sums = vec![0.0f64; terms];
    let mut term_sums_sq = vec![0.0f64; terms];
    let mut term_counts = vec![0u64; terms];
    let pilot_total = pilot_counts.iter().try_fold(0u64, |acc, count| {
        acc.checked_add(*count)
            .ok_or_else(|| RuntimeError::budget("pilot shot count overflow"))
    })?;
    let production_budget = config
        .max_shots
        .checked_sub(pilot_total)
        .ok_or_else(|| RuntimeError::budget("pilot phase consumed the entire shot budget"))?;
    if production_budget < terms as u64 {
        return Err(RuntimeError::budget(
            "shot budget cannot give every term one production sample",
        ));
    }

    if importances.len() != terms {
        return Err(RuntimeError::internal(
            "adaptive allocation importance vector has a wrong length",
        ));
    }

    let min_total_shots = config.min_shots.max(terms as u64);
    let production_min = min_total_shots
        .saturating_sub(pilot_total)
        .max(terms as u64)
        .min(production_budget);
    let caps = match config.stop_rule {
        StopRule::FixedN => vec![production_budget],
        StopRule::PrespecifiedLooks | StopRule::AnytimeConfidenceSequence => {
            look_caps(production_min, production_budget, config.max_looks)?
        }
    };
    let looks_declared = caps.len().max(1) as f64;

    let mut previous_targets = vec![0u64; terms];
    let mut final_value = 0.0f64;
    let mut final_lower = -weight_bound;
    let mut final_upper = weight_bound;
    let mut final_half = f64::INFINITY;
    let mut target_met = false;
    let mut records = Vec::with_capacity(caps.len());
    let mut empty_cs_fallback = false;

    for cap in caps {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("adaptive estimation cancelled"));
        }
        let targets = allocate_cumulative(cap, &importances, config.min_term_shots)?;
        for term in 0..terms {
            let delta = targets[term]
                .checked_sub(previous_targets[term])
                .ok_or_else(|| RuntimeError::internal("adaptive allocation went backwards"))?;
            if delta > 0 {
                draw_checked(
                    source,
                    term,
                    delta,
                    &mut term_sums,
                    &mut term_sums_sq,
                    &mut term_counts,
                    cancel,
                )?;
            }
        }
        previous_targets = targets;
        let (value, lower, upper, half, empty) = compose_interval(
            weights,
            &term_sums,
            &term_counts,
            alpha,
            config.stop_rule,
            looks_declared,
            weight_bound,
        )?;
        empty_cs_fallback |= empty;
        target_met = half <= config.epsilon;
        records.push(LookSummary {
            samples: sum_u64(&term_counts)?,
            value,
            lower,
            upper,
            half_width: half,
            target_met,
        });
        final_value = value;
        final_lower = lower;
        final_upper = upper;
        final_half = half;
        if target_met {
            break;
        }
    }

    if sum_u64(&term_counts)? == 0 {
        return Err(RuntimeError::internal(
            "adaptive controller finished without production samples",
        ));
    }

    let samples = sum_u64(&term_counts)?;
    let total_shots = pilot_total
        .checked_add(samples)
        .ok_or_else(|| RuntimeError::budget("adaptive shot count overflow"))?;
    let mut term_estimates = Vec::with_capacity(terms);
    let (term_lowers, term_uppers, term_halfs, _any_empty) = term_intervals(
        &term_sums,
        &term_counts,
        alpha,
        config.stop_rule,
        looks_declared,
    )?;
    for term in 0..terms {
        let n = term_counts[term] as f64;
        let mean = if term_counts[term] > 0 {
            Some(term_sums[term] / n)
        } else {
            None
        };
        let variance = if term_counts[term] >= 2 {
            let m = mean.unwrap_or(0.0);
            Some(((term_sums_sq[term] - n * m * m).max(0.0)) / (n - 1.0))
        } else {
            None
        };
        term_estimates.push(TermEstimate {
            index: term,
            weight: weights[term],
            pilot_samples: pilot_counts[term],
            samples: term_counts[term],
            mean,
            sample_variance: variance,
            half_width: term_halfs[term],
            lower: term_lowers[term],
            upper: term_uppers[term],
            alpha: alpha / terms as f64,
        });
    }

    let stop_reason = if target_met {
        "target_reached".to_string()
    } else if empty_cs_fallback {
        "confidence_set_empty_fallback".to_string()
    } else if config.stop_rule == StopRule::FixedN {
        "fixed_n_complete".to_string()
    } else {
        "max_shots_reached".to_string()
    };
    let method = match config.stop_rule {
        StopRule::FixedN => "hoeffding_fixed_n_weighted_pauli_per_term",
        StopRule::PrespecifiedLooks => "hoeffding_prespecified_looks_weighted_pauli_per_term",
        StopRule::AnytimeConfidenceSequence => {
            "hoeffding_mixture_anytime_confidence_sequence_weighted_pauli_per_term"
        }
    };
    let assumptions = format!(
        "Independent bounded Pauli outcomes in [-1, 1] under one declared execution distribution; \
         {} over {} terms and {} declared look(s); per-term alpha={:.6e}; allocation={}; pilot samples are excluded from inference; \
         interval composition uses sum_i |w_i| h_i and is conservative.",
        config.stop_rule.as_str(),
        terms,
        looks_declared as u64,
        alpha / terms as f64,
        config.allocation.as_str()
    );
    Ok(AdaptiveEngineReport {
        schema_version: ADAPTIVE_SCHEMA_VERSION,
        value: final_value,
        lower: final_lower,
        upper: final_upper,
        half_width: final_half,
        target_met,
        stop_reason,
        method: method.to_string(),
        stop_rule: config.stop_rule,
        allocation: config.allocation,
        confidence: config.confidence,
        epsilon: config.epsilon,
        weight_bound,
        pilot_shots: pilot_total,
        samples,
        total_shots,
        alpha_spent: alpha,
        seed,
        terms: term_estimates,
        looks: records,
        assumptions,
    })
}

fn draw_checked<S: BoundedTermSource>(
    source: &mut S,
    term: usize,
    count: u64,
    sums: &mut [f64],
    sums_sq: &mut [f64],
    counts: &mut [u64],
    cancel: &CancelToken,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let mut remaining = u64_to_usize(count)?;
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("adaptive estimation cancelled"));
        }
        let chunk = remaining.min(MAX_CHUNK);
        let outcomes = source.draw(term, chunk)?;
        if outcomes.len() != chunk {
            return Err(RuntimeError::internal(
                "bounded outcome source returned a wrong batch size",
            ));
        }
        for outcome in outcomes {
            if !outcome.is_finite() || outcome.abs() > 1.0 + 1e-12 {
                return Err(RuntimeError::internal(
                    "bounded outcome source returned a value outside [-1, 1]",
                ));
            }
            sums[term] += outcome;
            sums_sq[term] += outcome * outcome;
        }
        counts[term] = counts[term]
            .checked_add(chunk as u64)
            .ok_or_else(|| RuntimeError::budget("adaptive sample count overflow"))?;
        remaining -= chunk;
    }
    if !sums[term].is_finite() || !sums_sq[term].is_finite() {
        return Err(RuntimeError::internal(
            "adaptive running sums became non-finite",
        ));
    }
    Ok(())
}

fn u64_to_usize(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| RuntimeError::budget("sample count exceeds usize"))
}

fn sum_u64(values: &[u64]) -> Result<u64> {
    values.iter().try_fold(0u64, |acc, value| {
        acc.checked_add(*value)
            .ok_or_else(|| RuntimeError::budget("adaptive sample count overflow"))
    })
}

pub(crate) fn look_caps(min: u64, max: u64, max_looks: usize) -> Result<Vec<u64>> {
    if min == 0 || max == 0 || min > max {
        return Err(RuntimeError::invalid("adaptive look bounds are invalid"));
    }
    if max_looks == 0 {
        return Err(RuntimeError::invalid("adaptive max_looks must be positive"));
    }
    let mut caps = Vec::new();
    let mut current = min;
    loop {
        caps.push(current);
        if current >= max {
            break;
        }
        if caps.len() >= max_looks {
            if let Some(last) = caps.last_mut() {
                *last = max;
            }
            break;
        }
        let next = current.checked_mul(2).unwrap_or(u64::MAX).min(max);
        if next == current {
            break;
        }
        current = next;
    }
    if caps.last().copied() != Some(max) {
        caps.push(max);
    }
    Ok(caps)
}

pub(crate) fn allocate_cumulative(
    cap: u64,
    importances: &[f64],
    min_term_shots: u64,
) -> Result<Vec<u64>> {
    let terms = importances.len();
    if terms == 0 {
        return Err(RuntimeError::invalid("adaptive allocation has no terms"));
    }
    if cap < terms as u64 {
        return Err(RuntimeError::budget(
            "cumulative shot cap cannot give every term one sample",
        ));
    }
    let floor = if cap >= (terms as u64).saturating_mul(min_term_shots.max(1)) {
        min_term_shots.max(1)
    } else {
        1
    };
    let floor_total = (terms as u64)
        .checked_mul(floor)
        .ok_or_else(|| RuntimeError::budget("adaptive allocation floor overflows"))?;
    let remaining = cap - floor_total;
    let mut allocations = vec![floor; terms];
    if remaining == 0 {
        return Ok(allocations);
    }
    let importance_sum: f64 = importances.iter().copied().sum();
    let equal = !importance_sum.is_finite() || importance_sum <= 0.0;
    let mut fractional = Vec::with_capacity(terms);
    let mut assigned = 0u64;
    for (index, importance) in importances.iter().enumerate() {
        let raw = if equal {
            remaining as f64 / terms as f64
        } else {
            remaining as f64 * importance / importance_sum
        };
        if !raw.is_finite() || raw < 0.0 {
            return Err(RuntimeError::internal(
                "adaptive allocation produced an invalid share",
            ));
        }
        let base = raw.floor() as u64;
        assigned = assigned
            .checked_add(base)
            .ok_or_else(|| RuntimeError::budget("adaptive allocation overflow"))?;
        allocations[index] = allocations[index]
            .checked_add(base)
            .ok_or_else(|| RuntimeError::budget("adaptive allocation overflow"))?;
        fractional.push((raw - base as f64, index));
    }
    let leftover = remaining
        .checked_sub(assigned)
        .ok_or_else(|| RuntimeError::internal("adaptive allocation exceeded its budget"))?;
    fractional.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    for (_, index) in fractional.iter().take(leftover as usize) {
        allocations[*index] = allocations[*index]
            .checked_add(1)
            .ok_or_else(|| RuntimeError::budget("adaptive allocation overflow"))?;
    }
    Ok(allocations)
}

pub(crate) fn compose_interval(
    weights: &[f64],
    sums: &[f64],
    counts: &[u64],
    alpha: f64,
    stop_rule: StopRule,
    looks: f64,
    weight_bound: f64,
) -> Result<(f64, f64, f64, f64, bool)> {
    let (lowers, uppers, halfs, empty) = term_intervals(sums, counts, alpha, stop_rule, looks)?;
    let mut value = 0.0f64;
    let mut lower = 0.0f64;
    let mut upper = 0.0f64;
    let mut weighted_half = 0.0f64;
    for (index, weight) in weights.iter().enumerate() {
        if counts[index] == 0 {
            return Err(RuntimeError::internal(
                "adaptive interval requested before any sample",
            ));
        }
        let n = counts[index] as f64;
        let mean = sums[index] / n;
        value += weight * mean;
        let a = weight * lowers[index];
        let b = weight * uppers[index];
        lower += a.min(b);
        upper += a.max(b);
        weighted_half += weight.abs() * halfs[index];
    }
    if !value.is_finite() || !lower.is_finite() || !upper.is_finite() || !weighted_half.is_finite()
    {
        return Err(RuntimeError::internal(
            "adaptive interval composition became non-finite",
        ));
    }
    let lower = lower.max(-weight_bound);
    let upper = upper.min(weight_bound);
    if lower.is_nan() || upper.is_nan() || lower > upper {
        return Err(RuntimeError::internal(
            "adaptive interval composition produced inverted bounds",
        ));
    }
    let half = (value - lower)
        .max(upper - value)
        .max(weighted_half.min(weight_bound));
    Ok((value, lower, upper, half, empty))
}

type TermIntervalSet = (Vec<f64>, Vec<f64>, Vec<f64>, bool);

pub(crate) fn term_intervals(
    sums: &[f64],
    counts: &[u64],
    alpha: f64,
    stop_rule: StopRule,
    looks: f64,
) -> Result<TermIntervalSet> {
    let terms = sums.len();
    let alpha_term = alpha / terms.max(1) as f64;
    let mut lowers = vec![-1.0f64; terms];
    let mut uppers = vec![1.0f64; terms];
    let mut halfs = vec![1.0f64; terms];
    let mut any_empty = false;
    for term in 0..terms {
        let n = counts[term];
        if n == 0 {
            continue;
        }
        match stop_rule {
            StopRule::FixedN | StopRule::PrespecifiedLooks => {
                let effective_alpha = if stop_rule == StopRule::FixedN {
                    alpha_term
                } else {
                    alpha_term / looks.max(1.0)
                };
                if !(effective_alpha > 0.0 && effective_alpha < 1.0) {
                    return Err(RuntimeError::internal(
                        "adaptive per-term alpha is outside (0, 1)",
                    ));
                }
                let radius = (2.0 * (2.0 / effective_alpha).ln() / n as f64).sqrt();
                let mean = sums[term] / n as f64;
                lowers[term] = (mean - radius).max(-1.0);
                uppers[term] = (mean + radius).min(1.0);
                halfs[term] = (uppers[term] - lowers[term]) / 2.0;
            }
            StopRule::AnytimeConfidenceSequence => {
                let mean = sums[term] / n as f64;
                let (lower, upper, empty) =
                    mixture_confidence_interval(sums[term], n, mean, alpha_term)?;
                if empty {
                    any_empty = true;
                    lowers[term] = -1.0;
                    uppers[term] = 1.0;
                    halfs[term] = 1.0;
                } else {
                    lowers[term] = lower;
                    uppers[term] = upper;
                    halfs[term] = (upper - lower) / 2.0;
                }
            }
        }
    }
    Ok((lowers, uppers, halfs, any_empty))
}

/// Invert the fixed-grid mixture supermartingale. The log-martingale is convex
/// in `mu`, so bisection is valid. Returns an `empty` flag when the acceptance
/// region is empty; the caller then falls back to the physically valid bound.
fn mixture_confidence_interval(
    sum: f64,
    n: u64,
    mean: f64,
    alpha: f64,
) -> Result<(f64, f64, bool)> {
    if n == 0 {
        return Ok((-1.0, 1.0, false));
    }
    if !(alpha > 0.0 && alpha < 1.0) {
        return Err(RuntimeError::invalid(
            "confidence-sequence alpha must be in (0, 1)",
        ));
    }
    let threshold = (1.0 / alpha).ln();
    let f = |mu: f64| log_mixture_martingale(sum, n, mu) - threshold;
    let at_mean = f(mean);
    if at_mean >= 0.0 {
        return Ok((mean, mean, true));
    }
    let lower = if f(-1.0) <= 0.0 {
        -1.0
    } else {
        let mut lo = -1.0;
        let mut hi = mean;
        for _ in 0..80 {
            let mid = 0.5 * (lo + hi);
            if f(mid) <= 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    };
    let upper = if f(1.0) <= 0.0 {
        1.0
    } else {
        let mut lo = mean;
        let mut hi = 1.0;
        for _ in 0..80 {
            let mid = 0.5 * (lo + hi);
            if f(mid) <= 0.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };
    if lower > upper {
        return Err(RuntimeError::internal(
            "confidence-sequence inversion produced inverted bounds",
        ));
    }
    Ok((lower, upper, false))
}

fn log_mixture_martingale(sum: f64, n: u64, mu: f64) -> f64 {
    let centered = sum - n as f64 * mu;
    let nf = n as f64;
    let mut log_terms = Vec::with_capacity(LAMBDA_SCALES.len() * 2 + 1);
    let prior_weight = 1.0 / (2.0 * LAMBDA_SCALES.len() as f64 + 1.0);
    let log_prior = prior_weight.ln();
    // Zero lambda is included so degenerate data keeps a finite mixture value.
    log_terms.push(log_prior);
    for scale in LAMBDA_SCALES {
        for sign in [-1.0f64, 1.0] {
            let lambda = sign * scale;
            let value = lambda * centered - 0.5 * nf * lambda * lambda * BOUNDED_RANGE.powi(2);
            log_terms.push(log_prior + value);
        }
    }
    log_sum_exp(&log_terms)
}

fn log_sum_exp(values: &[f64]) -> f64 {
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !max.is_finite() {
        return max;
    }
    let sum: f64 = values.iter().map(|value| (value - max).exp()).sum();
    max + sum.ln()
}

/// State-vector adapter using the existing native simulator sampling path.
pub struct StatevectorTermSource<'a> {
    circuit: &'a Circuit,
    observable: &'a PauliSum,
    rng: qrt_sim::Rng,
    kernel: qrt_sim::KernelMode,
    limits: &'a Limits,
    cancel: &'a CancelToken,
}

impl<'a> StatevectorTermSource<'a> {
    pub fn new(
        circuit: &'a Circuit,
        observable: &'a PauliSum,
        seed: u64,
        kernel: qrt_sim::KernelMode,
        limits: &'a Limits,
        cancel: &'a CancelToken,
    ) -> Self {
        Self {
            circuit,
            observable,
            rng: qrt_sim::Rng::from_seed(seed),
            kernel,
            limits,
            cancel,
        }
    }
}

impl BoundedTermSource for StatevectorTermSource<'_> {
    fn num_terms(&self) -> usize {
        self.observable.terms.len()
    }

    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
        let pauli_term = self
            .observable
            .terms
            .get(term)
            .ok_or_else(|| RuntimeError::internal("observable term index out of range"))?;
        qrt_sim::sample_term_outcomes(
            self.circuit,
            pauli_term,
            count,
            &mut self.rng,
            self.kernel,
            self.limits,
            self.cancel,
        )
    }
}

/// Run the adaptive engine against a native state-vector circuit. The circuit
/// must be unitary-only and fully bound; observable width must match.
pub fn estimate_pauli_statevector(
    circuit: &Circuit,
    observable: &PauliSum,
    config: &AdaptiveEngineConfig,
    seed: u64,
    kernel: qrt_sim::KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<AdaptiveEngineReport> {
    if observable.num_qubits != circuit.qubits {
        return Err(RuntimeError::invalid(
            "observable width does not match circuit width",
        ));
    }
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before adaptive estimation",
        ));
    }
    let weights: Vec<f64> = observable
        .terms
        .iter()
        .map(|term| term.coefficient)
        .collect();
    let mut source = StatevectorTermSource::new(circuit, observable, seed, kernel, limits, cancel);
    run_adaptive(&mut source, &weights, config, Some(seed), cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_sim::Rng;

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

    impl BoundedTermSource for Bernoulli {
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

    fn config(stop_rule: StopRule, allocation: AllocationPolicy) -> AdaptiveEngineConfig {
        AdaptiveEngineConfig {
            epsilon: 2.0,
            confidence: 0.95,
            min_shots: 16,
            max_shots: 256,
            max_looks: 8,
            stop_rule,
            allocation,
            pilot_shots: 8,
            min_term_shots: 4,
        }
    }

    #[test]
    fn allocation_is_exact_deterministic_and_starves_no_term() {
        let importances = [4.0, 2.0, 1.0, 0.0];
        let first = allocate_cumulative(100, &importances, 2).unwrap();
        let second = allocate_cumulative(100, &importances, 2).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.iter().sum::<u64>(), 100);
        assert!(first.iter().all(|value| *value >= 2));
        assert!(first[0] > first[2]);
        let tiny = allocate_cumulative(4, &importances, 10).unwrap();
        assert_eq!(tiny, vec![1, 1, 1, 1]);
    }

    #[test]
    fn zero_operator_is_exact_without_draws() {
        let mut source = Bernoulli::new(vec![0.5], 1);
        let report = run_adaptive(
            &mut source,
            &[0.0],
            &config(
                StopRule::AnytimeConfidenceSequence,
                AllocationPolicy::Uniform,
            ),
            Some(1),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(report.target_met);
        assert_eq!(report.total_shots, 0);
        assert_eq!(report.stop_reason, "zero_operator_exact");
    }

    #[test]
    fn max_shots_and_deterministic_replay_are_reported() {
        let mut a = Bernoulli::new(vec![0.5, 0.2], 123);
        let mut b = Bernoulli::new(vec![0.5, 0.2], 123);
        let mut cfg = config(
            StopRule::AnytimeConfidenceSequence,
            AllocationPolicy::VarianceAware,
        );
        cfg.epsilon = 1e-9;
        let first =
            run_adaptive(&mut a, &[0.5, -0.5], &cfg, Some(123), &CancelToken::new()).unwrap();
        let second =
            run_adaptive(&mut b, &[0.5, -0.5], &cfg, Some(123), &CancelToken::new()).unwrap();
        assert_eq!(first, second);
        assert!(!first.target_met);
        assert_eq!(first.stop_reason, "max_shots_reached");
        assert_eq!(first.total_shots, 256);
        assert_eq!(first.samples + first.pilot_shots, first.total_shots);
        assert!(first.terms.iter().all(|term| term.samples >= 4));
    }

    #[test]
    fn anytime_sequence_covers_repeated_looks() {
        let alpha = 0.05;
        let truth = 0.2;
        let reps = 2000;
        let mut covered = 0;
        for rep in 0..reps {
            let mut source = Bernoulli::new(vec![(truth + 1.0) / 2.0], 9_000 + rep * 7919);
            let mut cfg = config(
                StopRule::AnytimeConfidenceSequence,
                AllocationPolicy::Uniform,
            );
            cfg.epsilon = 1e-9;
            cfg.confidence = 1.0 - alpha;
            cfg.min_shots = 8;
            cfg.max_shots = 128;
            cfg.max_looks = 5;
            let report =
                run_adaptive(&mut source, &[1.0], &cfg, None, &CancelToken::new()).unwrap();
            if report.lower <= truth && truth <= report.upper {
                covered += 1;
            }
        }
        let observed = covered as f64 / reps as f64;
        assert!(
            observed >= 0.93,
            "anytime coverage {observed} below predeclared lower bound"
        );
    }

    #[test]
    fn prespecified_look_union_bound_covers() {
        let alpha = 0.05;
        let truth = -0.4;
        let reps = 2000;
        let mut covered = 0;
        for rep in 0..reps {
            let mut source = Bernoulli::new(vec![(truth + 1.0) / 2.0], 17_000 + rep * 104_729);
            let mut cfg = config(StopRule::PrespecifiedLooks, AllocationPolicy::Uniform);
            cfg.epsilon = 1e-9;
            cfg.confidence = 1.0 - alpha;
            cfg.min_shots = 8;
            cfg.max_shots = 128;
            cfg.max_looks = 5;
            let report =
                run_adaptive(&mut source, &[1.0], &cfg, None, &CancelToken::new()).unwrap();
            if report.lower <= truth && truth <= report.upper {
                covered += 1;
            }
        }
        let observed = covered as f64 / reps as f64;
        assert!(
            observed >= 0.93,
            "prespecified-look coverage {observed} below predeclared lower bound"
        );
    }

    #[test]
    fn statevector_engine_replays_exactly_with_same_seed() {
        let mut circuit = Circuit::new(1, 0);
        circuit.add_gate(qrt_core::Gate::H, &[0]).unwrap();
        let observable = PauliSum::parse("Z", 1, None).unwrap();
        let mut cfg = config(
            StopRule::AnytimeConfidenceSequence,
            AllocationPolicy::VarianceAware,
        );
        cfg.epsilon = 0.25;
        cfg.max_shots = 1024;
        let first = estimate_pauli_statevector(
            &circuit,
            &observable,
            &cfg,
            20261129,
            qrt_sim::KernelMode::Reference,
            &Limits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        let second = estimate_pauli_statevector(
            &circuit,
            &observable,
            &cfg,
            20261129,
            qrt_sim::KernelMode::Reference,
            &Limits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(first, second);
        let third = estimate_pauli_statevector(
            &circuit,
            &observable,
            &cfg,
            20261130,
            qrt_sim::KernelMode::Reference,
            &Limits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_ne!(first.looks, third.looks);
    }

    #[test]
    fn cancellation_and_bad_config_fail_typed() {
        let token = CancelToken::new();
        token.cancel();
        let mut source = Bernoulli::new(vec![0.5], 1);
        let err = run_adaptive(
            &mut source,
            &[1.0],
            &config(StopRule::FixedN, AllocationPolicy::Uniform),
            None,
            &token,
        )
        .unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Cancelled);
        let mut cfg = config(StopRule::FixedN, AllocationPolicy::VarianceAware);
        cfg.pilot_shots = 1;
        assert!(cfg.validate(1).is_err());
        let mut cfg = config(StopRule::FixedN, AllocationPolicy::Uniform);
        cfg.max_shots = 0;
        assert!(cfg.validate(1).is_err());
    }
}
