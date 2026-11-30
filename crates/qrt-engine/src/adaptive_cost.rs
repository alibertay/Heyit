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
pub const COST_MODEL_VERSION: &str = "qrt-calibrated-adaptive-cost-v1";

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
    pub mean_absolute_error_seconds: f64,
    pub median_absolute_percentage_error: f64,
    pub interval_coverage: f64,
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
    pub groups: Vec<GroupMetrics>,
    pub validation: Option<CalibrationMetrics>,
    pub holdout: Option<CalibrationMetrics>,
    pub unknown_policy: String,
}

pub struct CalibratedCostModel {
    fits: BTreeMap<String, LinearFit>,
    method_fits: BTreeMap<String, LinearFit>,
    cost_fits: BTreeMap<String, LinearFit>,
    provenance: String,
    max_age_seconds: u64,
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
    Ok(LinearFit {
        means,
        scales,
        coefficients,
        residual_std,
        samples: samples.len(),
        constant_mean: None,
        constant_cost: None,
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
        let model = Self {
            fits,
            method_fits,
            cost_fits,
            provenance: traces.provenance.clone(),
            max_age_seconds,
            samples: traces.traces.len(),
        };
        let report = model.report(traces, observed_unix)?;
        Ok((model, report))
    }

    fn report(&self, traces: &CostTraceSet, observed_unix: u64) -> Result<CalibratedCostReport> {
        let mut validation_errors = Vec::new();
        let mut holdout_errors = Vec::new();
        let mut validation_abs_pct = Vec::new();
        let mut holdout_abs_pct = Vec::new();
        let mut validation_covered = 0usize;
        let mut holdout_covered = 0usize;
        let mut validation_total = 0usize;
        let mut holdout_total = 0usize;
        let mut per_group: BTreeMap<String, (Vec<f64>, Vec<f64>, usize, usize)> = BTreeMap::new();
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
            if let (Some(seconds), Some((lower, upper))) =
                (prediction.seconds, prediction.interval_seconds)
            {
                let error = (seconds - trace.measured_seconds).abs();
                let pct = if trace.measured_seconds > 0.0 {
                    error / trace.measured_seconds
                } else {
                    error
                };
                let covered = trace.measured_seconds >= lower && trace.measured_seconds <= upper;
                if trace.split != DatasetSplit::Train {
                    let entry = per_group
                        .entry(group_key(trace))
                        .or_insert_with(|| (Vec::new(), Vec::new(), 0usize, 0usize));
                    entry.0.push(error);
                    entry.1.push(pct);
                    entry.3 += 1;
                    if covered {
                        entry.2 += 1;
                    }
                }
                match trace.split {
                    DatasetSplit::Validation => {
                        validation_errors.push(error);
                        validation_abs_pct.push(pct);
                        validation_total += 1;
                        if trace.measured_seconds >= lower && trace.measured_seconds <= upper {
                            validation_covered += 1;
                        }
                    }
                    DatasetSplit::Holdout => {
                        holdout_errors.push(error);
                        holdout_abs_pct.push(pct);
                        holdout_total += 1;
                        if trace.measured_seconds >= lower && trace.measured_seconds <= upper {
                            holdout_covered += 1;
                        }
                    }
                    DatasetSplit::Train => {}
                }
            }
        }
        let (train, validation, holdout, non_actual) = traces.counts();
        Ok(CalibratedCostReport {
            schema_version: COST_TRACE_SCHEMA_VERSION,
            model_version: COST_MODEL_VERSION.to_string(),
            generated_by: "qrt-engine adaptive_cost".to_string(),
            provenance: format!("{}; {}", self.provenance, self.provenance_note()),
            train_samples: train,
            validation_samples: validation,
            holdout_samples: holdout,
            non_actual_traces: non_actual,
            groups: self
                .fits
                .keys()
                .map(|key| {
                    let stats = per_group.get(key);
                    GroupMetrics {
                        key: key.clone(),
                        samples: self.fits[key].samples,
                        mean_absolute_error_seconds: stats
                            .map(|(errors, _, _, _)| {
                                errors.iter().sum::<f64>() / errors.len() as f64
                            })
                            .unwrap_or(self.fits[key].residual_std),
                        median_absolute_percentage_error: stats
                            .map(|(_, pcts, _, _)| median(pcts))
                            .unwrap_or(0.0),
                        interval_coverage: stats
                            .map(|(_, _, covered, total)| {
                                if *total == 0 {
                                    0.0
                                } else {
                                    *covered as f64 / *total as f64
                                }
                            })
                            .unwrap_or(0.0),
                    }
                })
                .collect(),
            validation: metrics(
                DatasetSplit::Validation,
                &validation_errors,
                &validation_abs_pct,
                validation_covered,
                validation_total,
            ),
            holdout: metrics(
                DatasetSplit::Holdout,
                &holdout_errors,
                &holdout_abs_pct,
                holdout_covered,
                holdout_total,
            ),
            unknown_policy:
                "Unknown cost/method is never zero. Provider prices are absent unless a measured trace explicitly carries them."
                    .to_string(),
        })
    }

