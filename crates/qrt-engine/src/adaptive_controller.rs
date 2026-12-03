//! Production adaptive allocation/confidence controller.
//!
//! This module wraps the verified interval mathematics in [`crate::adaptive`]
//! and adds the operational pieces required for a production controller:
//!
//! * the initial pilot is estimated once and excluded from inference;
//! * only *future* independent production draws are replanned, using current
//!   per-term variance/marginal-information estimates (the already-executed
//!   batches are never rerun or rescored);
//! * the shot reservation is an upper bound, never a target to exceed;
//! * per-batch planning/interval overhead is measured separately from the
//!   psychological cost of drawing shots;
//! * target precision, maximum-shots exhaustion, drift-suspected data and
//!   unknown systematic bias are reported as separate outcomes; and
//! * a fixed-N / predeclared-look / anytime-valid interval family is used
//!   without recycling a fixed-N interval at a data-dependent stopping time.
//!
//! Predictable variance-based allocation and predictable early stopping do not
//! invalidate the interval guarantees under the stated independence and
//! bounded-outcome assumptions: the look schedule is declared before execution,
//! the per-term sampling times are stopping times in the joint filtration, and
//! pilot data never enter the estimator. If drift is detected the controller
//! suspends its confidence claim instead of pretending the exchangeability
//! assumption still holds.

use std::time::Instant;

use serde::{Deserialize, Serialize};

use qrt_core::{CancelToken, Expectation, Interval, Result, RuntimeError};

use crate::adaptive::{
    allocate_cumulative, compose_interval, look_caps, AllocationPolicy, BoundedTermSource, StopRule,
};

pub const CONTROLLER_SCHEMA_VERSION: u32 = 1;
pub const CONTROLLER_VERSION: &str = "adaptive-controller/1";
const MAX_SHOTS_CEILING: u64 = 100_000_000;
const MAX_CHUNK: usize = 1 << 16;
const MIN_DRIFT_SEGMENT: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttainmentStatus {
    /// The requested half-width was reached with a valid interval family.
    PrecisionAttained,
    /// The reserved shot budget was exhausted before the target was reached.
    MaxShotsReached,
    /// The controller stopped because batch means drifted outside the declared
    /// exchangeability assumption; no coverage claim is made.
    DriftSuspected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystematicBiasStatus {
    /// A caller supplied a defensible simultaneous bias bound.
    DeclaredBound,
    /// No bias bound is available. The sampling interval is not a total-error
    /// bound and must not be presented as one.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerConfig {
    pub epsilon: f64,
    pub confidence: f64,
    pub min_shots: u64,
    pub max_shots: u64,
    pub max_looks: usize,
    pub pilot_shots: u64,
    pub min_term_shots: u64,
    pub stop_rule: StopRule,
    pub allocation: AllocationPolicy,
    /// Recompute the future cumulative allocation from current variance
    /// estimates after every look. Already-drawn production samples are never
    /// discarded or reused under a different estimand.
    pub replan_variance: bool,
    /// Declared (not measured) planning/interval overhead per batch. The actual
    /// measured controller overhead is reported separately.
    pub predicted_batch_overhead_millis: f64,
    /// Minimum per-segment sample size used by the drift diagnostic.
    pub drift_window: u64,
    /// Absolute batch-mean shift that suspends the confidence claim.
    pub drift_threshold: f64,
    /// Optional simultaneous bound on systematic bias per unit weight.
    pub systematic_bias_bound: Option<f64>,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            epsilon: 0.02,
            confidence: 0.95,
            min_shots: 64,
            max_shots: 50_000,
            max_looks: 16,
            pilot_shots: 32,
            min_term_shots: 16,
            stop_rule: StopRule::AnytimeConfidenceSequence,
            allocation: AllocationPolicy::VarianceAware,
            replan_variance: true,
            predicted_batch_overhead_millis: 0.0,
            drift_window: 64,
            drift_threshold: 0.75,
            systematic_bias_bound: None,
        }
    }
}

impl ControllerConfig {
    pub fn from_engine(engine: &crate::adaptive::AdaptiveEngineConfig) -> Self {
        Self {
            epsilon: engine.epsilon,
            confidence: engine.confidence,
            min_shots: engine.min_shots,
            max_shots: engine.max_shots,
            max_looks: engine.max_looks,
            pilot_shots: engine.pilot_shots,
            min_term_shots: engine.min_term_shots,
            stop_rule: engine.stop_rule,
            allocation: engine.allocation,
            replan_variance: matches!(engine.allocation, AllocationPolicy::VarianceAware),
            ..Self::default()
        }
    }

    pub fn validate(&self, num_terms: usize) -> Result<()> {
        if !self.epsilon.is_finite() || self.epsilon <= 0.0 {
            return Err(RuntimeError::invalid(
                "controller epsilon must be finite and positive",
            ));
        }
        if !(self.confidence > 0.0 && self.confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "controller confidence must be in (0, 1)",
            ));
        }
        if self.min_shots == 0 || self.max_shots == 0 || self.min_shots > self.max_shots {
            return Err(RuntimeError::invalid("controller shot bounds are invalid"));
        }
        if self.max_shots > MAX_SHOTS_CEILING {
            return Err(RuntimeError::budget(
                "controller max_shots is unreasonably large",
            ));
        }
        if self.max_looks == 0 || self.max_looks > 4096 {
            return Err(RuntimeError::invalid(
                "controller max_looks is outside a safe range",
            ));
        }
        if num_terms == 0 {
            return Err(RuntimeError::invalid("observable has no terms"));
        }
        if self.max_shots < num_terms as u64 {
            return Err(RuntimeError::budget(
                "controller shot budget cannot give every term one sample",
            ));
        }
        if self.pilot_shots > 0 && self.pilot_shots < 2 {
            return Err(RuntimeError::invalid(
                "controller pilot requires at least two draws per term",
            ));
        }
        if self.pilot_shots > 0 && self.min_term_shots == 0 {
            return Err(RuntimeError::invalid(
                "controller pilot requires a positive per-term floor",
            ));
        }
        if self.pilot_shots > 0 {
            let pilot_total = (num_terms as u64)
                .checked_mul(self.pilot_shots)
                .ok_or_else(|| RuntimeError::budget("controller pilot count overflows"))?;
            let remaining = self
                .max_shots
                .checked_sub(pilot_total)
                .ok_or_else(|| RuntimeError::budget("controller pilot consumes the reservation"))?;
            if remaining < num_terms as u64 {
                return Err(RuntimeError::budget(
                    "controller pilot leaves too few production samples",
                ));
            }
        }
        if !self.predicted_batch_overhead_millis.is_finite()
            || self.predicted_batch_overhead_millis < 0.0
        {
            return Err(RuntimeError::invalid(
                "controller predicted batch overhead must be finite and nonnegative",
            ));
        }
        if self.drift_window < MIN_DRIFT_SEGMENT || self.drift_window > 1_000_000 {
            return Err(RuntimeError::invalid(
                "controller drift window is outside a safe range",
            ));
        }
        if !(self.drift_threshold.is_finite()
            && self.drift_threshold > 0.0
            && self.drift_threshold <= 2.0)
        {
            return Err(RuntimeError::invalid(
                "controller drift threshold must be in (0, 2]",
            ));
        }
        if let Some(bound) = self.systematic_bias_bound {
            if !bound.is_finite() || bound < 0.0 {
                return Err(RuntimeError::invalid(
                    "controller systematic bias bound must be finite and nonnegative",
                ));
            }
        }
        Ok(())
    }
}

