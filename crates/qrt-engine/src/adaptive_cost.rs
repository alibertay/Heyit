//! Calibrated adaptive cost model. Calibration uses only measured local traces
//! marked as `actual_local`; replay/synthetic traces are retained separately and
//! never silently treated as real timing or real provider prices. Unknown or
//! unsupported methods return typed `Unknown`/`Unsupported` outcomes rather than
//! a zero cost.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use qrt_core::{Result, RuntimeError};

use crate::adaptive_eval::DatasetSplit;

pub const COST_TRACE_SCHEMA_VERSION: u32 = 1;
pub const COST_MODEL_VERSION: &str = "qrt-calibrated-adaptive-cost-v2-conformal";
pub const CONFORMAL_CONFIDENCE: f64 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    ActualLocal,
    SyntheticReplay,
    ProviderSynthetic,
    ProviderReplay,
}

impl CostSource {
    pub fn is_actual(self) -> bool {
        matches!(self, Self::ActualLocal)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostTrace {
    pub workload_family: String,
    pub backend: String,
    pub method: String,
    pub qubits: u32,
    pub gates: u32,
    pub terms: u32,
    pub shots: u64,
    pub measured_seconds: f64,
    pub measured_cost_microusd: Option<u64>,
    pub source: CostSource,
    pub split: DatasetSplit,
    pub timestamp_unix: u64,
}

impl CostTrace {
    fn validate(&self) -> Result<()> {
        if self.workload_family.is_empty() || self.backend.is_empty() || self.method.is_empty() {
            return Err(RuntimeError::invalid(
                "cost trace has an empty family, backend or method",
            ));
        }
        if !self.measured_seconds.is_finite() || self.measured_seconds < 0.0 {
            return Err(RuntimeError::invalid(
                "cost trace measured_seconds must be finite and nonnegative",
            ));
        }
        if self.shots == 0 || self.shots > 100_000_000 {
            return Err(RuntimeError::invalid("cost trace shot count is invalid"));
        }
        if self.terms == 0 || self.terms > 1_000_000 {
            return Err(RuntimeError::invalid("cost trace term count is invalid"));
        }
        if self.qubits == 0 || self.qubits > 200 {
            return Err(RuntimeError::invalid("cost trace qubit count is invalid"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostTraceSet {
    pub schema_version: u32,
    pub generated_utc: String,
    pub provenance: String,
    #[serde(default)]
    pub environment: serde_json::Value,
    #[serde(default)]
    pub skipped: Vec<serde_json::Value>,
    pub traces: Vec<CostTrace>,
}

impl CostTraceSet {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != COST_TRACE_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported cost trace schema {}",
                self.schema_version
            )));
        }
        if self.traces.is_empty() {
            return Err(RuntimeError::invalid("cost trace set is empty"));
        }
        for trace in &self.traces {
            trace.validate()?;
        }
        Ok(())
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut train = 0;
        let mut validation = 0;
        let mut holdout = 0;
        let mut non_actual = 0;
        for trace in &self.traces {
            match trace.split {
                DatasetSplit::Train => train += 1,
                DatasetSplit::Validation => validation += 1,
                DatasetSplit::Holdout => holdout += 1,
            }
            if !trace.source.is_actual() {
                non_actual += 1;
            }
        }
        (train, validation, holdout, non_actual)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostQuery {
    pub workload_family: String,
    pub backend: String,
    pub method: String,
    pub qubits: u32,
    pub gates: u32,
    pub terms: u32,
    pub shots: u64,
    pub now_unix: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostStatus {
    Measured,
    Calibrated,
    OutOfDistribution,
    Stale,
    Unknown,
    Unsupported,
    /// The model has a point estimate but too few independent calibration
    /// residuals for a finite-sample interval at the nominal confidence.
    CalibrationInsufficient,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostPrediction {
    pub status: CostStatus,
    pub seconds: Option<f64>,
    pub interval_seconds: Option<(f64, f64)>,
    pub cost_microusd: Option<u64>,
    pub samples: usize,
    pub model_version: String,
    pub interval_method: Option<String>,
    pub calibration_samples: usize,
    pub calibration_source: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinearFit {
    means: Vec<f64>,
    scales: Vec<f64>,
    coefficients: Vec<f64>,
    residual_std: f64,
    samples: usize,
    /// Family-level fits use the training mean: repeated runs of one workload
    /// differ mainly by process noise, not by a within-family slope.
    constant_mean: Option<f64>,
    constant_cost: Option<u64>,
    /// Raw feature ranges from training rows. Queries outside these ranges are
    /// marked out-of-distribution instead of being silently extrapolated.
    train_min: Vec<f64>,
    train_max: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMetrics {
    pub key: String,
    pub samples: usize,
    pub mean_absolute_error_seconds: f64,
    pub median_absolute_percentage_error: f64,
    pub interval_coverage: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationMetrics {
    pub split: DatasetSplit,
    pub samples: usize,
    pub interval_samples: usize,
    pub refused_samples: usize,
    pub unknown_samples: usize,
    pub mean_absolute_error_seconds: f64,
    pub median_absolute_percentage_error: f64,
    pub interval_coverage: f64,
    pub coverage_wilson_lower: f64,
    pub coverage_wilson_upper: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibratedCostReport {
    pub schema_version: u32,
    pub model_version: String,
    pub generated_by: String,
    pub provenance: String,
    pub train_samples: usize,
    pub validation_samples: usize,
    pub holdout_samples: usize,
    pub non_actual_traces: usize,
    pub calibration_method: String,
    pub nominal_confidence: f64,
    pub fitted_unix: u64,
    pub max_age_seconds: u64,
    pub calibration_pools: Vec<CalibrationPoolSummary>,
    pub groups: Vec<GroupMetrics>,
    pub validation: Option<CalibrationMetrics>,
    pub holdout: Option<CalibrationMetrics>,
    pub unknown_policy: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationPoolSummary {
    pub key: String,
    pub samples: usize,
    pub quantile_seconds: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct CalibrationPool {
    residuals: Vec<f64>,
}

impl CalibrationPool {
    fn push(&mut self, residual: f64) {
        if residual.is_finite() && residual >= 0.0 {
            self.residuals.push(residual);
        }
    }

    fn samples(&self) -> usize {
        self.residuals.len()
    }

    fn quantile(&self, level: f64) -> Option<f64> {
        let samples = self.residuals.len();
        if samples == 0 || !(level > 0.0 && level < 1.0) {
            return None;
        }
        let rank = ((samples + 1) as f64 * level).ceil() as usize;
        if rank > samples {
            return None;
        }
        let mut ordered = self.residuals.clone();
        ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(ordered[rank - 1])
    }
}

pub struct CalibratedCostModel {
    fits: BTreeMap<String, LinearFit>,
    method_fits: BTreeMap<String, LinearFit>,
    cost_fits: BTreeMap<String, LinearFit>,
    calibration: BTreeMap<String, CalibrationPool>,
    provenance: String,
    max_age_seconds: u64,
    fitted_unix: u64,
    samples: usize,
}

fn group_key(trace: &CostTrace) -> String {
    format!(
        "{}|{}|{}",
        trace.backend, trace.method, trace.workload_family
    )
}

fn method_key(trace: &CostTrace) -> String {
    format!("{}|{}", trace.backend, trace.method)
}

fn global_method_key(method: &str) -> String {
    format!("*|{method}")
}

fn cost_key(trace: &CostTrace) -> String {
    format!(
        "{}|{}|{}",
        trace.backend, trace.method, trace.workload_family
    )
}

const FEATURES: usize = 5;

fn features(trace: &CostTrace) -> [f64; FEATURES] {
    [
        1.0,
        trace.shots as f64,
        (trace.terms as f64) * (trace.shots as f64),
        trace.gates as f64,
        trace.qubits as f64,
    ]
}

fn cost_features(trace: &CostTrace) -> [f64; FEATURES] {
    let mut out = features(trace);
    out[4] = 0.0;
    out
}

fn feature_ranges(samples: &[&CostTrace], use_cost: bool) -> (Vec<f64>, Vec<f64>) {
    let mut minimum = vec![f64::INFINITY; FEATURES];
    let mut maximum = vec![f64::NEG_INFINITY; FEATURES];
    for trace in samples {
        let raw = if use_cost {
            cost_features(trace)
        } else {
            features(trace)
        };
        for dim in 0..FEATURES {
            minimum[dim] = minimum[dim].min(raw[dim]);
            maximum[dim] = maximum[dim].max(raw[dim]);
        }
    }
    (minimum, maximum)
}

fn fit_linear(samples: &[&CostTrace], use_cost: bool) -> Result<LinearFit> {
    if samples.len() < 3 {
        return Err(RuntimeError::invalid(
            "calibration requires at least three training samples",
        ));
    }
    let mut means = vec![0.0f64; FEATURES];
    let mut scales = vec![1.0f64; FEATURES];
    for (dim, mean) in means.iter_mut().enumerate() {
        let sum: f64 = samples
            .iter()
            .map(|trace| {
                if use_cost {
                    cost_features(trace)[dim]
                } else {
                    features(trace)[dim]
                }
            })
            .sum();
        *mean = sum / samples.len() as f64;
    }
    for dim in 1..FEATURES {
        let variance: f64 = samples
            .iter()
            .map(|trace| {
                let value = if use_cost {
                    cost_features(trace)[dim]
                } else {
                    features(trace)[dim]
                };
                let delta = value - means[dim];
                delta * delta
            })
            .sum::<f64>()
            / samples.len() as f64;
        scales[dim] = variance.sqrt().max(1.0);
    }
    let mut normal = vec![vec![0.0f64; FEATURES]; FEATURES];
    let mut rhs = vec![0.0f64; FEATURES];
    for trace in samples {
        let raw = if use_cost {
            cost_features(trace)
        } else {
            features(trace)
        };
        let mut x = [0.0f64; FEATURES];
        for dim in 0..FEATURES {
            x[dim] = (raw[dim] - means[dim]) / scales[dim];
        }
        let y = if use_cost {
            trace.measured_cost_microusd.unwrap_or(0) as f64
        } else {
            trace.measured_seconds
        };
        for i in 0..FEATURES {
            for j in 0..FEATURES {
                normal[i][j] += x[i] * x[j];
            }
            rhs[i] += x[i] * y;
        }
    }
    for (i, row) in normal.iter_mut().enumerate() {
        row[i] += 1e-8;
    }
    let coefficients = solve_linear_system(normal, rhs)?;
    let mut residual_sum = 0.0f64;
    for trace in samples {
        let raw = if use_cost {
            cost_features(trace)
        } else {
            features(trace)
        };
        let predicted = raw
            .iter()
            .enumerate()
            .map(|(dim, value)| coefficients[dim] * ((value - means[dim]) / scales[dim]))
            .sum::<f64>();
        let y = if use_cost {
            trace.measured_cost_microusd.unwrap_or(0) as f64
        } else {
            trace.measured_seconds
        };
        let residual = predicted - y;
        residual_sum += residual * residual;
    }
    let residual_std = (residual_sum / samples.len() as f64).sqrt();
    let (train_min, train_max) = feature_ranges(samples, use_cost);
    Ok(LinearFit {
        means,
        scales,
        coefficients,
        residual_std,
        samples: samples.len(),
        constant_mean: None,
        constant_cost: None,
        train_min,
        train_max,
    })
}

fn fit_constant(samples: &[&CostTrace], use_cost: bool) -> Result<LinearFit> {
    if samples.len() < 3 {
        return Err(RuntimeError::invalid(
            "calibration requires at least three training samples",
        ));
    }
    let values: Vec<f64> = samples
        .iter()
        .map(|trace| {
            if use_cost {
                trace.measured_cost_microusd.unwrap_or(0) as f64
            } else {
                trace.measured_seconds
            }
        })
        .collect();
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let residual_std = (values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / values.len() as f64)
        .sqrt();
    let (train_min, train_max) = feature_ranges(samples, use_cost);
    Ok(LinearFit {
        means: vec![0.0; FEATURES],
        scales: vec![1.0; FEATURES],
        coefficients: vec![0.0; FEATURES],
        residual_std,
        samples: values.len(),
        constant_mean: if use_cost { None } else { Some(mean.max(1e-9)) },
        constant_cost: if use_cost {
            Some(mean.max(0.0).round() as u64)
        } else {
            None
        },
        train_min,
        train_max,
    })
}

#[allow(clippy::needless_range_loop)]
fn solve_linear_system(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Result<Vec<f64>> {
    let n = b.len();
    for column in 0..n {
        let mut pivot = column;
        let mut best = a[column][column].abs();
        for row in (column + 1)..n {
            if a[row][column].abs() > best {
                best = a[row][column].abs();
                pivot = row;
            }
        }
        if !best.is_finite() || best < 1e-15 {
            return Err(RuntimeError::invalid(
                "cost calibration design matrix is singular",
            ));
        }
        if pivot != column {
            a.swap(column, pivot);
            b.swap(column, pivot);
        }
        let diagonal = a[column][column];
        for j in column..n {
            a[column][j] /= diagonal;
        }
        b[column] /= diagonal;
        for row in 0..n {
            if row == column {
                continue;
            }
            let factor = a[row][column];
            if factor == 0.0 {
                continue;
            }
            for j in column..n {
                a[row][j] -= factor * a[column][j];
            }
            b[row] -= factor * b[column];
        }
    }
    if b.iter().any(|value| !value.is_finite()) {
        return Err(RuntimeError::invalid(
            "cost calibration produced a non-finite coefficient",
        ));
    }
    Ok(b)
}

impl CalibratedCostModel {
    pub fn fit(
        traces: &CostTraceSet,
        max_age_seconds: u64,
        observed_unix: u64,
    ) -> Result<(Self, CalibratedCostReport)> {
        traces.validate()?;
        let mut groups: BTreeMap<String, Vec<&CostTrace>> = BTreeMap::new();
        let mut method_groups: BTreeMap<String, Vec<&CostTrace>> = BTreeMap::new();
        let mut global_groups: BTreeMap<String, Vec<&CostTrace>> = BTreeMap::new();
        let mut cost_groups: BTreeMap<String, Vec<&CostTrace>> = BTreeMap::new();
        for trace in &traces.traces {
            if trace.split != DatasetSplit::Train || !trace.source.is_actual() {
                continue;
            }
            if observed_unix.saturating_sub(trace.timestamp_unix) > max_age_seconds {
                continue;
            }
            if trace.measured_cost_microusd.is_some() {
                cost_groups.entry(cost_key(trace)).or_default().push(trace);
            }
            groups.entry(group_key(trace)).or_default().push(trace);
            method_groups
                .entry(method_key(trace))
                .or_default()
                .push(trace);
            global_groups
                .entry(global_method_key(&trace.method))
                .or_default()
                .push(trace);
        }
        let mut fits = BTreeMap::new();
        for (key, samples) in &groups {
            if samples.len() >= 3 {
                fits.insert(key.clone(), fit_constant(samples, false)?);
            }
        }
        let mut method_fits = BTreeMap::new();
        for (key, samples) in &method_groups {
            if samples.len() >= 3 {
                method_fits.insert(key.clone(), fit_linear(samples, false)?);
            }
        }
        for (key, samples) in &global_groups {
            if samples.len() >= 3 && !method_fits.contains_key(key) {
                method_fits.insert(key.clone(), fit_linear(samples, false)?);
            }
        }
        let mut cost_fits = BTreeMap::new();
        for (key, samples) in &cost_groups {
            if samples.len() >= 3 {
                cost_fits.insert(key.clone(), fit_constant(samples, true)?);
            }
        }
        let mut calibration: BTreeMap<String, CalibrationPool> = BTreeMap::new();
        for trace in &traces.traces {
            if trace.split != DatasetSplit::Validation || !trace.source.is_actual() {
                continue;
            }
            if observed_unix.saturating_sub(trace.timestamp_unix) > max_age_seconds {
                continue;
            }
            let synthetic = CostTrace {
                workload_family: trace.workload_family.clone(),
                backend: trace.backend.clone(),
                method: trace.method.clone(),
                qubits: trace.qubits,
                gates: trace.gates,
                terms: trace.terms,
                shots: trace.shots,
                measured_seconds: 0.0,
                measured_cost_microusd: None,
                source: CostSource::ActualLocal,
                split: DatasetSplit::Validation,
                timestamp_unix: trace.timestamp_unix,
            };
            let raw = features(&synthetic);
            let family = group_key(trace);
            let method = method_key(trace);
            if let Some(fit) = fits.get(&family) {
                let residual = (predict_fit(fit, &raw) - trace.measured_seconds).abs();
                calibration
                    .entry(family.clone())
                    .or_default()
                    .push(residual);
                calibration
                    .entry(format!("constant|{method}"))
                    .or_default()
                    .push(residual);
            }
            if let Some(fit) = method_fits.get(&method) {
                let residual = (predict_fit(fit, &raw) - trace.measured_seconds).abs();
                calibration
                    .entry(method.clone())
                    .or_default()
                    .push(residual);
            }
            let global = global_method_key(&trace.method);
            if let Some(fit) = method_fits.get(&global) {
                let residual = (predict_fit(fit, &raw) - trace.measured_seconds).abs();
                calibration.entry(global).or_default().push(residual);
            }
        }
        let model = Self {
            fits,
            method_fits,
            cost_fits,
            calibration,
            provenance: traces.provenance.clone(),
            max_age_seconds,
            fitted_unix: observed_unix,
            samples: traces.traces.len(),
        };
        let report = model.report(traces, observed_unix)?;
        Ok((model, report))
    }

    fn report(&self, traces: &CostTraceSet, observed_unix: u64) -> Result<CalibratedCostReport> {
        let mut validation = SplitStats::default();
        let mut holdout = SplitStats::default();
        let mut per_group: BTreeMap<String, SplitStats> = BTreeMap::new();
        for trace in &traces.traces {
            if !trace.source.is_actual() {
                continue;
            }
            let query = CostQuery {
                workload_family: trace.workload_family.clone(),
                backend: trace.backend.clone(),
                method: trace.method.clone(),
                qubits: trace.qubits,
                gates: trace.gates,
                terms: trace.terms,
                shots: trace.shots,
                now_unix: observed_unix,
            };
            let prediction = self.predict(&query)?;
            let target = match trace.split {
                DatasetSplit::Validation => Some(&mut validation),
                DatasetSplit::Holdout => Some(&mut holdout),
                DatasetSplit::Train => None,
            };
            let group = if trace.split != DatasetSplit::Train {
                Some(per_group.entry(group_key(trace)).or_default())
            } else {
                None
            };
            match prediction.seconds {
                Some(seconds) => {
                    let error = (seconds - trace.measured_seconds).abs();
                    let pct = if trace.measured_seconds > 0.0 {
                        error / trace.measured_seconds
                    } else {
                        error
                    };
                    for stats in target.into_iter().chain(group) {
                        stats.points.push(error);
                        stats.percentages.push(pct);
                        if let Some((lower, upper)) = prediction.interval_seconds {
                            stats.interval_total += 1;
                            if trace.measured_seconds >= lower && trace.measured_seconds <= upper {
                                stats.interval_covered += 1;
                            }
                        } else {
                            stats.refused += 1;
                        }
                    }
                }
                None => {
                    for stats in target.into_iter().chain(group) {
                        stats.unknown += 1;
                    }
                }
            }
        }
        let (train, validation_count, holdout_count, non_actual) = traces.counts();
        Ok(CalibratedCostReport {
            schema_version: COST_TRACE_SCHEMA_VERSION,
            model_version: COST_MODEL_VERSION.to_string(),
            generated_by: "qrt-engine adaptive_cost".to_string(),
            provenance: format!("{}; {}", self.provenance, self.provenance_note()),
            train_samples: train,
            validation_samples: validation_count,
            holdout_samples: holdout_count,
            non_actual_traces: non_actual,
            calibration_method: "split_conformal_absolute_residual".to_string(),
            nominal_confidence: CONFORMAL_CONFIDENCE,
            fitted_unix: self.fitted_unix,
            max_age_seconds: self.max_age_seconds,
            calibration_pools: self
                .calibration
                .iter()
                .map(|(key, pool)| CalibrationPoolSummary {
                    key: key.clone(),
                    samples: pool.samples(),
                    quantile_seconds: pool.quantile(CONFORMAL_CONFIDENCE),
                })
                .collect(),
            groups: self
                .fits
                .keys()
                .map(|key| {
                    let stats = per_group.get(key);
                    GroupMetrics {
                        key: key.clone(),
                        samples: self.fits[key].samples,
                        mean_absolute_error_seconds: stats
                            .map(|stats| stats.mean_error())
                            .unwrap_or(self.fits[key].residual_std),
                        median_absolute_percentage_error: stats
                            .map(|stats| median(&stats.percentages))
                            .unwrap_or(0.0),
                        interval_coverage: stats
                            .map(|stats| stats.coverage())
                            .unwrap_or(0.0),
                    }
                })
                .collect(),
            validation: Some(validation.metrics(DatasetSplit::Validation)),
            holdout: Some(holdout.metrics(DatasetSplit::Holdout)),
            unknown_policy:
                "Unknown cost/method is never zero. Provider prices are absent unless a measured trace explicitly carries them. Intervals are refused when independent calibration residuals are insufficient or the query is outside the training feature range."
                    .to_string(),
        })
    }

    fn provenance_note(&self) -> String {
        format!(
            "fits={}; method_fits={}; cost_fits={}; calibration_pools={}; samples={}; fitted_unix={}; max_age_seconds={}",
            self.fits.len(),
            self.method_fits.len(),
            self.cost_fits.len(),
            self.calibration.len(),
            self.samples,
            self.fitted_unix,
            self.max_age_seconds
        )
    }

    fn interval_pool(
        &self,
        family_key: &str,
        method_key: &str,
        global_key: &str,
        used_family_fit: bool,
    ) -> (String, Option<&CalibrationPool>) {
        let constant_method = format!("constant|{method_key}");
        let keys: [&str; 2] = if used_family_fit {
            [family_key, constant_method.as_str()]
        } else {
            [method_key, global_key]
        };
        for key in keys {
            if let Some(pool) = self.calibration.get(key) {
                if pool.quantile(CONFORMAL_CONFIDENCE).is_some() {
                    return (key.to_string(), Some(pool));
                }
            }
        }
        for key in keys {
            if let Some(pool) = self.calibration.get(key) {
                return (key.to_string(), Some(pool));
            }
        }
        (String::new(), None)
    }

    pub fn predict(&self, query: &CostQuery) -> Result<CostPrediction> {
        if query.shots == 0 || query.terms == 0 || query.qubits == 0 {
            return Err(RuntimeError::invalid("cost query has a zero dimension"));
        }
        if query.method.is_empty() || query.backend.is_empty() {
            return Err(RuntimeError::invalid("cost query method/backend is empty"));
        }
        if query.now_unix < self.fitted_unix {
            return Ok(CostPrediction {
                status: CostStatus::Stale,
                seconds: None,
                interval_seconds: None,
                cost_microusd: None,
                samples: 0,
                model_version: COST_MODEL_VERSION.to_string(),
                interval_method: None,
                calibration_samples: 0,
                calibration_source: None,
                notes: "Clock skew: query time is earlier than the model fit time; refusing prediction."
                    .to_string(),
            });
        }
        if query.now_unix.saturating_sub(self.fitted_unix) > self.max_age_seconds {
            return Ok(CostPrediction {
                status: CostStatus::Stale,
                seconds: None,
                interval_seconds: None,
                cost_microusd: None,
                samples: 0,
                model_version: COST_MODEL_VERSION.to_string(),
                interval_method: None,
                calibration_samples: 0,
                calibration_source: None,
                notes: "The calibrated model is older than its maximum age; refusing prediction."
                    .to_string(),
            });
        }
        let key = format!(
            "{}|{}|{}",
            query.backend, query.method, query.workload_family
        );
        let method_key = format!("{}|{}", query.backend, query.method);
        let global = global_method_key(&query.method);
        let (fit, base_status, used_family_fit) = if let Some(fit) = self.fits.get(&key) {
            (fit, CostStatus::Calibrated, true)
        } else if let Some(fit) = self
            .method_fits
            .get(&method_key)
            .or_else(|| self.method_fits.get(&global))
        {
            (fit, CostStatus::OutOfDistribution, false)
        } else {
            return Ok(CostPrediction {
                status: CostStatus::Unknown,
                seconds: None,
                interval_seconds: None,
                cost_microusd: None,
                samples: 0,
                model_version: COST_MODEL_VERSION.to_string(),
                interval_method: None,
                calibration_samples: 0,
                calibration_source: None,
                notes:
                    "No measured local trace covers this backend/method; cost and time are unknown."
                        .to_string(),
            });
        };
        let synthetic = CostTrace {
            workload_family: query.workload_family.clone(),
            backend: query.backend.clone(),
            method: query.method.clone(),
            qubits: query.qubits,
            gates: query.gates,
            terms: query.terms,
            shots: query.shots,
            measured_seconds: 0.0,
            measured_cost_microusd: None,
            source: CostSource::ActualLocal,
            split: DatasetSplit::Train,
            timestamp_unix: query.now_unix,
        };
        let raw = features(&synthetic);
        if !feature_in_range(fit, &raw) {
            return Ok(CostPrediction {
                status: CostStatus::OutOfDistribution,
                seconds: None,
                interval_seconds: None,
                cost_microusd: None,
                samples: fit.samples,
                model_version: COST_MODEL_VERSION.to_string(),
                interval_method: None,
                calibration_samples: 0,
                calibration_source: None,
                notes: "Query features are outside the training range; the prediction and interval are conservatively refused rather than extrapolated."
                    .to_string(),
            });
        }
        let status = base_status;
        let predicted = predict_fit(fit, &raw);
        let seconds = if predicted.is_finite() {
            predicted.max(1e-9)
        } else {
            return Err(RuntimeError::internal(
                "calibrated cost prediction is not finite",
            ));
        };
        let (pool_key, pool) = self.interval_pool(&key, &method_key, &global, used_family_fit);
        let quantile = pool.and_then(|pool| pool.quantile(CONFORMAL_CONFIDENCE));
        let calibration_samples = pool.map(CalibrationPool::samples).unwrap_or(0);
        let calibration_source = if pool_key.is_empty() {
            None
        } else {
            Some(format!("validation_split:{pool_key}"))
        };
        let mut notes = Vec::new();
        let (interval_seconds, interval_method) = match quantile {
            Some(margin) => (
                Some(((seconds - margin).max(0.0), seconds + margin)),
                Some("split_conformal_abs_residual_0.95".to_string()),
            ),
            None => {
                notes.push(format!(
                    "Fewer than 19 independent calibration residuals for a finite-sample 0.95 interval (have {calibration_samples}); interval refused."
                ));
                (None, None)
            }
        };
        let status = if interval_seconds.is_none()
            && status != CostStatus::OutOfDistribution
            && status != CostStatus::Stale
        {
            CostStatus::CalibrationInsufficient
        } else {
            status
        };
        if status == CostStatus::OutOfDistribution {
            notes.push(
                "Out-of-distribution: method-level fit used; not treated as an in-distribution guarantee."
                    .to_string(),
            );
        }
        if status == CostStatus::Calibrated {
            notes.push(
                "Local measured-data calibration; does not include provider queue/billing."
                    .to_string(),
            );
        }
        let cost = self.cost_fits.get(&key).map(|cost_fit| {
            cost_fit.constant_cost.unwrap_or_else(|| {
                let mut cost_raw = raw;
                cost_raw[4] = 0.0;
                cost_fit
                    .coefficients
                    .iter()
                    .enumerate()
                    .map(|(dim, coefficient)| {
                        coefficient * ((cost_raw[dim] - cost_fit.means[dim]) / cost_fit.scales[dim])
                    })
                    .sum::<f64>()
                    .max(0.0)
                    .round() as u64
            })
        });
        Ok(CostPrediction {
            status,
            seconds: Some(seconds),
            interval_seconds,
            cost_microusd: cost,
            samples: fit.samples,
            model_version: COST_MODEL_VERSION.to_string(),
            interval_method,
            calibration_samples,
            calibration_source,
            notes: notes.join(" "),
        })
    }

    pub fn supported_methods(&self) -> Vec<String> {
        self.method_fits.keys().cloned().collect()
    }
}

fn predict_fit(fit: &LinearFit, raw: &[f64; FEATURES]) -> f64 {
    fit.constant_mean.unwrap_or_else(|| {
        raw.iter()
            .enumerate()
            .map(|(dim, value)| {
                fit.coefficients[dim] * ((value - fit.means[dim]) / fit.scales[dim])
            })
            .sum::<f64>()
    })
}

fn feature_in_range(fit: &LinearFit, raw: &[f64; FEATURES]) -> bool {
    if fit.train_min.is_empty() {
        return false;
    }
    for (dim, value) in raw.iter().enumerate().skip(1) {
        let lower = fit.train_min[dim];
        let upper = fit.train_max[dim];
        if !lower.is_finite() || !upper.is_finite() || *value < lower || *value > upper {
            return false;
        }
    }
    true
}

#[derive(Debug, Default)]
struct SplitStats {
    points: Vec<f64>,
    percentages: Vec<f64>,
    interval_total: usize,
    interval_covered: usize,
    refused: usize,
    unknown: usize,
}

impl SplitStats {
    fn mean_error(&self) -> f64 {
        if self.points.is_empty() {
            0.0
        } else {
            self.points.iter().sum::<f64>() / self.points.len() as f64
        }
    }

    fn coverage(&self) -> f64 {
        if self.interval_total == 0 {
            0.0
        } else {
            self.interval_covered as f64 / self.interval_total as f64
        }
    }

    fn metrics(&self, split: DatasetSplit) -> CalibrationMetrics {
        let (lower, upper) = wilson(self.interval_covered, self.interval_total);
        CalibrationMetrics {
            split,
            samples: self.points.len(),
            interval_samples: self.interval_total,
            refused_samples: self.refused,
            unknown_samples: self.unknown,
            mean_absolute_error_seconds: self.mean_error(),
            median_absolute_percentage_error: median(&self.percentages),
            interval_coverage: self.coverage(),
            coverage_wilson_lower: lower,
            coverage_wilson_upper: upper,
        }
    }
}

fn wilson(successes: usize, total: usize) -> (f64, f64) {
    if total == 0 {
        return (0.0, 1.0);
    }
    let n = total as f64;
    let p = successes as f64 / n;
    let z = 1.959_963_984_540_054;
    let denominator = 1.0 + z * z / n;
    let centre = (p + z * z / (2.0 * n)) / denominator;
    let margin = z * ((p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt()) / denominator;
    ((centre - margin).max(0.0), (centre + margin).min(1.0))
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if sorted.len() % 2 == 0 {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    } else {
        sorted[sorted.len() / 2]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn trace(
        family: &str,
        backend: &str,
        method: &str,
        shots: u64,
        seconds: f64,
        split: DatasetSplit,
        source: CostSource,
        cost: Option<u64>,
    ) -> CostTrace {
        CostTrace {
            workload_family: family.to_string(),
            backend: backend.to_string(),
            method: method.to_string(),
            qubits: 4,
            gates: 10,
            terms: 2,
            shots,
            measured_seconds: seconds,
            measured_cost_microusd: cost,
            source,
            split,
            timestamp_unix: 1_000,
        }
    }

    fn set(traces: Vec<CostTrace>) -> CostTraceSet {
        CostTraceSet {
            schema_version: COST_TRACE_SCHEMA_VERSION,
            generated_utc: "2026-11-29T00:00:00Z".to_string(),
            provenance: "unit test traces".to_string(),
            environment: serde_json::Value::Null,
            skipped: Vec::new(),
            traces,
        }
    }

    #[test]
    fn fit_uses_only_train_actual_rows_and_marks_unknown() {
        let mut traces = Vec::new();
        for shots in [100u64, 200, 400, 800] {
            traces.push(trace(
                "bell",
                "local-statevector",
                "optimized-statevector",
                shots,
                0.001 + shots as f64 * 1e-5,
                DatasetSplit::Train,
                CostSource::ActualLocal,
                Some(0),
            ));
        }
        traces.push(trace(
            "bell",
            "local-statevector",
            "optimized-statevector",
            900,
            999.0,
            DatasetSplit::Validation,
            CostSource::ActualLocal,
            Some(0),
        ));
        traces.push(trace(
            "bell",
            "local-statevector",
            "optimized-statevector",
            901,
            999.0,
            DatasetSplit::Holdout,
            CostSource::SyntheticReplay,
            Some(0),
        ));
        let (model, report) = CalibratedCostModel::fit(&set(traces), 86_400, 2_000).unwrap();
        assert_eq!(report.train_samples, 4);
        assert_eq!(report.non_actual_traces, 1);
        let query = CostQuery {
            workload_family: "bell".to_string(),
            backend: "local-statevector".to_string(),
            method: "optimized-statevector".to_string(),
            qubits: 4,
            gates: 10,
            terms: 2,
            shots: 400,
            now_unix: 2_000,
        };
        let prediction = model.predict(&query).unwrap();
        assert_eq!(prediction.status, CostStatus::CalibrationInsufficient);
        assert!(prediction.seconds.unwrap() > 0.0);
        assert!(prediction.interval_seconds.is_none());
        assert_eq!(prediction.cost_microusd, Some(0));
        let unknown = model
            .predict(&CostQuery {
                method: "quantum-teleportation".to_string(),
                ..query
            })
            .unwrap();
        assert_eq!(unknown.status, CostStatus::Unknown);
        assert!(unknown.seconds.is_none());
        assert!(unknown.cost_microusd.is_none());
    }

    #[test]
    fn stale_training_data_is_not_used() {
        let mut traces = Vec::new();
        for shots in [100u64, 200, 400] {
            let mut item = trace(
                "bell",
                "local-statevector",
                "optimized-statevector",
                shots,
                0.001,
                DatasetSplit::Train,
                CostSource::ActualLocal,
                None,
            );
            item.timestamp_unix = 1;
            traces.push(item);
        }
        let (model, _) = CalibratedCostModel::fit(&set(traces), 10, 1_000).unwrap();
        let prediction = model
            .predict(&CostQuery {
                workload_family: "bell".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 4,
                gates: 10,
                terms: 2,
                shots: 100,
                now_unix: 1_000,
            })
            .unwrap();
        assert_eq!(prediction.status, CostStatus::Unknown);
    }

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    #[test]
    fn calibrate_from_actual_artifact_if_present() {
        let path = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_cost_traces.json");
        if !path.exists() {
            return;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let traces: CostTraceSet = serde_json::from_str(&text).unwrap();
        traces.validate().unwrap();
        let observed = traces
            .traces
            .iter()
            .map(|trace| trace.timestamp_unix)
            .max()
            .unwrap_or(0)
            .saturating_add(60);
        let (model, report) = CalibratedCostModel::fit(&traces, 86_400 * 3650, observed).unwrap();
        assert!(report.train_samples > 0);
        assert!(report.validation_samples > 0);
        assert!(report.holdout_samples > 0);
        assert!(report.validation.is_some());
        assert!(report.holdout.is_some());
        let mut predictions = 0;
        for trace in &traces.traces {
            if trace.split == DatasetSplit::Train {
                continue;
            }
            let prediction = model
                .predict(&CostQuery {
                    workload_family: trace.workload_family.clone(),
                    backend: trace.backend.clone(),
                    method: trace.method.clone(),
                    qubits: trace.qubits,
                    gates: trace.gates,
                    terms: trace.terms,
                    shots: trace.shots,
                    now_unix: observed,
                })
                .unwrap();
            if let Some(seconds) = prediction.seconds {
                predictions += 1;
                assert!(seconds > 0.0);
            }
        }
        assert!(predictions > 0);
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_cost_calibration_v2.json");
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn shaped_trace(
        family: &str,
        qubits: u32,
        gates: u32,
        shots: u64,
        seconds: f64,
        split: DatasetSplit,
    ) -> CostTrace {
        CostTrace {
            workload_family: family.to_string(),
            backend: "local-statevector".to_string(),
            method: "optimized-statevector".to_string(),
            qubits,
            gates,
            terms: 1,
            shots,
            measured_seconds: seconds,
            measured_cost_microusd: Some(0),
            source: CostSource::ActualLocal,
            split,
            timestamp_unix: 1_500,
        }
    }

    fn shaped_seconds(qubits: u32, gates: u32, shots: u64) -> f64 {
        0.0005 + 0.000_002 * shots as f64 + 0.000_01 * gates as f64 + 0.000_01 * qubits as f64
    }

    #[test]
    fn conformal_intervals_use_independent_validation_and_cover_holdout() {
        let mut traces = Vec::new();
        for index in 0..24u32 {
            let qubits = 4 + index % 5;
            let gates = 10 + index % 7;
            let shots = 100 + (index as u64 % 4) * 100;
            traces.push(shaped_trace(
                "train-family",
                qubits,
                gates,
                shots,
                shaped_seconds(qubits, gates, shots),
                DatasetSplit::Train,
            ));
        }
        for index in 0..20u32 {
            let qubits = 4 + index % 5;
            let gates = 10 + index % 7;
            let shots = 100 + (index as u64 % 4) * 100;
            traces.push(shaped_trace(
                "calibration-family",
                qubits,
                gates,
                shots,
                shaped_seconds(qubits, gates, shots) + 0.000_001 * ((index % 3) as f64),
                DatasetSplit::Validation,
            ));
        }
        for index in 0..20u32 {
            let qubits = 4 + index % 5;
            let gates = 10 + index % 7;
            let shots = 100 + (index as u64 % 4) * 100;
            traces.push(shaped_trace(
                "holdout-family",
                qubits,
                gates,
                shots,
                shaped_seconds(qubits, gates, shots) - 0.000_001 * ((index % 3) as f64),
                DatasetSplit::Holdout,
            ));
        }
        let (model, report) = CalibratedCostModel::fit(&set(traces), 86_400, 2_000).unwrap();
        let holdout = report.holdout.unwrap();
        assert_eq!(holdout.interval_samples, 20);
        assert_eq!(holdout.refused_samples, 0);
        assert!(
            holdout.interval_coverage >= 0.9,
            "coverage {} below target",
            holdout.interval_coverage
        );
        assert!(holdout.coverage_wilson_lower > 0.7);
        let prediction = model
            .predict(&CostQuery {
                workload_family: "holdout-family".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 6,
                gates: 12,
                terms: 1,
                shots: 300,
                now_unix: 2_000,
            })
            .unwrap();
        assert!(prediction.interval_seconds.is_some());
        assert!(prediction.calibration_samples >= 19);
        assert_eq!(
            prediction.interval_method.as_deref(),
            Some("split_conformal_abs_residual_0.95")
        );
    }

    #[test]
    fn ood_range_refuses_interval_and_clock_skew_is_stale() {
        let mut traces = Vec::new();
        for index in 0..24u32 {
            let qubits = 4 + index % 3;
            let gates = 10 + index % 5;
            let shots = 100 + (index as u64 % 3) * 100;
            traces.push(shaped_trace(
                "train-family",
                qubits,
                gates,
                shots,
                shaped_seconds(qubits, gates, shots),
                DatasetSplit::Train,
            ));
        }
        for index in 0..20u32 {
            let qubits = 4 + index % 3;
            let gates = 10 + index % 5;
            let shots = 100 + (index as u64 % 3) * 100;
            traces.push(shaped_trace(
                "calibration-family",
                qubits,
                gates,
                shots,
                shaped_seconds(qubits, gates, shots),
                DatasetSplit::Validation,
            ));
        }
        let (model, _) = CalibratedCostModel::fit(&set(traces), 600, 2_000).unwrap();
        let ood = model
            .predict(&CostQuery {
                workload_family: "train-family".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 40,
                gates: 12,
                terms: 1,
                shots: 200,
                now_unix: 2_000,
            })
            .unwrap();
        assert_eq!(ood.status, CostStatus::OutOfDistribution);
        assert!(ood.interval_seconds.is_none());
        let skew = model
            .predict(&CostQuery {
                workload_family: "train-family".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 4,
                gates: 12,
                terms: 1,
                shots: 200,
                now_unix: 1_999,
            })
            .unwrap();
        assert_eq!(skew.status, CostStatus::Stale);
        let old = model
            .predict(&CostQuery {
                workload_family: "train-family".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 4,
                gates: 12,
                terms: 1,
                shots: 200,
                now_unix: 2_700,
            })
            .unwrap();
        assert_eq!(old.status, CostStatus::Stale);
    }

    #[test]
    fn ood_family_uses_method_fit_with_explicit_status() {
        let mut traces = Vec::new();
        for (family, shots) in [("a", 100u64), ("b", 200), ("c", 400)] {
            traces.push(trace(
                family,
                "local-statevector",
                "optimized-statevector",
                shots,
                0.001 * shots as f64,
                DatasetSplit::Train,
                CostSource::ActualLocal,
                None,
            ));
        }
        let (model, _) = CalibratedCostModel::fit(&set(traces), 86_400, 2_000).unwrap();
        let prediction = model
            .predict(&CostQuery {
                workload_family: "new-family".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized-statevector".to_string(),
                qubits: 4,
                gates: 10,
                terms: 2,
                shots: 300,
                now_unix: 2_000,
            })
            .unwrap();
        assert_eq!(prediction.status, CostStatus::OutOfDistribution);
        assert!(prediction.cost_microusd.is_none());
    }
}