    fn provenance_note(&self) -> String {
        format!(
            "fits={}; method_fits={}; cost_fits={}; samples={}; max_age_seconds={}",
            self.fits.len(),
            self.method_fits.len(),
            self.cost_fits.len(),
            self.samples,
            self.max_age_seconds
        )
    }

    pub fn predict(&self, query: &CostQuery) -> Result<CostPrediction> {
        if query.shots == 0 || query.terms == 0 || query.qubits == 0 {
            return Err(RuntimeError::invalid("cost query has a zero dimension"));
        }
        if query.method.is_empty() || query.backend.is_empty() {
            return Err(RuntimeError::invalid("cost query method/backend is empty"));
        }
        let key = format!(
            "{}|{}|{}",
            query.backend, query.method, query.workload_family
        );
        let method_key = format!("{}|{}", query.backend, query.method);
        let global = global_method_key(&query.method);
        let (fit, status) = if let Some(fit) = self.fits.get(&key) {
            (fit, CostStatus::Calibrated)
        } else if let Some(fit) = self
            .method_fits
            .get(&method_key)
            .or_else(|| self.method_fits.get(&global))
        {
            (fit, CostStatus::OutOfDistribution)
        } else {
            return Ok(CostPrediction {
                status: CostStatus::Unknown,
                seconds: None,
                interval_seconds: None,
                cost_microusd: None,
                samples: 0,
                model_version: COST_MODEL_VERSION.to_string(),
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
        let predicted = fit.constant_mean.unwrap_or_else(|| {
            raw.iter()
                .enumerate()
                .map(|(dim, value)| {
                    fit.coefficients[dim] * ((value - fit.means[dim]) / fit.scales[dim])
                })
                .sum::<f64>()
        });
        let seconds = if predicted.is_finite() {
            predicted.max(1e-9)
        } else {
            return Err(RuntimeError::internal(
                "calibrated cost prediction is not finite",
            ));
        };
        let margin = (1.96 * fit.residual_std).max(1e-9);
        let cost = self.cost_fits.get(&key).map(|cost_fit| {
            cost_fit.constant_cost.unwrap_or_else(|| {
                let c = cost_fit
                    .coefficients
                    .iter()
                    .enumerate()
                    .map(|(dim, coefficient)| {
                        coefficient * ((raw[dim] - cost_fit.means[dim]) / cost_fit.scales[dim])
                    })
                    .sum::<f64>();
                c.max(0.0).round() as u64
            })
        });
        Ok(CostPrediction {
            status,
            seconds: Some(seconds),
            interval_seconds: Some(((seconds - margin).max(0.0), seconds + margin)),
            cost_microusd: cost,
            samples: fit.samples,
            model_version: COST_MODEL_VERSION.to_string(),
            notes: if status == CostStatus::OutOfDistribution {
                "Query family was absent from training data; method-level fit used and marked OOD."
                    .to_string()
            } else {
                "Local measured-data calibration; does not include provider queue/billing."
                    .to_string()
            },
        })
    }

    pub fn supported_methods(&self) -> Vec<String> {
        self.method_fits.keys().cloned().collect()
    }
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

fn metrics(
    split: DatasetSplit,
    errors: &[f64],
    abs_pct: &[f64],
    covered: usize,
    total: usize,
) -> Option<CalibrationMetrics> {
    if errors.is_empty() {
        return None;
    }
    Some(CalibrationMetrics {
        split,
        samples: errors.len(),
        mean_absolute_error_seconds: errors.iter().sum::<f64>() / errors.len() as f64,
        median_absolute_percentage_error: median(abs_pct),
        interval_coverage: if total == 0 {
            0.0
        } else {
            covered as f64 / total as f64
        },
    })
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
        assert_eq!(prediction.status, CostStatus::Calibrated);
        assert!(prediction.seconds.unwrap() > 0.0);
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
            .join("adaptive_cost_calibration.json");
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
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