/// Parse controller options from the existing backend-option map. `Ok(None)`
/// means the caller retains the pre-existing adaptive engine path.
pub fn controller_config_from_options(
    epsilon: f64,
    confidence: f64,
    max_shots: u64,
    min_shots: u64,
    max_looks: usize,
    options: &std::collections::BTreeMap<String, String>,
) -> Result<Option<ControllerConfig>> {
    let controller_keys = [
        "adaptive_controller",
        "adaptive_batch_overhead_ms",
        "adaptive_replan_variance",
        "adaptive_drift_threshold",
        "adaptive_drift_window",
        "adaptive_bias_bound",
    ];
    let present = controller_keys
        .iter()
        .filter(|key| options.contains_key(**key))
        .count();
    if present == 0 {
        return Ok(None);
    }
    let enabled = match options.get("adaptive_controller").map(String::as_str) {
        Some("production") | Some("on") | Some("enabled") | Some("true") => true,
        Some("off") | Some("disabled") | Some("false") => false,
        Some(other) => {
            return Err(RuntimeError::unsupported(format!(
                "unknown adaptive controller mode '{other}'"
            )))
        }
        None => {
            return Err(RuntimeError::invalid(
                "adaptive controller options require adaptive_controller=production|off",
            ))
        }
    };
    if !enabled {
        return Ok(None);
    }
    let engine = crate::adaptive::config_from_options(
        epsilon, confidence, max_shots, min_shots, max_looks, options,
    )?
    .ok_or_else(|| RuntimeError::internal("controller options produced no engine config"))?;
    let mut config = ControllerConfig::from_engine(&engine);
    config.replan_variance = true;
    if let Some(value) = options.get("adaptive_replan_variance") {
        config.replan_variance = parse_bool(value, "adaptive_replan_variance")?;
    }
    if let Some(value) = options.get("adaptive_batch_overhead_ms") {
        let parsed: f64 = value.parse().map_err(|_| {
            RuntimeError::invalid("adaptive_batch_overhead_ms must be a nonnegative number")
        })?;
        config.predicted_batch_overhead_millis = parsed;
    }
    if let Some(value) = options.get("adaptive_drift_threshold") {
        config.drift_threshold = value
            .parse()
            .map_err(|_| RuntimeError::invalid("adaptive_drift_threshold must be a number"))?;
    }
    if let Some(value) = options.get("adaptive_drift_window") {
        config.drift_window = value.parse().map_err(|_| {
            RuntimeError::invalid("adaptive_drift_window must be a positive integer")
        })?;
    }
    if let Some(value) = options.get("adaptive_bias_bound") {
        config.systematic_bias_bound = Some(value.parse().map_err(|_| {
            RuntimeError::invalid("adaptive_bias_bound must be a nonnegative number")
        })?);
    }
    config.validate(1)?;
    Ok(Some(config))
}

fn parse_bool(value: &str, name: &str) -> Result<bool> {
    match value {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => Err(RuntimeError::invalid(format!(
            "{name} must be a boolean, got '{other}'"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerBatch {
    pub index: usize,
    pub cumulative_shots: u64,
    pub new_shots: u64,
    pub allocation_mode: String,
    pub value: f64,
    pub lower: f64,
    pub upper: f64,
    pub half_width: f64,
    pub target_met: bool,
    /// Actual wall-clock time spent in allocation and interval composition for
    /// this batch, excluding shot generation/execution.
    pub overhead_seconds: f64,
    /// Largest absolute per-term batch-mean shift detected in this batch.
    pub drift_shift: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerTerm {
    pub index: usize,
    pub weight: f64,
    pub pilot_samples: u64,
    pub production_samples: u64,
    pub mean: Option<f64>,
    pub sample_variance: Option<f64>,
    pub lower: f64,
    pub upper: f64,
    pub half_width: f64,
    pub alpha: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriftEvidence {
    pub status: String,
    pub events: u64,
    pub largest_shift: Option<f64>,
    pub threshold: f64,
    pub window: u64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystematicBiasEvidence {
    pub status: SystematicBiasStatus,
    pub declared_bound: Option<f64>,
    pub weight_bound: f64,
    pub worst_case_bias: Option<f64>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerOverhead {
    pub batches: u64,
    pub predicted_seconds: f64,
    pub measured_seconds: f64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerReport {
    pub schema_version: u32,
    pub controller_version: String,
    pub value: f64,
    pub lower: f64,
    pub upper: f64,
    pub half_width: f64,
    pub epsilon: f64,
    pub confidence: f64,
    pub attainment: AttainmentStatus,
    pub target_met: bool,
    pub claims_confidence: bool,
    pub stop_reason: String,
    pub stop_rule: StopRule,
    pub allocation: AllocationPolicy,
    pub replan_variance: bool,
    pub reserved_shots: u64,
    pub pilot_shots: u64,
    pub production_shots: u64,
    pub total_shots: u64,
    pub samples: u64,
    pub weight_bound: f64,
    pub alpha_spent: f64,
    pub seed: Option<u64>,
    pub batches: Vec<ControllerBatch>,
    pub terms: Vec<ControllerTerm>,
    pub drift: DriftEvidence,
    pub systematic_bias: SystematicBiasEvidence,
    pub overhead: ControllerOverhead,
    pub assumptions: String,
}

impl ControllerReport {
    pub fn to_expectation(&self, num_terms: usize) -> Result<Expectation> {
        let interval = Interval::new(self.lower, self.upper, self.confidence)?;
        let mut expectation = Expectation::sampled(
            self.value,
            interval,
            format!(
                "{}:{}; attainment={:?}",
                CONTROLLER_VERSION,
                self.stop_rule.as_str(),
                self.attainment
            ),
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

struct DriftTracker {
    previous_mean: Vec<Option<f64>>,
    previous_samples: Vec<u64>,
    events: u64,
    largest: Option<f64>,
    window: u64,
    threshold: f64,
}

impl DriftTracker {
    fn new(terms: usize, window: u64, threshold: f64) -> Self {
        Self {
            previous_mean: vec![None; terms],
            previous_samples: vec![0; terms],
            events: 0,
            largest: None,
            window,
            threshold,
        }
    }

    fn inspect(&mut self, term: usize, batch_mean: f64, batch_samples: u64) -> Option<f64> {
        let previous = self.previous_mean[term];
        let previous_samples = self.previous_samples[term];
        let shift = previous.map(|previous| (batch_mean - previous).abs());
        if let (Some(shift), true, true) = (
            shift,
            previous_samples >= self.window,
            batch_samples >= self.window,
        ) {
            self.largest = Some(self.largest.map_or(shift, |value| value.max(shift)));
            if shift > self.threshold {
                self.events = self.events.saturating_add(1);
                return Some(shift);
            }
        }
        None
    }

    fn commit(&mut self, term: usize, overall_mean: f64, overall_samples: u64) {
        self.previous_mean[term] = Some(overall_mean);
        self.previous_samples[term] = overall_samples;
    }
}

/// Run the production controller against an independent bounded outcome source.
pub fn run_controlled<S: BoundedTermSource>(
    source: &mut S,
    weights: &[f64],
    config: &ControllerConfig,
    seed: Option<u64>,
    reserved_shots: u64,
    cancel: &CancelToken,
) -> Result<ControllerReport> {
    config.validate(weights.len())?;
    if source.num_terms() != weights.len() {
        return Err(RuntimeError::invalid(
            "controlled source term count does not match observable weights",
        ));
    }
    if reserved_shots == 0 {
        return Err(RuntimeError::budget(
            "controlled estimation requires a positive shot reservation",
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
    let reserved = config.max_shots.min(reserved_shots);
    if weight_bound == 0.0 {
        return Ok(zero_report(config, seed, reserved, weight_bound));
    }

    let terms = weights.len();
    let alpha = 1.0 - config.confidence;
    let budget = reserved;
    if budget < terms as u64 {
        return Err(RuntimeError::budget(
            "controlled reservation cannot give every term one sample",
        ));
    }

    let use_pilot = config.pilot_shots > 0
        && (matches!(config.allocation, AllocationPolicy::VarianceAware) || config.replan_variance);
    let mut pilot_counts = vec![0u64; terms];
    let mut pilot_variances = vec![1.0f64; terms];
    let mut pilot_importances = vec![1.0f64; terms];

    if use_pilot {
        let mut pilot_sums = vec![0.0f64; terms];
        let mut pilot_sums_sq = vec![0.0f64; terms];
        for term in 0..terms {
            draw_batch(
                source,
                term,
                config.pilot_shots,
                &mut pilot_sums,
                &mut pilot_sums_sq,
                &mut pilot_counts,
                cancel,
            )?;
            let n = pilot_counts[term] as f64;
            if pilot_counts[term] >= 2 {
                let mean = pilot_sums[term] / n;
                pilot_variances[term] =
                    ((pilot_sums_sq[term] - n * mean * mean).max(0.0)) / (n - 1.0);
                let importance = weights[term].abs() * pilot_variances[term].sqrt();
                pilot_importances[term] = if importance.is_finite() && importance > 0.0 {
                    importance
                } else {
                    0.0
                };
            }
        }
        if pilot_importances.iter().all(|value| *value <= 0.0) {
            pilot_importances = vec![1.0; terms];
        }
    }
    let pilot_total = pilot_counts.iter().try_fold(0u64, |acc, count| {
        acc.checked_add(*count)
            .ok_or_else(|| RuntimeError::budget("controller pilot count overflow"))
    })?;
    let production_budget = budget
        .checked_sub(pilot_total)
        .ok_or_else(|| RuntimeError::budget("controller pilot consumed the reservation"))?;
    if production_budget < terms as u64 {
        return Err(RuntimeError::budget(
            "controlled reservation leaves too few production samples",
        ));
    }
    let production_min = config
        .min_shots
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

    let mut term_sums = vec![0.0f64; terms];
    let mut term_sums_sq = vec![0.0f64; terms];
    let mut term_counts = vec![0u64; terms];
    let mut previous_targets = vec![0u64; terms];
    let mut batches = Vec::with_capacity(caps.len());
    let mut drift = DriftTracker::new(terms, config.drift_window, config.drift_threshold);
    let mut value = 0.0f64;
    let mut lower = -weight_bound;
    let mut upper = weight_bound;
    let mut half = f64::INFINITY;
    let mut target_met = false;
    let mut drift_suspected = false;
    let mut measured_overhead = 0.0f64;
    let mut batch_index = 0usize;

    for cap in caps {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("controlled estimation cancelled"));
        }
        let allocation_started = Instant::now();
        let (importances, allocation_mode) = if config.replan_variance {
            let mut updated = Vec::with_capacity(terms);
            let mut any_production = false;
            for term in 0..terms {
                let variance = if term_counts[term] >= 2 {
                    any_production = true;
                    let n = term_counts[term] as f64;
                    let mean = term_sums[term] / n;
                    ((term_sums_sq[term] - n * mean * mean).max(0.0)) / (n - 1.0)
                } else if pilot_counts[term] >= 2 {
                    pilot_variances[term]
                } else {
                    1.0
                };
                let importance = weights[term].abs() * (variance.max(0.0) + 1e-6).sqrt();
                updated.push(if importance.is_finite() && importance > 0.0 {
                    importance
                } else {
                    0.0
                });
            }
            if updated.iter().all(|value| *value <= 0.0) {
                (vec![1.0; terms], "uniform_fallback".to_string())
            } else if any_production {
                (updated, "variance_replanned".to_string())
            } else {
                (updated, "pilot_informed".to_string())
            }
        } else if matches!(config.allocation, AllocationPolicy::VarianceAware) {
            (pilot_importances.clone(), "pilot_fixed".to_string())
        } else {
            (vec![1.0; terms], "uniform".to_string())
        };
        let targets = allocate_cumulative(cap, &importances, config.min_term_shots)?;
        let allocation_seconds = allocation_started.elapsed().as_secs_f64();

        let mut batch_shift: Option<f64> = None;
        for term in 0..terms {
            let delta = targets[term]
                .checked_sub(previous_targets[term])
                .ok_or_else(|| RuntimeError::internal("controller allocation went backwards"))?;
            if delta == 0 {
                continue;
            }
            let prior_mean = if term_counts[term] > 0 {
                Some(term_sums[term] / term_counts[term] as f64)
            } else {
                None
            };
            let prior_count = term_counts[term];
            let (batch_sum, batch_n) = draw_batch(
                source,
                term,
                delta,
                &mut term_sums,
                &mut term_sums_sq,
                &mut term_counts,
                cancel,
            )?;
            if batch_n > 0 {
                let batch_mean = batch_sum / batch_n as f64;
                if let Some(shift) = drift.inspect(term, batch_mean, batch_n) {
                    batch_shift = Some(batch_shift.map_or(shift, |value| value.max(shift)));
                }
            }
            if let Some(mean) = prior_mean {
                drift.commit(term, mean, prior_count);
            }
        }
        previous_targets = targets;
        let interval_started = Instant::now();
        let (new_value, new_lower, new_upper, new_half, _empty) = compose_interval(
            weights,
            &term_sums,
            &term_counts,
            alpha,
            config.stop_rule,
            looks_declared,
            weight_bound,
        )?;
        let interval_seconds = interval_started.elapsed().as_secs_f64();
        measured_overhead += allocation_seconds + interval_seconds;
        value = new_value;
        lower = new_lower;
        upper = new_upper;
        half = new_half;
        target_met = half <= config.epsilon;
        let samples = sum_u64(&term_counts)?;
        batches.push(ControllerBatch {
            index: batch_index,
            cumulative_shots: samples,
            new_shots: samples.saturating_sub(
                batches
                    .last()
                    .map(|batch: &ControllerBatch| batch.cumulative_shots)
                    .unwrap_or(0),
            ),
            allocation_mode,
            value,
            lower,
            upper,
            half_width: half,
            target_met,
            overhead_seconds: allocation_seconds + interval_seconds,
            drift_shift: batch_shift,
        });
        batch_index += 1;
        if batch_shift.is_some() {
            drift_suspected = true;
            break;
        }
        if target_met {
            break;
        }
    }

    let samples = sum_u64(&term_counts)?;
    if samples == 0 {
        return Err(RuntimeError::internal(
            "controller finished without production samples",
        ));
    }
    let total_shots = pilot_total
        .checked_add(samples)
        .ok_or_else(|| RuntimeError::budget("controller shot count overflow"))?;
    let (lowers, uppers, halfs, _empty) = crate::adaptive::term_intervals(
        &term_sums,
        &term_counts,
        alpha,
        config.stop_rule,
        looks_declared,
    )?;
    let mut term_records = Vec::with_capacity(terms);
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
        term_records.push(ControllerTerm {
            index: term,
            weight: weights[term],
            pilot_samples: pilot_counts[term],
            production_samples: term_counts[term],
            mean,
            sample_variance: variance,
            lower: lowers[term],
            upper: uppers[term],
            half_width: halfs[term],
            alpha: alpha / terms as f64,
        });
    }
    let attainment = if drift_suspected {
        AttainmentStatus::DriftSuspected
    } else if target_met {
        AttainmentStatus::PrecisionAttained
    } else {
        AttainmentStatus::MaxShotsReached
    };
    let claims_confidence = !drift_suspected;
    let stop_reason = if drift_suspected {
        "drift_suspected_confidence_suspended".to_string()
    } else if target_met {
        "target_reached".to_string()
    } else if config.stop_rule == StopRule::FixedN {
        "fixed_n_complete_target_unmet".to_string()
    } else {
        "max_shots_reached".to_string()
    };
    let (bias_status, worst_case_bias) = match config.systematic_bias_bound {
        Some(bound) => (
            SystematicBiasStatus::DeclaredBound,
            Some(weight_bound * bound),
        ),
        None => (SystematicBiasStatus::Unknown, None),
    };
    let systematic_bias = SystematicBiasEvidence {
        status: bias_status,
        declared_bound: config.systematic_bias_bound,
        weight_bound,
        worst_case_bias,
        note: match bias_status {
            SystematicBiasStatus::DeclaredBound => {
                "The sampling interval is widened only by the declared bias bound; the declaration and its defensibility remain the caller's responsibility."
                    .to_string()
            }
            SystematicBiasStatus::Unknown => {
                "Sampling uncertainty is quantified but hardware/systematic bias is unknown; no total-error guarantee is made."
                    .to_string()
            }
        },
    };
    let overhead = ControllerOverhead {
        batches: batches.len() as u64,
        predicted_seconds: config.predicted_batch_overhead_millis * batches.len() as f64 / 1000.0,
        measured_seconds: measured_overhead,
        note: "Measured overhead is allocation and interval composition only; shot generation/execution time is excluded and is not a provider-queue claim."
            .to_string(),
    };
    let drift_report = DriftEvidence {
        status: if drift_suspected {
            "suspected_exchangeability_violation".to_string()
        } else if drift.events > 0 {
            "events_below_stop_threshold".to_string()
        } else {
            "stable".to_string()
        },
        events: drift.events,
        largest_shift: drift.largest,
        threshold: config.drift_threshold,
        window: config.drift_window,
        note: "The drift diagnostic compares independent batch means with previous cumulative means. It can miss correlated or gradual drift; detection suspends the confidence claim instead of silently keeping it."
            .to_string(),
    };
    let assumptions = format!(
        "Independent bounded outcomes in [-1, 1] under one declared execution distribution; {} with {} declared look(s); per-term alpha={:.6e}; pilot samples excluded from inference; future allocations may be replanned from prior production variance but already-drawn samples are never rerun; weighted interval composition is conservative.",
        config.stop_rule.as_str(),
        looks_declared as u64,
        alpha / terms as f64
    );
    Ok(ControllerReport {
        schema_version: CONTROLLER_SCHEMA_VERSION,
        controller_version: CONTROLLER_VERSION.to_string(),
        value,
        lower,
        upper,
        half_width: half,
        epsilon: config.epsilon,
        confidence: config.confidence,
        attainment,
        target_met,
        claims_confidence,
        stop_reason,
        stop_rule: config.stop_rule,
        allocation: config.allocation,
        replan_variance: config.replan_variance,
        reserved_shots: budget,
        pilot_shots: pilot_total,
        production_shots: samples,
        total_shots,
        samples,
        weight_bound,
        alpha_spent: alpha,
        seed,
        batches,
        terms: term_records,
        drift: drift_report,
        systematic_bias,
        overhead,
        assumptions,
    })
}

fn zero_report(
    config: &ControllerConfig,
    seed: Option<u64>,
    reserved: u64,
    weight_bound: f64,
) -> ControllerReport {
    ControllerReport {
        schema_version: CONTROLLER_SCHEMA_VERSION,
        controller_version: CONTROLLER_VERSION.to_string(),
        value: 0.0,
        lower: 0.0,
        upper: 0.0,
        half_width: 0.0,
        epsilon: config.epsilon,
        confidence: config.confidence,
        attainment: AttainmentStatus::PrecisionAttained,
        target_met: true,
        claims_confidence: true,
        stop_reason: "zero_operator_exact".to_string(),
        stop_rule: config.stop_rule,
        allocation: config.allocation,
        replan_variance: config.replan_variance,
        reserved_shots: reserved,
        pilot_shots: 0,
        production_shots: 0,
        total_shots: 0,
        samples: 0,
        weight_bound,
        alpha_spent: 0.0,
        seed,
        batches: Vec::new(),
        terms: Vec::new(),
        drift: DriftEvidence {
            status: "not_applicable".to_string(),
            events: 0,
            largest_shift: None,
            threshold: config.drift_threshold,
            window: config.drift_window,
            note: "The weighted Pauli operator is exactly zero.".to_string(),
        },
        systematic_bias: SystematicBiasEvidence {
            status: SystematicBiasStatus::DeclaredBound,
            declared_bound: Some(0.0),
            weight_bound,
            worst_case_bias: Some(0.0),
            note: "Exact zero operator.".to_string(),
        },
        overhead: ControllerOverhead {
            batches: 0,
            predicted_seconds: 0.0,
            measured_seconds: 0.0,
            note: "No sampling was required.".to_string(),
        },
        assumptions: "The weighted Pauli operator is exactly zero.".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_batch<S: BoundedTermSource>(
    source: &mut S,
    term: usize,
    count: u64,
    sums: &mut [f64],
    sums_sq: &mut [f64],
    counts: &mut [u64],
    cancel: &CancelToken,
) -> Result<(f64, u64)> {
    if count == 0 {
        return Ok((0.0, 0));
    }
    let mut remaining = u64_to_usize(count)?;
    let mut batch_sum = 0.0f64;
    let mut batch_count = 0u64;
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("controlled estimation cancelled"));
        }
        let chunk = remaining.min(MAX_CHUNK);
        let outcomes = source.draw(term, chunk)?;
        if outcomes.len() != chunk {
            return Err(RuntimeError::internal(
                "controlled source returned a wrong batch size",
            ));
        }
        for outcome in outcomes {
            if !outcome.is_finite() || outcome.abs() > 1.0 + 1e-12 {
                return Err(RuntimeError::internal(
                    "controlled source returned a value outside [-1, 1]",
                ));
            }
            sums[term] += outcome;
            sums_sq[term] += outcome * outcome;
            batch_sum += outcome;
        }
        counts[term] = counts[term]
            .checked_add(chunk as u64)
            .ok_or_else(|| RuntimeError::budget("controlled sample count overflow"))?;
        batch_count = batch_count
            .checked_add(chunk as u64)
            .ok_or_else(|| RuntimeError::budget("controlled batch count overflow"))?;
        remaining -= chunk;
    }
    if !sums[term].is_finite() || !sums_sq[term].is_finite() || !batch_sum.is_finite() {
        return Err(RuntimeError::internal(
            "controlled running sums became non-finite",
        ));
    }
    Ok((batch_sum, batch_count))
}

fn u64_to_usize(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| RuntimeError::budget("sample count exceeds usize"))
}

fn sum_u64(values: &[u64]) -> Result<u64> {
    values.iter().try_fold(0u64, |acc, value| {
        acc.checked_add(*value)
            .ok_or_else(|| RuntimeError::budget("controller sample count overflow"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::{run_adaptive, AdaptiveEngineConfig};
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
            let p = self
                .probabilities
                .get(term)
                .copied()
                .ok_or_else(|| RuntimeError::internal("synthetic term index out of range"))?;
            Ok((0..count)
                .map(|_| if self.rng.next_f64() < p { 1.0 } else { -1.0 })
                .collect())
        }
    }

    fn config(stop_rule: StopRule, allocation: AllocationPolicy) -> ControllerConfig {
        ControllerConfig {
            epsilon: 2.0,
            confidence: 0.95,
            min_shots: 16,
            max_shots: 256,
            max_looks: 8,
            pilot_shots: 8,
            min_term_shots: 4,
            stop_rule,
            allocation,
            replan_variance: true,
            predicted_batch_overhead_millis: 0.25,
            drift_window: 16,
            drift_threshold: 0.9,
            systematic_bias_bound: None,
        }
    }

    #[test]
    fn zero_operator_is_exact_and_respects_reservation() {
        let mut source = Bernoulli::new(vec![0.5], 1);
        let report = run_controlled(
            &mut source,
            &[0.0],
            &config(
                StopRule::AnytimeConfidenceSequence,
                AllocationPolicy::VarianceAware,
            ),
            Some(1),
            128,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(report.attainment, AttainmentStatus::PrecisionAttained);
        assert_eq!(report.total_shots, 0);
        assert_eq!(report.reserved_shots, 128);
        assert_eq!(report.stop_reason, "zero_operator_exact");
    }

    #[test]
    fn replays_deterministically_and_records_batches_and_overhead() {
        let mut first_source = Bernoulli::new(vec![0.7, 0.2], 7);
        let mut second_source = Bernoulli::new(vec![0.7, 0.2], 7);
        let mut first_config = config(
            StopRule::AnytimeConfidenceSequence,
            AllocationPolicy::VarianceAware,
        );
        first_config.epsilon = 1e-9;
        first_config.max_shots = 512;
        let first = run_controlled(
            &mut first_source,
            &[0.6, -0.4],
            &first_config,
            Some(7),
            512,
            &CancelToken::new(),
        )
        .unwrap();
        let second = run_controlled(
            &mut second_source,
            &[0.6, -0.4],
            &first_config,
            Some(7),
            512,
            &CancelToken::new(),
        )
        .unwrap();
        let mut first_logical = first.clone();
        let mut second_logical = second.clone();
        first_logical.overhead.measured_seconds = 0.0;
        second_logical.overhead.measured_seconds = 0.0;
        for batch in first_logical.batches.iter_mut() {
            batch.overhead_seconds = 0.0;
        }
        for batch in second_logical.batches.iter_mut() {
            batch.overhead_seconds = 0.0;
        }
        assert_eq!(first_logical, second_logical);
        assert!(first.overhead.measured_seconds >= 0.0);
        assert_eq!(first.total_shots, 512);
        assert_eq!(first.attainment, AttainmentStatus::MaxShotsReached);
        assert!(!first.target_met);
        assert!(first.claims_confidence);
        assert_eq!(first.systematic_bias.status, SystematicBiasStatus::Unknown);
        assert_eq!(
            first.pilot_shots + first.production_shots,
            first.total_shots
        );
        assert!(!first.batches.is_empty());
        assert!(first.batches.iter().all(|batch| batch.new_shots > 0));
        assert_eq!(
            first
                .batches
                .iter()
                .map(|batch| batch.new_shots)
                .sum::<u64>(),
            first.production_shots
        );
        assert!(first.overhead.measured_seconds >= 0.0);
        assert!(first.overhead.predicted_seconds > 0.0);
        assert_eq!(first.overhead.batches, first.batches.len() as u64);
        assert!(first.terms.iter().all(|term| term.production_samples >= 4));
    }

    #[test]
    fn budget_exhaustion_is_reported_and_never_exceeds_reservation() {
        let mut source = Bernoulli::new(vec![0.5, 0.5, 0.5], 11);
        let mut cfg = config(StopRule::PrespecifiedLooks, AllocationPolicy::VarianceAware);
        cfg.min_shots = 32;
        cfg.max_shots = 200;
        let report = run_controlled(
            &mut source,
            &[1.0, 1.0, 1.0],
            &cfg,
            Some(11),
            150,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(report.reserved_shots <= 150);
        assert!(report.total_shots <= 150);
        assert_eq!(report.attainment, AttainmentStatus::MaxShotsReached);
        assert_eq!(report.stop_reason, "max_shots_reached");
    }

    #[test]
    fn drift_detection_suspends_confidence_instead_of_claiming_coverage() {
        struct Drifting {
            rng: Rng,
            term: usize,
            draw: u64,
        }
        impl BoundedTermSource for Drifting {
            fn num_terms(&self) -> usize {
                1
            }
            fn draw(&mut self, _term: usize, count: usize) -> Result<Vec<f64>> {
                let mut out = Vec::with_capacity(count);
                for _ in 0..count {
                    self.draw += 1;
                    let p = if self.draw < 64 { 0.1 } else { 0.9 };
                    out.push(if self.rng.next_f64() < p { 1.0 } else { -1.0 });
                }
                self.term += count;
                let _ = self.term;
                Ok(out)
            }
        }
        let mut source = Drifting {
            rng: Rng::from_seed(2026),
            term: 0,
            draw: 0,
        };
        let mut cfg = config(
            StopRule::AnytimeConfidenceSequence,
            AllocationPolicy::Uniform,
        );
        cfg.epsilon = 1e-9;
        cfg.pilot_shots = 0;
        cfg.min_shots = 32;
        cfg.max_shots = 2048;
        cfg.min_term_shots = 1;
        cfg.drift_window = 16;
        cfg.drift_threshold = 0.5;
        let report = run_controlled(
            &mut source,
            &[1.0],
            &cfg,
            Some(2026),
            2048,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(report.attainment, AttainmentStatus::DriftSuspected);
        assert!(!report.claims_confidence);
        assert!(report.drift.events > 0);
        assert!(report.stop_reason.contains("drift_suspected"));
    }

    #[test]
    fn block_correlated_source_is_flagged_instead_of_claiming_independence() {
        struct BlockCorrelated {
            draw: u64,
        }
        impl BoundedTermSource for BlockCorrelated {
            fn num_terms(&self) -> usize {
                1
            }
            fn draw(&mut self, _term: usize, count: usize) -> Result<Vec<f64>> {
                let mut out = Vec::with_capacity(count);
                for _ in 0..count {
                    self.draw += 1;
                    out.push(if (self.draw / 32) % 2 == 0 { 1.0 } else { -1.0 });
                }
                Ok(out)
            }
        }
        let mut source = BlockCorrelated { draw: 0 };
        let mut cfg = config(
            StopRule::AnytimeConfidenceSequence,
            AllocationPolicy::Uniform,
        );
        cfg.epsilon = 1e-9;
        cfg.pilot_shots = 0;
        cfg.min_shots = 32;
        cfg.max_shots = 2048;
        cfg.min_term_shots = 1;
        cfg.drift_window = 16;
        cfg.drift_threshold = 0.5;
        let report = run_controlled(
            &mut source,
            &[1.0],
            &cfg,
            Some(11),
            2048,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(report.attainment, AttainmentStatus::DriftSuspected);
        assert!(!report.claims_confidence);
        assert!(report.drift.events > 0);
    }

    #[test]
    fn bias_status_is_explicit_and_declared_bound_scales_with_weight_bound() {
        let mut source = Bernoulli::new(vec![0.5], 5);
        let mut cfg = config(StopRule::FixedN, AllocationPolicy::Uniform);
        cfg.pilot_shots = 0;
        cfg.min_shots = 16;
        cfg.max_shots = 64;
        cfg.min_term_shots = 1;
        cfg.systematic_bias_bound = Some(0.02);
        let report =
            run_controlled(&mut source, &[-2.0], &cfg, Some(5), 64, &CancelToken::new()).unwrap();
        assert_eq!(
            report.systematic_bias.status,
            SystematicBiasStatus::DeclaredBound
        );
        assert!((report.systematic_bias.worst_case_bias.unwrap() - 0.04).abs() < 1e-12);
    }

    #[test]
    fn controller_options_are_typed_and_backward_compatible() {
        let mut options = std::collections::BTreeMap::new();
        options.insert("adaptive_controller".to_string(), "production".to_string());
        options.insert("adaptive_batch_overhead_ms".to_string(), "0.4".to_string());
        options.insert("adaptive_replan_variance".to_string(), "false".to_string());
        options.insert("adaptive_bias_bound".to_string(), "0.01".to_string());
        let config = controller_config_from_options(0.1, 0.95, 1000, 32, 8, &options)
            .unwrap()
            .unwrap();
        assert_eq!(config.predicted_batch_overhead_millis, 0.4);
        assert!(!config.replan_variance);
        assert_eq!(config.systematic_bias_bound, Some(0.01));
        let mut bad = options.clone();
        bad.insert("adaptive_replan_variance".to_string(), "maybe".to_string());
        assert!(controller_config_from_options(0.1, 0.95, 1000, 32, 8, &bad).is_err());
        assert!(controller_config_from_options(
            0.1,
            0.95,
            1000,
            32,
            8,
            &std::collections::BTreeMap::new()
        )
        .unwrap()
        .is_none());
    }

    fn protocol_reps() -> u64 {
        2000
    }

    fn wilson_lower(successes: u64, trials: u64, z: f64) -> f64 {
        if trials == 0 {
            return 0.0;
        }
        let n = trials as f64;
        let phat = successes as f64 / n;
        let z2 = z * z;
        let denominator = 1.0 + z2 / n;
        let center = phat + z2 / (2.0 * n);
        let margin = z * ((phat * (1.0 - phat) / n + z2 / (4.0 * n * n)).sqrt());
        ((center - margin) / denominator).max(0.0)
    }

    #[derive(Clone, Copy)]
    enum Strategy {
        FixedN,
        Prespecified,
        Anytime,
        AnytimeVarianceReplanned,
    }

    fn evaluate_synthetic_family(
        name: &str,
        probabilities: &[f64],
        weights: &[f64],
    ) -> serde_json::Value {
        let truth: f64 = weights
            .iter()
            .zip(probabilities)
            .map(|(weight, probability)| weight * (2.0 * probability - 1.0))
            .sum();
        let mut rows = Vec::new();
        for strategy in [
            Strategy::FixedN,
            Strategy::Prespecified,
            Strategy::Anytime,
            Strategy::AnytimeVarianceReplanned,
        ] {
            let mut covered = 0u64;
            let mut shots_total = 0u64;
            let mut attained = 0u64;
            for rep in 0..protocol_reps() {
                let seed = 7_000_000u64
                    .wrapping_add(rep.wrapping_mul(7919))
                    .wrapping_add(name.len() as u64 * 104_729);
                let (value, lower, upper, shots, met, failure) = match strategy {
                    Strategy::FixedN | Strategy::Prespecified | Strategy::Anytime => {
                        let mut cfg = AdaptiveEngineConfig {
                            epsilon: 0.3,
                            confidence: 0.95,
                            min_shots: 32,
                            max_shots: 512,
                            max_looks: 6,
                            stop_rule: match strategy {
                                Strategy::FixedN => StopRule::FixedN,
                                Strategy::Prespecified => StopRule::PrespecifiedLooks,
                                _ => StopRule::AnytimeConfidenceSequence,
                            },
                            allocation: AllocationPolicy::Uniform,
                            pilot_shots: 0,
                            min_term_shots: 1,
                        };
                        if matches!(strategy, Strategy::FixedN) {
                            cfg.max_shots = 512;
                            cfg.min_shots = 512;
                        }
                        let mut source = Bernoulli::new(probabilities.to_vec(), seed);
                        match run_adaptive(
                            &mut source,
                            weights,
                            &cfg,
                            Some(seed),
                            &CancelToken::new(),
                        ) {
                            Ok(report) => (
                                report.value,
                                report.lower,
                                report.upper,
                                report.total_shots,
                                report.target_met,
                                false,
                            ),
                            Err(_) => (0.0, 0.0, 0.0, 0, false, true),
                        }
                    }
                    Strategy::AnytimeVarianceReplanned => {
                        let cfg = ControllerConfig {
                            epsilon: 0.3,
                            confidence: 0.95,
                            min_shots: 32,
                            max_shots: 512,
                            max_looks: 6,
                            pilot_shots: 8,
                            min_term_shots: 4,
                            stop_rule: StopRule::AnytimeConfidenceSequence,
                            allocation: AllocationPolicy::VarianceAware,
                            replan_variance: true,
                            predicted_batch_overhead_millis: 0.0,
                            drift_window: 64,
                            drift_threshold: 0.75,
                            systematic_bias_bound: None,
                        };
                        let mut source = Bernoulli::new(probabilities.to_vec(), seed);
                        match run_controlled(
                            &mut source,
                            weights,
                            &cfg,
                            Some(seed),
                            512,
                            &CancelToken::new(),
                        ) {
                            Ok(report) => (
                                report.value,
                                report.lower,
                                report.upper,
                                report.total_shots,
                                report.target_met,
                                false,
                            ),
                            Err(_) => (0.0, 0.0, 0.0, 0, false, true),
                        }
                    }
                };
                if failure {
                    continue;
                }
                shots_total += shots;
                if lower - 1e-12 <= truth && truth <= upper + 1e-12 {
                    covered += 1;
                }
                if met {
                    attained += 1;
                }
                let _ = value;
            }
            rows.push(serde_json::json!({
                "strategy": match strategy {
                    Strategy::FixedN => "fixed_n_uniform",
                    Strategy::Prespecified => "prespecified_looks_uniform",
                    Strategy::Anytime => "anytime_uniform",
                    Strategy::AnytimeVarianceReplanned => "anytime_variance_replanned",
                },
                "replications": protocol_reps(),
                "coverage": covered as f64 / protocol_reps() as f64,
                "coverage_wilson_lower_99": wilson_lower(covered, protocol_reps(), 2.326),
                "mean_shots": shots_total as f64 / protocol_reps() as f64,
                "target_attainment": attained as f64 / protocol_reps() as f64,
            }));
        }
        serde_json::json!({
            "workload": name,
            "truth": truth,
            "truth_source": "analytic independent Bernoulli model",
            "strategies": rows,
        })
    }

    #[test]
    fn preregistered_controller_calibration_writes_evidence() {
        let families = [
            ("p=0.5", vec![0.5], vec![1.0]),
            ("rare-p=0.99", vec![0.99], vec![1.0]),
            ("degenerate-p=0.0", vec![0.0], vec![1.0]),
            (
                "weighted-disparate",
                vec![0.5, 0.1, 1.0],
                vec![0.7, 0.2, 0.1],
            ),
        ];
        let mut workloads = Vec::new();
        for (name, probabilities, weights) in families {
            let workload = evaluate_synthetic_family(name, &probabilities, &weights);
            for strategy in workload["strategies"].as_array().unwrap() {
                let coverage = strategy["coverage"].as_f64().unwrap();
                assert!(
                    coverage >= 0.92,
                    "{name} {} coverage {coverage} below predeclared floor",
                    strategy["strategy"]
                );
            }
            workloads.push(workload);
        }
        let payload = serde_json::json!({
            "schema": "qrt-research/hr23-controller-calibration/1",
            "protocol": {
                "epsilon": 0.3,
                "confidence": 0.95,
                "min_shots": 32,
                "max_shots": 512,
                "max_looks": 6,
                "pilot_shots": 8,
                "min_term_shots": 4,
                "replications_per_family": protocol_reps(),
                "seed_base": 7_000_000,
                "config_hash": qrt_core::hash_bytes(
                    serde_json::to_string(&serde_json::json!({
                        "epsilon": 0.3,
                        "confidence": 0.95,
                        "replications": protocol_reps(),
                        "families": ["p=0.5", "rare-p=0.99", "degenerate-p=0.0", "weighted-disparate"],
                    })).unwrap().as_bytes()
                ),
                "note": "Frozen before execution; no parameter was selected from observed outcomes."
            },
            "workloads": workloads,
            "negative_evidence": [
                "Drift and correlation can violate independence; the controller detects abrupt batch-mean drift and suspends confidence claims but cannot guarantee detection of gradual or correlated drift.",
                "The anytime confidence sequence remains conservative at these small budgets."
            ],
            "decision": "BASELINE_RETAINED",
        });
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."));
        let output = root
            .join("artifacts")
            .join("reports")
            .join("hr23_controller_calibration.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
    }

    #[test]
    fn aer_noise_actual_controller_run_reports_sampling_interval_not_hardware_truth() {
        use crate::advanced::{AdvancedBackend, AdvancedKind};
        use crate::backend::Backend;
        use crate::request::{BackendSelection, DesiredResult, ExecutionRequest};
        use qrt_core::{BackendKind, Circuit, Counts, Gate, Limits, Pauli, PauliSum};

        struct AerNoiseSource {
            circuit: Circuit,
            observable: PauliSum,
            backend: AdvancedBackend,
            limits: Limits,
            seed: u64,
        }

        impl BoundedTermSource for AerNoiseSource {
            fn num_terms(&self) -> usize {
                self.observable.terms.len()
            }

            fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
                let pauli_term = self
                    .observable
                    .terms
                    .get(term)
                    .ok_or_else(|| RuntimeError::internal("Aer term index out of range"))?;
                let support: Vec<usize> = pauli_term.support().map(|(qubit, _)| qubit).collect();
                let mut proxy = Circuit::new(self.circuit.qubits, self.circuit.qubits.max(1));
                for instruction in &self.circuit.instructions {
                    proxy.push_op(instruction.op.clone())?;
                }
                for (qubit, pauli) in pauli_term.support() {
                    match pauli {
                        Pauli::I | Pauli::Z => {}
                        Pauli::X => proxy.add_gate(Gate::H, &[qubit])?,
                        Pauli::Y => {
                            proxy.add_gate(Gate::Sdg, &[qubit])?;
                            proxy.add_gate(Gate::H, &[qubit])?;
                        }
                    }
                }
                proxy.measure_all()?;
                proxy.validate(&self.limits)?;
                self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut request = ExecutionRequest::new(DesiredResult::Counts {
                    shots: count as u64,
                });
                request.seed = Some(self.seed);
                request.backend = BackendSelection::Id {
                    id: "local-aer-noise".to_string(),
                };
                request.policy.allow_approximation = true;
                request
                    .backend_options
                    .insert("noise_model".to_string(), "depolarizing".to_string());
                request
                    .backend_options
                    .insert("p".to_string(), "0.1".to_string());
                let context = crate::backend::ExecuteContext::new(
                    self.seed,
                    "hr23-aer-noise",
                    "hr23-controller",
                );
                let outcome = self.backend.execute(&proxy, &request, &context)?;
                let counts: Counts = match outcome.result {
                    qrt_core::ExecutionResult::Counts { counts } => counts,
                    _ => {
                        return Err(RuntimeError::internal(
                            "Aer noise controller expected counts",
                        ))
                    }
                };
                let mut outcomes = Vec::with_capacity(count);
                for (bits, repetitions) in &counts.counts {
                    let mut parity = 0usize;
                    for qubit in &support {
                        let index = bits
                            .len()
                            .checked_sub(1 + *qubit)
                            .ok_or_else(|| RuntimeError::internal("Aer counts width"))?;
                        if bits.as_bytes()[index] == b'1' {
                            parity ^= 1;
                        }
                    }
                    let value = if parity == 0 { 1.0 } else { -1.0 };
                    for _ in 0..*repetitions {
                        outcomes.push(value);
                    }
                }
                if outcomes.len() != count {
                    return Err(RuntimeError::internal(
                        "Aer noise source did not return the requested shot count",
                    ));
                }
                Ok(outcomes)
            }
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."));
        let python = root.join(".venv-tools").join("Scripts").join("python.exe");
        if !python.exists() {
            eprintln!("BLOCKED_ENV: pinned Aer Python environment is unavailable");
            return;
        }
        std::env::set_var("QRT_ADVANCED_PYTHON", &python);
        std::env::set_var(
            "QRT_ADVANCED_WORKER",
            root.join("python")
                .join("qrt_advanced")
                .join("advanced_worker.py"),
        );
        let limits = Limits::default();
        let backend = AdvancedBackend::new(AdvancedKind::Noise, limits, crate::time::now_unix());
        if !backend.availability().available {
            eprintln!("BLOCKED_ENV: local Aer noise backend is unavailable");
            return;
        }
        let mut circuit = Circuit::new(1, 0);
        circuit
            .add_rotation(
                Gate::Ry,
                0,
                qrt_core::Expr::constant(std::f64::consts::FRAC_PI_2).unwrap(),
            )
            .unwrap();
        let observable = PauliSum::parse("X", 1, None).unwrap();
        let mut source = AerNoiseSource {
            circuit,
            observable,
            backend,
            limits,
            seed: 20261130,
        };
        let config = ControllerConfig {
            epsilon: 0.1,
            confidence: 0.95,
            min_shots: 2048,
            max_shots: 20_000,
            max_looks: 6,
            pilot_shots: 512,
            min_term_shots: 512,
            stop_rule: StopRule::AnytimeConfidenceSequence,
            allocation: AllocationPolicy::VarianceAware,
            replan_variance: true,
            predicted_batch_overhead_millis: 0.0,
            drift_window: 1024,
            drift_threshold: 1.5,
            systematic_bias_bound: None,
        };
        let report = run_controlled(
            &mut source,
            &[1.0],
            &config,
            Some(20261130),
            20_000,
            &CancelToken::new(),
        )
        .unwrap();
        let analytic_truth = 0.81;
        eprintln!(
            "AER_CONTROLLER value={} interval=[{},{}] shots={} attainment={:?}",
            report.value, report.lower, report.upper, report.total_shots, report.attainment
        );
        assert!(report.lower <= analytic_truth && analytic_truth <= report.upper);
        assert_eq!(report.systematic_bias.status, SystematicBiasStatus::Unknown);
        assert!(report.total_shots <= 20_000);
        let payload = serde_json::json!({
            "schema": "qrt-research/hr23-aer-noise-controller/1",
            "status": "measured_local_proxy_not_hardware",
            "backend": "local-aer-noise",
            "backend_kind": BackendKind::Simulator,
            "noise_model": "depolarizing p=0.1 on Ry(pi/2) and X-basis rotation",
            "analytic_reference": analytic_truth,
            "value": report.value,
            "interval": {"lower": report.lower, "upper": report.upper, "confidence": report.confidence},
            "attainment": report.attainment,
            "target_met": report.target_met,
            "claims_confidence": report.claims_confidence,
            "payload_batches": report.batches.len(),
            "total_shots": report.total_shots,
            "pilot_shots": report.pilot_shots,
            "systematic_bias": report.systematic_bias,
            "note": "Actual local Qiskit Aer noisy execution in proxy mode. This is not a QPU measurement and does not bound hardware bias."
        });
        let output = root
            .join("artifacts")
            .join("reports")
            .join("hr23_aer_noise_controller.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
    }

    #[test]
    fn statevector_controller_uses_exact_truth_and_reports_unmet_targets() {
        use qrt_core::{Circuit, Gate, Limits, PauliSum};
        let mut circuit = Circuit::new(1, 0);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        let observable = PauliSum::parse("Z", 1, None).unwrap();
        let truth = qrt_sim::exact_expectation(
            &circuit,
            &observable,
            qrt_sim::KernelMode::Reference,
            &Limits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        let mut cfg = ControllerConfig {
            epsilon: 1e-6,
            confidence: 0.95,
            min_shots: 32,
            max_shots: 256,
            max_looks: 5,
            pilot_shots: 8,
            min_term_shots: 4,
            stop_rule: StopRule::AnytimeConfidenceSequence,
            allocation: AllocationPolicy::VarianceAware,
            replan_variance: true,
            predicted_batch_overhead_millis: 0.1,
            drift_window: 32,
            drift_threshold: 0.75,
            systematic_bias_bound: None,
        };
        let token = CancelToken::new();
        let limits = Limits::default();
        let mut source = crate::adaptive::StatevectorTermSource::new(
            &circuit,
            &observable,
            20261130,
            qrt_sim::KernelMode::Reference,
            &limits,
            &token,
        );
        let report = run_controlled(
            &mut source,
            &[1.0],
            &cfg,
            Some(20261130),
            256,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(report.attainment, AttainmentStatus::MaxShotsReached);
        assert!(!report.target_met);
        assert!(report.lower - 1e-12 <= truth && truth <= report.upper + 1e-12);
        cfg.epsilon = 0.5;
        let token = CancelToken::new();
        let limits = Limits::default();
        let mut source = crate::adaptive::StatevectorTermSource::new(
            &circuit,
            &observable,
            20261130,
            qrt_sim::KernelMode::Reference,
            &limits,
            &token,
        );
        let achieved = run_controlled(
            &mut source,
            &[1.0],
            &cfg,
            Some(20261130),
            256,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(achieved.attainment, AttainmentStatus::PrecisionAttained);
        assert!(achieved.half_width <= cfg.epsilon);
    }
}
