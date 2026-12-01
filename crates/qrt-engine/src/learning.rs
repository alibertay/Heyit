//! Bounded local observation learning for the Smart Router.
//!
//! The pipeline ingests actual local QEA observations (durable `QeaRecord`
//! records or graph QEA node timelines), fits a small deterministic per-target
//! latency/quality model, evaluates it on time-ordered validation and holdout
//! rows, and exposes explicit shadow/promote/rollback/kill controls. The model
//! may only reorder or narrow the caller-provided eligible local targets during
//! planning. It cannot add a target, bypass a hard constraint, spend money or
//! perform online exploration. Synthetic, intercepted-provider and
//! counterfactual rows are classified separately and are not production
//! training evidence.
//!
//! `predict` returns a conservative fallback whenever provenance, age, drift,
//! workload family or feature ranges are outside the trained envelope. The
//! deterministic router baseline is always retained.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use qrt_core::{hash_bytes, BackendKind, Result, RuntimeError};

use crate::adaptive_eval::DatasetSplit;
use crate::execution_graph::GraphExecution;
use crate::qea::{
    classify_training_sources, ModelGate, ModelProvenance, QeaDriftStatus, QeaEvidenceSource,
    QeaRecord, TrainingSetClassification,
};

pub const LEARNING_SCHEMA_VERSION: u32 = 1;
pub const LEARNING_PROTOCOL_VERSION: &str = "qrt-learning/1";
pub const LEARNING_MODEL_VERSION: &str = "qrt-local-learning-v1";
pub const LEARNING_MAX_OBSERVATIONS: usize = 100_000;
pub const LEARNING_MAX_FAMILIES: usize = 512;
pub const LEARNING_MAX_HISTORY: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningObservation {
    pub record_id: String,
    pub family: String,
    pub backend: String,
    pub method: String,
    pub qubits: u32,
    pub gates: u32,
    pub shots: u64,
    pub latency_seconds: f64,
    pub quality_half_width: Option<f64>,
    pub actual_cost_microusd: Option<u64>,
    pub recorded_unix: u64,
    pub evidence: QeaEvidenceSource,
}

impl LearningObservation {
    pub fn validate(&self) -> Result<()> {
        if self.record_id.is_empty() || self.record_id.len() > 256 {
            return Err(RuntimeError::invalid("learning record id is invalid"));
        }
        if self.family.is_empty()
            || self.family.len() > 128
            || self.family.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid("learning family is invalid"));
        }
        if self.backend.is_empty() || self.backend.len() > 128 {
            return Err(RuntimeError::invalid("learning backend id is invalid"));
        }
        if self.method.is_empty() || self.method.len() > 128 {
            return Err(RuntimeError::invalid("learning method id is invalid"));
        }
        if self.qubits == 0 || self.qubits > 1024 {
            return Err(RuntimeError::invalid(
                "learning qubit feature is outside a safe range",
            ));
        }
        if self.gates == 0 || self.gates > 10_000_000 {
            return Err(RuntimeError::invalid(
                "learning gate feature is outside a safe range",
            ));
        }
        if self.shots == 0 || self.shots > 100_000_000 {
            return Err(RuntimeError::invalid(
                "learning shot feature is outside a safe range",
            ));
        }
        if !self.latency_seconds.is_finite() || self.latency_seconds <= 0.0 {
            return Err(RuntimeError::invalid(
                "learning latency must be finite and positive",
            ));
        }
        if let Some(width) = self.quality_half_width {
            if !width.is_finite() || width < 0.0 {
                return Err(RuntimeError::invalid(
                    "learning quality half-width must be finite and nonnegative",
                ));
            }
        }
        Ok(())
    }

    pub fn from_qea_record(record: &QeaRecord) -> Result<Option<Self>> {
        record.verify()?;
        if record.evidence != QeaEvidenceSource::ActualLocal {
            return Ok(None);
        }
        let Some(family) = record.provenance.workload_family.clone() else {
            return Ok(None);
        };
        let (Some(qubits), Some(gates)) = (
            record.provenance.circuit_qubits,
            record.provenance.circuit_gates,
        ) else {
            return Ok(None);
        };
        let Some(shots) = record.provenance.completed_shots else {
            return Ok(None);
        };
        let latency = record
            .stages
            .iter()
            .find(|stage| stage.stage == "run")
            .and_then(|stage| stage.observed_seconds)
            .filter(|value| *value > 0.0)
            .or_else(|| {
                record
                    .stages
                    .iter()
                    .find(|stage| stage.stage == "total")
                    .and_then(|stage| stage.observed_seconds)
                    .filter(|value| *value > 0.0)
            });
        let Some(latency_seconds) = latency else {
            return Ok(None);
        };
        let observation = Self {
            record_id: record.record_id.clone(),
            family,
            backend: record.decision.chosen_backend.clone(),
            method: record
                .decision
                .chosen_method
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            qubits,
            gates,
            shots,
            latency_seconds,
            quality_half_width: record.quality.observed_half_width,
            actual_cost_microusd: record.money.actual_microusd,
            recorded_unix: record.created_unix,
            evidence: record.evidence,
        };
        observation.validate()?;
        Ok(Some(observation))
    }

    /// Convert actual local graph children into observations. Provider children
    /// are deliberately excluded here: their transport is intercepted offline
    /// evidence, not measured local latency.
    pub fn from_graph_execution(
        execution: &GraphExecution,
        family: &str,
        qubits: u32,
        gates: u32,
    ) -> Result<Vec<Self>> {
        let mut observations = Vec::new();
        for result in &execution.results {
            if !result.succeeded() || result.shots_observed == 0 {
                continue;
            }
            let (Some(target), Some(outcome)) = (result.target.as_ref(), result.outcome.as_ref())
            else {
                continue;
            };
            if !matches!(outcome.provenance.backend_kind, BackendKind::Simulator) {
                continue;
            }
            let elapsed = result
                .finished_unix_micros
                .saturating_sub(result.started_unix_micros);
            if elapsed == 0 {
                continue;
            }
            let observation = Self {
                record_id: format!(
                    "{}:{}:{}:{}",
                    execution.graph.graph_id,
                    result.node_id,
                    result.attempt_id,
                    result.finished_unix_micros
                ),
                family: family.to_string(),
                backend: target.engine.clone(),
                method: target.method.clone(),
                qubits,
                gates,
                shots: result.shots_observed,
                latency_seconds: elapsed as f64 / 1_000_000.0,
                quality_half_width: None,
                actual_cost_microusd: outcome.provenance.actual_cost_microusd,
                recorded_unix: result.finished_unix_micros / 1_000_000,
                evidence: QeaEvidenceSource::ActualLocal,
            };
            observation.validate()?;
            observations.push(observation);
        }
        Ok(observations)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningDataset {
    pub schema_version: u32,
    pub protocol_version: String,
    pub observations: Vec<LearningObservation>,
    pub skipped_not_actual: usize,
    pub skipped_unlabelled: usize,
    pub source_hash: String,
}

impl LearningDataset {
    pub fn new(observations: Vec<LearningObservation>) -> Result<Self> {
        if observations.len() > LEARNING_MAX_OBSERVATIONS {
            return Err(RuntimeError::budget(
                "learning dataset exceeds the bounded observation count",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(observations.len());
        for observation in observations {
            observation.validate()?;
            if !seen.insert(observation.record_id.clone()) {
                return Err(RuntimeError::invalid(
                    "learning dataset contains duplicate observation ids",
                ));
            }
            rows.push(observation);
        }
        rows.sort_by(|left, right| {
            (left.recorded_unix, &left.record_id).cmp(&(right.recorded_unix, &right.record_id))
        });
        let mut dataset = Self {
            schema_version: LEARNING_SCHEMA_VERSION,
            protocol_version: LEARNING_PROTOCOL_VERSION.to_string(),
            observations: rows,
            skipped_not_actual: 0,
            skipped_unlabelled: 0,
            source_hash: String::new(),
        };
        dataset.source_hash = dataset.compute_hash()?;
        Ok(dataset)
    }

    pub fn from_qea_records(records: &[QeaRecord]) -> Result<Self> {
        let mut rows = Vec::new();
        let mut skipped_not_actual = 0;
        let mut skipped_unlabelled = 0;
        for record in records {
            match LearningObservation::from_qea_record(record)? {
                Some(observation) => rows.push(observation),
                None => {
                    if record.evidence != QeaEvidenceSource::ActualLocal {
                        skipped_not_actual += 1;
                    } else {
                        skipped_unlabelled += 1;
                    }
                }
            }
        }
        let mut dataset = Self::new(rows)?;
        dataset.skipped_not_actual = skipped_not_actual;
        dataset.skipped_unlabelled = skipped_unlabelled;
        dataset.source_hash = dataset.compute_hash()?;
        Ok(dataset)
    }

    pub fn from_graph_executions(
        executions: &[GraphExecution],
        family: &str,
        qubits: u32,
        gates: u32,
    ) -> Result<Self> {
        let mut rows = Vec::new();
        for execution in executions {
            rows.extend(LearningObservation::from_graph_execution(
                execution, family, qubits, gates,
            )?);
        }
        Self::new(rows)
    }

    fn compute_hash(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.source_hash.clear();
        Ok(hash_bytes(&serde_json::to_vec(&copy)?))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != LEARNING_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learning dataset schema version",
            ));
        }
        if self.protocol_version != LEARNING_PROTOCOL_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learning dataset protocol version",
            ));
        }
        if self.observations.len() > LEARNING_MAX_OBSERVATIONS {
            return Err(RuntimeError::budget(
                "learning dataset exceeds the bounded observation count",
            ));
        }
        let mut ids = BTreeSet::new();
        for observation in &self.observations {
            observation.validate()?;
            if !ids.insert(observation.record_id.clone()) {
                return Err(RuntimeError::invalid(
                    "learning dataset has duplicate observation ids",
                ));
            }
        }
        if self.source_hash != self.compute_hash()? {
            return Err(RuntimeError::invalid(
                "learning dataset hash is not content-bound",
            ));
        }
        Ok(())
    }

    pub fn families(&self) -> BTreeSet<String> {
        self.observations
            .iter()
            .map(|observation| observation.family.clone())
            .collect()
    }

    pub fn evidence_sources(&self) -> Vec<QeaEvidenceSource> {
        self.observations
            .iter()
            .map(|observation| observation.evidence)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningConfig {
    pub enabled: bool,
    pub shadow_mode: bool,
    pub kill_switch: bool,
    pub min_train_rows: usize,
    pub min_validation_rows: usize,
    pub min_holdout_rows: usize,
    pub validation_fraction: f64,
    pub holdout_fraction: f64,
    pub max_relative_holdout_error: f64,
    pub drift_window: usize,
    pub drift_threshold: f64,
    pub ood_range_multiplier: f64,
    pub max_age_seconds: u64,
    pub max_observations: usize,
    pub holdout_families: Vec<String>,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            shadow_mode: true,
            kill_switch: false,
            min_train_rows: 6,
            min_validation_rows: 1,
            min_holdout_rows: 1,
            validation_fraction: 0.2,
            holdout_fraction: 0.2,
            max_relative_holdout_error: 0.75,
            drift_window: 8,
            drift_threshold: 0.75,
            ood_range_multiplier: 1.5,
            max_age_seconds: 86_400,
            max_observations: 4096,
            holdout_families: Vec::new(),
        }
    }
}

impl LearningConfig {
    pub fn validate(&self) -> Result<()> {
        if self.min_train_rows == 0 {
            return Err(RuntimeError::invalid(
                "learning min_train_rows must be positive",
            ));
        }
        if self.min_validation_rows == 0 || self.min_holdout_rows == 0 {
            return Err(RuntimeError::invalid(
                "learning validation and holdout minimum rows must be positive",
            ));
        }
        if !(0.0..0.5).contains(&self.validation_fraction)
            || !(0.0..0.5).contains(&self.holdout_fraction)
            || self.validation_fraction + self.holdout_fraction >= 0.9
        {
            return Err(RuntimeError::invalid(
                "learning validation/holdout fractions are outside a safe range",
            ));
        }
        if !self.max_relative_holdout_error.is_finite()
            || !(0.0..=10.0).contains(&self.max_relative_holdout_error)
        {
            return Err(RuntimeError::invalid(
                "learning holdout error threshold is outside a safe range",
            ));
        }
        if self.drift_window < 2 || self.drift_window > 4096 {
            return Err(RuntimeError::invalid(
                "learning drift window is outside a safe range",
            ));
        }
        if !self.drift_threshold.is_finite() || !(0.0..=10.0).contains(&self.drift_threshold) {
            return Err(RuntimeError::invalid(
                "learning drift threshold is outside a safe range",
            ));
        }
        if !self.ood_range_multiplier.is_finite()
            || !(1.0..=10.0).contains(&self.ood_range_multiplier)
        {
            return Err(RuntimeError::invalid(
                "learning OOD range multiplier is outside a safe range",
            ));
        }
        if self.max_age_seconds == 0 || self.max_age_seconds > 31_536_000 {
            return Err(RuntimeError::invalid(
                "learning max_age_seconds is outside a safe range",
            ));
        }
        if self.max_observations < self.min_train_rows
            || self.max_observations > LEARNING_MAX_OBSERVATIONS
        {
            return Err(RuntimeError::invalid(
                "learning max_observations is outside a safe range",
            ));
        }
        if self.holdout_families.len() > LEARNING_MAX_FAMILIES {
            return Err(RuntimeError::budget(
                "learning family holdout list exceeds its bound",
            ));
        }
        for family in &self.holdout_families {
            if family.is_empty() || family.len() > 128 || family.chars().any(char::is_control) {
                return Err(RuntimeError::invalid(
                    "learning holdout family is not a bounded safe label",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearnedTarget {
    pub family: String,
    pub backend: String,
    pub method: String,
    pub samples: usize,
    pub qubit_min: u32,
    pub qubit_max: u32,
    pub gate_min: u32,
    pub gate_max: u32,
    pub shot_min: u64,
    pub shot_max: u64,
    pub intercept_seconds: f64,
    pub per_shot_seconds: f64,
    pub latency_rmse_seconds: f64,
    pub mean_quality_half_width: Option<f64>,
    pub last_unix: u64,
}

impl LearnedTarget {
    fn key(family: &str, backend: &str, method: &str) -> String {
        format!("{family}\u{1f}{backend}\u{1f}{method}")
    }

    fn fit(rows: &[&LearningObservation]) -> Result<Self> {
        if rows.is_empty() {
            return Err(RuntimeError::internal("empty learning target group"));
        }
        let family = rows[0].family.clone();
        let backend = rows[0].backend.clone();
        let method = rows[0].method.clone();
        let mut qubit_min = u32::MAX;
        let mut qubit_max = 0u32;
        let mut gate_min = u32::MAX;
        let mut gate_max = 0u32;
        let mut shot_min = u64::MAX;
        let mut shot_max = 0u64;
        let mut latency_sum = 0.0f64;
        let mut quality_sum = 0.0f64;
        let mut quality_count = 0usize;
        let mut last_unix = 0u64;
        for row in rows {
            if row.family != family || row.backend != backend || row.method != method {
                return Err(RuntimeError::internal(
                    "learning target group mixed incompatible rows",
                ));
            }
            qubit_min = qubit_min.min(row.qubits);
            qubit_max = qubit_max.max(row.qubits);
            gate_min = gate_min.min(row.gates);
            gate_max = gate_max.max(row.gates);
            shot_min = shot_min.min(row.shots);
            shot_max = shot_max.max(row.shots);
            latency_sum += row.latency_seconds;
            last_unix = last_unix.max(row.recorded_unix);
            if let Some(width) = row.quality_half_width {
                quality_sum += width;
                quality_count += 1;
            }
        }
        let n = rows.len() as f64;
        let mean_latency = latency_sum / n;
        let (intercept_seconds, per_shot_seconds) = if shot_min == shot_max {
            (mean_latency, 0.0)
        } else {
            let mean_shots = rows.iter().map(|row| row.shots as f64).sum::<f64>() / n;
            let mut covariance = 0.0f64;
            let mut variance = 0.0f64;
            for row in rows {
                let dx = row.shots as f64 - mean_shots;
                covariance += dx * (row.latency_seconds - mean_latency);
                variance += dx * dx;
            }
            if variance <= f64::EPSILON {
                (mean_latency, 0.0)
            } else {
                let slope = (covariance / variance).max(0.0);
                let intercept = (mean_latency - slope * mean_shots).max(1e-9);
                (intercept, slope)
            }
        };
        let mut squared_sum = 0.0f64;
        for row in rows {
            let predicted = intercept_seconds + per_shot_seconds * row.shots as f64;
            let error = row.latency_seconds - predicted;
            squared_sum += error * error;
        }
        let latency_rmse_seconds = (squared_sum / n).sqrt();
        Ok(Self {
            family,
            backend,
            method,
            samples: rows.len(),
            qubit_min,
            qubit_max,
            gate_min,
            gate_max,
            shot_min,
            shot_max,
            intercept_seconds,
            per_shot_seconds,
            latency_rmse_seconds,
            mean_quality_half_width: if quality_count == 0 {
                None
            } else {
                Some(quality_sum / quality_count as f64)
            },
            last_unix,
        })
    }

    pub fn predict_latency_seconds(&self, shots: u64) -> f64 {
        (self.intercept_seconds + self.per_shot_seconds * shots as f64).max(1e-9)
    }

    fn within_envelope(&self, row: &LearningObservation, multiplier: f64) -> bool {
        let shot_low = (self.shot_min as f64 / multiplier).max(1.0);
        let shot_high = (self.shot_max as f64 * multiplier).max(shot_low);
        let qubit_low = (self.qubit_min as f64 / multiplier).max(1.0);
        let qubit_high = (self.qubit_max as f64 * multiplier).max(qubit_low);
        let gate_low = (self.gate_min as f64 / multiplier).max(1.0);
        let gate_high = (self.gate_max as f64 * multiplier).max(gate_low);
        (row.shots as f64) >= shot_low
            && (row.shots as f64) <= shot_high
            && (row.qubits as f64) >= qubit_low
            && (row.qubits as f64) <= qubit_high
            && (row.gates as f64) >= gate_low
            && (row.gates as f64) <= gate_high
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelMetrics {
    pub rows: usize,
    pub mae_seconds: f64,
    pub relative_mae: f64,
    pub within_50_percent: f64,
    pub within_factor_two: f64,
}

impl ModelMetrics {
    fn empty() -> Self {
        Self {
            rows: 0,
            mae_seconds: 0.0,
            relative_mae: 0.0,
            within_50_percent: 0.0,
            within_factor_two: 0.0,
        }
    }

    fn evaluate(model: &LearnedModel, rows: &[&LearningObservation]) -> Self {
        if rows.is_empty() {
            return Self::empty();
        }
        let mut absolute = 0.0f64;
        let mut relative = 0.0f64;
        let mut within_50 = 0usize;
        let mut within_two = 0usize;
        for row in rows {
            let predicted = model
                .targets
                .get(&LearnedTarget::key(&row.family, &row.backend, &row.method))
                .map(|target| target.predict_latency_seconds(row.shots))
                .unwrap_or_else(|| {
                    model
                        .family_baseline(&row.family)
                        .unwrap_or(row.latency_seconds)
                });
            let error = (predicted - row.latency_seconds).abs();
            absolute += error;
            relative += error / row.latency_seconds.max(1e-9);
            if error <= 0.5 * row.latency_seconds {
                within_50 += 1;
            }
            if error <= row.latency_seconds {
                within_two += 1;
            }
        }
        let n = rows.len() as f64;
        Self {
            rows: rows.len(),
            mae_seconds: absolute / n,
            relative_mae: relative / n,
            within_50_percent: within_50 as f64 / n,
            within_factor_two: within_two as f64 / n,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromotionDecision {
    pub eligible: bool,
    pub promoted: bool,
    pub reasons: Vec<String>,
    pub validation_relative_mae: f64,
    pub holdout_relative_mae: f64,
    pub drift_status: QeaDriftStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearnedModel {
    pub schema_version: u32,
    pub protocol_version: String,
    pub model_version: String,
    pub planner_version: String,
    pub provenance: ModelProvenance,
    pub training_source: TrainingSetClassification,
    pub dataset_hash: String,
    pub train_rows: usize,
    pub validation_rows: usize,
    pub holdout_rows: usize,
    pub train_families: BTreeSet<String>,
    pub validation_families: BTreeSet<String>,
    pub holdout_families: BTreeSet<String>,
    pub targets: BTreeMap<String, LearnedTarget>,
    pub validation: ModelMetrics,
    pub holdout: ModelMetrics,
    pub config: LearningConfig,
    pub notes: Vec<String>,
}

impl LearnedModel {
    fn compute_version(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.model_version.clear();
        copy.provenance.model_version.clear();
        Ok(hash_bytes(&serde_json::to_vec(&copy)?))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != LEARNING_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learned model schema version",
            ));
        }
        if self.protocol_version != LEARNING_PROTOCOL_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learned model protocol version",
            ));
        }
        if self.model_version.len() != 64
            || !self
                .model_version
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        {
            return Err(RuntimeError::invalid(
                "learned model version is not a content hash",
            ));
        }
        if self.model_version != self.compute_version()? {
            return Err(RuntimeError::invalid(
                "learned model version is not content-bound",
            ));
        }
        self.config.validate()?;
        if self.targets.is_empty() || self.targets.len() > LEARNING_MAX_FAMILIES {
            return Err(RuntimeError::invalid(
                "learned model target count is outside a safe range",
            ));
        }
        for target in self.targets.values() {
            if !target.intercept_seconds.is_finite()
                || target.intercept_seconds < 0.0
                || !target.per_shot_seconds.is_finite()
                || target.per_shot_seconds < 0.0
                || !target.latency_rmse_seconds.is_finite()
            {
                return Err(RuntimeError::invalid(
                    "learned target coefficients are invalid",
                ));
            }
        }
        Ok(())
    }

    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    pub fn family_baseline(&self, family: &str) -> Option<f64> {
        let mut weighted = 0.0f64;
        let mut samples = 0usize;
        for target in self
            .targets
            .values()
            .filter(|target| target.family == family)
        {
            weighted += target.intercept_seconds * target.samples as f64;
            samples += target.samples;
        }
        (samples > 0).then(|| weighted / samples as f64)
    }

    pub fn predict(&self, query: &LearningQuery, now_unix: u64) -> LearningPrediction {
        if let Err(error) = query.validate() {
            return LearningPrediction::fallback(self, format!("invalid query: {error}"));
        }
        let gate = self
            .provenance
            .validate_for_inference(now_unix, &query.family);
        if !gate.allowed {
            return LearningPrediction::fallback_from_gate(self, gate);
        }
        let Some(target) = self.targets.get(&LearnedTarget::key(
            &query.family,
            &query.backend,
            &query.method,
        )) else {
            return LearningPrediction::fallback(
                self,
                format!(
                    "no learned target for family '{}' backend '{}' method '{}'; out-of-distribution fallback",
                    query.family, query.backend, query.method
                ),
            );
        };
        let probe = LearningObservation {
            record_id: "query".to_string(),
            family: query.family.clone(),
            backend: query.backend.clone(),
            method: query.method.clone(),
            qubits: query.qubits,
            gates: query.gates,
            shots: query.shots,
            latency_seconds: 1.0,
            quality_half_width: None,
            actual_cost_microusd: None,
            recorded_unix: now_unix,
            evidence: QeaEvidenceSource::ActualLocal,
        };
        if !target.within_envelope(&probe, self.config.ood_range_multiplier) {
            return LearningPrediction::fallback(
                self,
                "query features are outside the trained envelope; out-of-distribution fallback"
                    .to_string(),
            );
        }
        let latency = target.predict_latency_seconds(query.shots);
        let uncertainty = target.latency_rmse_seconds.max(latency * 0.1).max(1e-9);
        LearningPrediction {
            model_version: Some(self.model_version.clone()),
            allowed: true,
            fallback: false,
            reason: format!(
                "learned target '{}' predicts {latency:.9}s with {uncertainty:.9}s training RMSE",
                target.backend
            ),
            latency_seconds: Some(latency),
            uncertainty_seconds: Some(uncertainty),
            quality_half_width: target.mean_quality_half_width,
            validation_relative_mae: self.validation.relative_mae,
            holdout_relative_mae: self.holdout.relative_mae,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningQuery {
    pub family: String,
    pub backend: String,
    pub method: String,
    pub qubits: u32,
    pub gates: u32,
    pub shots: u64,
}

impl LearningQuery {
    pub fn validate(&self) -> Result<()> {
        if self.family.is_empty()
            || self.family.len() > 128
            || self.family.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid("learning query family is invalid"));
        }
        if self.backend.is_empty() || self.backend.len() > 128 {
            return Err(RuntimeError::invalid("learning query backend is invalid"));
        }
        if self.method.is_empty() || self.method.len() > 128 {
            return Err(RuntimeError::invalid("learning query method is invalid"));
        }
        if self.qubits == 0 || self.qubits > 1024 {
            return Err(RuntimeError::invalid(
                "learning query qubit count is outside a safe range",
            ));
        }
        if self.gates == 0 || self.gates > 10_000_000 {
            return Err(RuntimeError::invalid(
                "learning query gate count is outside a safe range",
            ));
        }
        if self.shots == 0 || self.shots > 100_000_000 {
            return Err(RuntimeError::invalid(
                "learning query shot count is outside a safe range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningPrediction {
    pub model_version: Option<String>,
    pub allowed: bool,
    pub fallback: bool,
    pub reason: String,
    pub latency_seconds: Option<f64>,
    pub uncertainty_seconds: Option<f64>,
    pub quality_half_width: Option<f64>,
    pub validation_relative_mae: f64,
    pub holdout_relative_mae: f64,
}

impl LearningPrediction {
    fn fallback(model: &LearnedModel, reason: String) -> Self {
        Self {
            model_version: Some(model.model_version.clone()),
            allowed: false,
            fallback: true,
            reason,
            latency_seconds: None,
            uncertainty_seconds: None,
            quality_half_width: None,
            validation_relative_mae: model.validation.relative_mae,
            holdout_relative_mae: model.holdout.relative_mae,
        }
    }

    fn fallback_from_gate(model: &LearnedModel, gate: ModelGate) -> Self {
        Self {
            model_version: Some(model.model_version.clone()),
            allowed: false,
            fallback: gate.fallback,
            reason: gate.reason,
            latency_seconds: None,
            uncertainty_seconds: None,
            quality_half_width: None,
            validation_relative_mae: model.validation.relative_mae,
            holdout_relative_mae: model.holdout.relative_mae,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningFitReport {
    pub schema_version: u32,
    pub dataset_hash: String,
    pub model_version: String,
    pub train_rows: usize,
    pub validation_rows: usize,
    pub holdout_rows: usize,
    pub train_families: BTreeSet<String>,
    pub validation_families: BTreeSet<String>,
    pub holdout_families: BTreeSet<String>,
    pub validation: ModelMetrics,
    pub holdout: ModelMetrics,
    pub drift_status: QeaDriftStatus,
    pub promotion: PromotionDecision,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningHistoryEntry {
    pub model_version: String,
    pub fitted_unix: u64,
    pub promoted_unix: Option<u64>,
    pub rolled_back_unix: Option<u64>,
    pub holdout_relative_mae: f64,
    pub drift_status: QeaDriftStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningState {
    pub schema_version: u32,
    pub protocol_version: String,
    pub config: LearningConfig,
    pub observations: Vec<LearningObservation>,
    pub candidate: Option<LearnedModel>,
    pub promoted: Option<LearnedModel>,
    pub history: Vec<LearningHistoryEntry>,
    pub ingest_count: u64,
    pub predict_count: u64,
    pub fallback_count: u64,
    pub promotion_count: u64,
    pub rollback_count: u64,
    pub kill_count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningPipeline {
    state: LearningState,
}

impl LearningPipeline {
    pub fn new(config: LearningConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            state: LearningState {
                schema_version: LEARNING_SCHEMA_VERSION,
                protocol_version: LEARNING_PROTOCOL_VERSION.to_string(),
                config,
                observations: Vec::new(),
                candidate: None,
                promoted: None,
                history: Vec::new(),
                ingest_count: 0,
                predict_count: 0,
                fallback_count: 0,
                promotion_count: 0,
                rollback_count: 0,
                kill_count: 0,
            },
        })
    }

    pub fn from_state(state: LearningState) -> Result<Self> {
        if state.schema_version != LEARNING_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learning state schema version",
            ));
        }
        if state.protocol_version != LEARNING_PROTOCOL_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported learning state protocol version",
            ));
        }
        state.config.validate()?;
        if state.observations.len() > state.config.max_observations {
            return Err(RuntimeError::budget(
                "learning state observation count exceeds its bound",
            ));
        }
        for observation in &state.observations {
            observation.validate()?;
        }
        if let Some(model) = &state.candidate {
            model.validate()?;
        }
        if let Some(model) = &state.promoted {
            model.validate()?;
        }
        if state.history.len() > LEARNING_MAX_HISTORY {
            return Err(RuntimeError::budget("learning history exceeds its bound"));
        }
        Ok(Self { state })
    }

    pub fn state(&self) -> &LearningState {
        &self.state
    }

    pub fn config(&self) -> &LearningConfig {
        &self.state.config
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.state.config.enabled = enabled;
    }

    pub fn set_shadow(&mut self, shadow: bool) {
        self.state.config.shadow_mode = shadow;
    }

    pub fn kill(&mut self) {
        self.state.config.kill_switch = true;
        self.state.kill_count = self.state.kill_count.saturating_add(1);
    }

    pub fn clear_kill(&mut self) {
        self.state.config.kill_switch = false;
    }

    /// Roll back to the deterministic baseline. The promoted model is removed,
    /// statistics are retained only as history, and no future inference occurs
    /// until an explicit new promotion.
    pub fn rollback(&mut self, now_unix: u64) {
        if let Some(model) = self.state.promoted.take() {
            self.state.history.push(LearningHistoryEntry {
                model_version: model.model_version,
                fitted_unix: model.provenance.fitted_unix,
                promoted_unix: None,
                rolled_back_unix: Some(now_unix),
                holdout_relative_mae: model.holdout.relative_mae,
                drift_status: model.provenance.drift_status,
            });
            trim_history(&mut self.state.history);
        }
        self.state.config.enabled = false;
        self.state.config.shadow_mode = true;
        self.state.rollback_count = self.state.rollback_count.saturating_add(1);
    }

    pub fn ingest_records(&mut self, records: &[QeaRecord]) -> Result<LearningIngestReport> {
        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut seen = self
            .state
            .observations
            .iter()
            .map(|observation| observation.record_id.clone())
            .collect::<BTreeSet<_>>();
        for record in records {
            match LearningObservation::from_qea_record(record)? {
                Some(observation) => {
                    if seen.insert(observation.record_id.clone()) {
                        self.state.observations.push(observation);
                        added += 1;
                    } else {
                        skipped += 1;
                    }
                }
                None => skipped += 1,
            }
        }
        self.trim_observations();
        self.state.ingest_count = self.state.ingest_count.saturating_add(added as u64);
        Ok(LearningIngestReport {
            added,
            skipped,
            retained: self.state.observations.len(),
        })
    }

    pub fn ingest_graph(
        &mut self,
        execution: &GraphExecution,
        family: &str,
        qubits: u32,
        gates: u32,
    ) -> Result<LearningIngestReport> {
        let observations =
            LearningObservation::from_graph_execution(execution, family, qubits, gates)?;
        let mut seen = self
            .state
            .observations
            .iter()
            .map(|observation| observation.record_id.clone())
            .collect::<BTreeSet<_>>();
        let mut added = 0usize;
        let mut skipped = 0usize;
        for observation in observations {
            if seen.insert(observation.record_id.clone()) {
                self.state.observations.push(observation);
                added += 1;
            } else {
                skipped += 1;
            }
        }
        self.trim_observations();
        self.state.ingest_count = self.state.ingest_count.saturating_add(added as u64);
        Ok(LearningIngestReport {
            added,
            skipped,
            retained: self.state.observations.len(),
        })
    }

    pub fn ingest_observations(
        &mut self,
        observations: Vec<LearningObservation>,
    ) -> Result<LearningIngestReport> {
        let mut seen = self
            .state
            .observations
            .iter()
            .map(|observation| observation.record_id.clone())
            .collect::<BTreeSet<_>>();
        let mut added = 0usize;
        let mut skipped = 0usize;
        for observation in observations {
            observation.validate()?;
            if seen.insert(observation.record_id.clone()) {
                self.state.observations.push(observation);
                added += 1;
            } else {
                skipped += 1;
            }
        }
        self.trim_observations();
        self.state.ingest_count = self.state.ingest_count.saturating_add(added as u64);
        Ok(LearningIngestReport {
            added,
            skipped,
            retained: self.state.observations.len(),
        })
    }

    fn trim_observations(&mut self) {
        let max = self.state.config.max_observations;
        if self.state.observations.len() > max {
            let excess = self.state.observations.len() - max;
            self.state.observations.drain(0..excess);
        }
    }

    pub fn dataset(&self) -> Result<LearningDataset> {
        LearningDataset::new(self.state.observations.clone())
    }

    /// Fit a candidate model. Fitting never promotes it; promotion is explicit.
    pub fn fit(&mut self, now_unix: u64) -> Result<LearningFitReport> {
        self.state.config.validate()?;
        let dataset = self.dataset()?;
        let classification = classify_training_sources(&dataset.evidence_sources(), false)?;
        if !classification.production_eligible {
            return Err(RuntimeError::unsupported(
                "synthetic or replay observations cannot train a production model",
            )
            .with_detail("code", "SYNTHETIC_TRAINING_REFUSED"));
        }
        let splits = split_dataset(&dataset, &self.state.config)?;
        let mut groups: BTreeMap<String, Vec<&LearningObservation>> = BTreeMap::new();
        for row in &splits.train {
            groups
                .entry(LearnedTarget::key(&row.family, &row.backend, &row.method))
                .or_default()
                .push(row);
        }
        let mut targets = BTreeMap::new();
        for (key, rows) in groups {
            targets.insert(key, LearnedTarget::fit(&rows)?);
        }
        let train_families = splits
            .train
            .iter()
            .map(|row| row.family.clone())
            .collect::<BTreeSet<_>>();
        let validation_families = splits
            .validation
            .iter()
            .map(|row| row.family.clone())
            .collect::<BTreeSet<_>>();
        let holdout_families = splits
            .holdout
            .iter()
            .map(|row| row.family.clone())
            .collect::<BTreeSet<_>>();
        let drift_status = detect_drift(&splits, &targets, &self.state.config);
        let mut model = LearnedModel {
            schema_version: LEARNING_SCHEMA_VERSION,
            protocol_version: LEARNING_PROTOCOL_VERSION.to_string(),
            model_version: String::new(),
            planner_version: LEARNING_MODEL_VERSION.to_string(),
            provenance: ModelProvenance {
                model_version: String::new(),
                calibration_epoch: format!("local-learning-{now_unix}"),
                source: QeaEvidenceSource::ActualLocal,
                calibration_split: DatasetSplit::Train,
                trained_families: train_families.clone(),
                fitted_unix: now_unix,
                max_age_seconds: self.state.config.max_age_seconds,
                drift_status,
            },
            training_source: classification,
            dataset_hash: dataset.source_hash.clone(),
            train_rows: splits.train.len(),
            validation_rows: splits.validation.len(),
            holdout_rows: splits.holdout.len(),
            train_families,
            validation_families,
            holdout_families,
            targets,
            validation: ModelMetrics::empty(),
            holdout: ModelMetrics::empty(),
            config: self.state.config.clone(),
            notes: vec![
                "candidate model is fitted on actual local QEA observations only".to_string(),
                "validation and holdout rows are time-ordered and never used for fitting"
                    .to_string(),
            ],
        };
        model.validation = ModelMetrics::evaluate(&model, &splits.validation);
        model.holdout = ModelMetrics::evaluate(&model, &splits.holdout);
        let promotion = promotion_decision(&model, &splits, &self.state.config);
        model.provenance.model_version = model.compute_version()?;
        model.model_version = model.provenance.model_version.clone();
        model.validate()?;
        self.state.candidate = Some(model.clone());
        Ok(LearningFitReport {
            schema_version: LEARNING_SCHEMA_VERSION,
            dataset_hash: dataset.source_hash,
            model_version: model.model_version.clone(),
            train_rows: model.train_rows,
            validation_rows: model.validation_rows,
            holdout_rows: model.holdout_rows,
            train_families: model.train_families.clone(),
            validation_families: model.validation_families.clone(),
            holdout_families: model.holdout_families.clone(),
            validation: model.validation.clone(),
            holdout: model.holdout.clone(),
            drift_status,
            promotion,
            notes: model.notes.clone(),
        })
    }

    pub fn candidate(&self) -> Option<&LearnedModel> {
        self.state.candidate.as_ref()
    }

    pub fn promoted(&self) -> Option<&LearnedModel> {
        self.state.promoted.as_ref()
    }

    pub fn promote_candidate(&mut self, now_unix: u64) -> Result<PromotionDecision> {
        if self.state.config.kill_switch {
            return Err(RuntimeError::unsupported(
                "learning kill switch is engaged; promotion refused",
            ));
        }
        let candidate = self
            .state
            .candidate
            .clone()
            .ok_or_else(|| RuntimeError::invalid("no candidate model has been fitted"))?;
        candidate.validate()?;
        if now_unix < candidate.provenance.fitted_unix
            || now_unix.saturating_sub(candidate.provenance.fitted_unix)
                > candidate.provenance.max_age_seconds
        {
            return Err(RuntimeError::invalid(
                "candidate model calibration is stale; refit on fresh observations",
            ));
        }
        let decision = promotion_decision_for_promotion(&candidate);
        if !decision.eligible {
            return Err(RuntimeError::unsupported(format!(
                "candidate model did not pass the promotion gate: {}",
                decision.reasons.join("; ")
            ))
            .with_detail("code", "LEARNING_PROMOTION_REFUSED"));
        }
        if let Some(previous) = self.state.promoted.replace(candidate.clone()) {
            self.state.history.push(LearningHistoryEntry {
                model_version: previous.model_version,
                fitted_unix: previous.provenance.fitted_unix,
                promoted_unix: None,
                rolled_back_unix: Some(now_unix),
                holdout_relative_mae: previous.holdout.relative_mae,
                drift_status: previous.provenance.drift_status,
            });
        }
        self.state.history.push(LearningHistoryEntry {
            model_version: candidate.model_version.clone(),
            fitted_unix: candidate.provenance.fitted_unix,
            promoted_unix: Some(now_unix),
            rolled_back_unix: None,
            holdout_relative_mae: candidate.holdout.relative_mae,
            drift_status: candidate.provenance.drift_status,
        });
        trim_history(&mut self.state.history);
        self.state.promotion_count = self.state.promotion_count.saturating_add(1);
        self.state.config.enabled = true;
        self.state.config.shadow_mode = false;
        Ok(PromotionDecision {
            promoted: true,
            ..decision
        })
    }

    /// Predict with the promoted model when learning is enabled, not shadowed
    /// and not killed. Shadow decisions never change the applied plan.
    pub fn predict(&mut self, query: &LearningQuery, now_unix: u64) -> LearningPrediction {
        self.state.predict_count = self.state.predict_count.saturating_add(1);
        if !self.state.config.enabled
            || self.state.config.kill_switch
            || self.state.config.shadow_mode
        {
            self.state.fallback_count = self.state.fallback_count.saturating_add(1);
            return LearningPrediction {
                model_version: self
                    .state
                    .promoted
                    .as_ref()
                    .map(|model| model.model_version.clone()),
                allowed: false,
                fallback: true,
                reason: if self.state.config.kill_switch {
                    "learning kill switch is engaged; deterministic baseline retained".to_string()
                } else if self.state.config.shadow_mode {
                    "learning shadow mode; deterministic baseline retained".to_string()
                } else {
                    "learning is disabled; deterministic baseline retained".to_string()
                },
                latency_seconds: None,
                uncertainty_seconds: None,
                quality_half_width: None,
                validation_relative_mae: 0.0,
                holdout_relative_mae: 0.0,
            };
        }
        let Some(model) = self.state.promoted.as_ref() else {
            self.state.fallback_count = self.state.fallback_count.saturating_add(1);
            return LearningPrediction {
                model_version: None,
                allowed: false,
                fallback: true,
                reason: "no promoted model; deterministic baseline retained".to_string(),
                latency_seconds: None,
                uncertainty_seconds: None,
                quality_half_width: None,
                validation_relative_mae: 0.0,
                holdout_relative_mae: 0.0,
            };
        };
        let prediction = model.predict(query, now_unix);
        if prediction.fallback {
            self.state.fallback_count = self.state.fallback_count.saturating_add(1);
        }
        prediction
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningIngestReport {
    pub added: usize,
    pub skipped: usize,
    pub retained: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningPlanReport {
    pub schema_version: u32,
    pub model_version: Option<String>,
    pub family: String,
    pub applied: bool,
    pub shadow: bool,
    pub fallback: bool,
    pub reason: String,
    pub predicted_backend: Option<String>,
    pub predicted_latency_seconds: Option<f64>,
    pub baseline_backend: Option<String>,
}

struct DatasetSplits<'a> {
    train: Vec<&'a LearningObservation>,
    validation: Vec<&'a LearningObservation>,
    holdout: Vec<&'a LearningObservation>,
}

fn split_dataset<'a>(
    dataset: &'a LearningDataset,
    config: &LearningConfig,
) -> Result<DatasetSplits<'a>> {
    if dataset.observations.len()
        < config.min_train_rows + config.min_validation_rows + config.min_holdout_rows
    {
        return Err(RuntimeError::invalid(format!(
            "learning dataset has {} rows but at least {} are required for train/validation/holdout",
            dataset.observations.len(),
            config.min_train_rows + config.min_validation_rows + config.min_holdout_rows
        )));
    }
    let holdout_set = config
        .holdout_families
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut eligible = Vec::new();
    let mut family_holdout = Vec::new();
    for row in &dataset.observations {
        if holdout_set.contains(&row.family) {
            family_holdout.push(row);
        } else {
            eligible.push(row);
        }
    }
    // Target-stratified, time-ordered split. A global time cut can put every
    // row of a faster target into one fold, which is useless for a multi-engine
    // model. Each target's rows remain time-ordered; the oldest rows train and
    // the newest rows validate/hold out. Family holdout rows never train.
    let mut groups: BTreeMap<String, Vec<&LearningObservation>> = BTreeMap::new();
    for row in eligible {
        groups
            .entry(LearnedTarget::key(&row.family, &row.backend, &row.method))
            .or_default()
            .push(row);
    }
    let mut train = Vec::new();
    let mut validation = Vec::new();
    let mut holdout = family_holdout;
    for rows in groups.values_mut() {
        rows.sort_by(|left, right| {
            (left.recorded_unix, &left.record_id).cmp(&(right.recorded_unix, &right.record_id))
        });
        let n = rows.len();
        if n < 3 {
            train.extend(rows.iter().copied());
            continue;
        }
        let holdout_n = ((n as f64 * config.holdout_fraction).ceil() as usize).max(1);
        let validation_n = ((n as f64 * config.validation_fraction).ceil() as usize).max(1);
        let train_n = n.saturating_sub(holdout_n + validation_n);
        if train_n == 0 {
            return Err(RuntimeError::invalid(
                "learning split cannot retain a training row for every target",
            ));
        }
        train.extend(rows[..train_n].iter().copied());
        validation.extend(rows[train_n..train_n + validation_n].iter().copied());
        holdout.extend(rows[train_n + validation_n..].iter().copied());
    }
    train.sort_by(|left, right| {
        (left.recorded_unix, &left.record_id).cmp(&(right.recorded_unix, &right.record_id))
    });
    validation.sort_by(|left, right| {
        (left.recorded_unix, &left.record_id).cmp(&(right.recorded_unix, &right.record_id))
    });
    holdout.sort_by(|left, right| {
        (left.recorded_unix, &left.record_id).cmp(&(right.recorded_unix, &right.record_id))
    });
    if train.len() < config.min_train_rows
        || validation.len() < config.min_validation_rows
        || holdout.len() < config.min_holdout_rows
    {
        return Err(RuntimeError::invalid(
            "learning split has fewer rows than the configured minimums",
        ));
    }
    Ok(DatasetSplits {
        train,
        validation,
        holdout,
    })
}

fn detect_drift(
    splits: &DatasetSplits<'_>,
    targets: &BTreeMap<String, LearnedTarget>,
    config: &LearningConfig,
) -> QeaDriftStatus {
    let mut recent = splits
        .validation
        .iter()
        .chain(splits.holdout.iter())
        .copied()
        .collect::<Vec<_>>();
    if recent.is_empty() {
        return QeaDriftStatus::NotChecked;
    }
    recent.sort_by_key(|row| (row.recorded_unix, row.record_id.clone()));
    let window = recent.len().min(config.drift_window);
    let mut errors = Vec::new();
    for row in recent.iter().rev().take(window) {
        let Some(target) = targets.get(&LearnedTarget::key(&row.family, &row.backend, &row.method))
        else {
            return QeaDriftStatus::Suspected;
        };
        let predicted = target.predict_latency_seconds(row.shots);
        errors.push((predicted - row.latency_seconds).abs() / row.latency_seconds.max(1e-9));
    }
    let mean = errors.iter().sum::<f64>() / errors.len() as f64;
    if !mean.is_finite() || mean > config.drift_threshold {
        QeaDriftStatus::Suspected
    } else {
        QeaDriftStatus::Stable
    }
}

fn promotion_decision(
    model: &LearnedModel,
    splits: &DatasetSplits<'_>,
    config: &LearningConfig,
) -> PromotionDecision {
    let mut reasons = Vec::new();
    if model.train_rows < config.min_train_rows {
        reasons.push(format!(
            "train rows {} below minimum {}",
            model.train_rows, config.min_train_rows
        ));
    }
    if splits.validation.len() < config.min_validation_rows {
        reasons.push("insufficient validation rows".to_string());
    }
    if splits.holdout.len() < config.min_holdout_rows {
        reasons.push("insufficient holdout rows".to_string());
    }
    if model.validation.relative_mae > config.max_relative_holdout_error {
        reasons.push(format!(
            "validation relative MAE {:.6} exceeds {:.6}",
            model.validation.relative_mae, config.max_relative_holdout_error
        ));
    }
    if model.holdout.relative_mae > config.max_relative_holdout_error {
        reasons.push(format!(
            "holdout relative MAE {:.6} exceeds {:.6}",
            model.holdout.relative_mae, config.max_relative_holdout_error
        ));
    }
    if model.provenance.drift_status != QeaDriftStatus::Stable {
        reasons.push(format!(
            "drift status {:?} is not Stable",
            model.provenance.drift_status
        ));
    }
    PromotionDecision {
        eligible: reasons.is_empty(),
        promoted: false,
        reasons,
        validation_relative_mae: model.validation.relative_mae,
        holdout_relative_mae: model.holdout.relative_mae,
        drift_status: model.provenance.drift_status,
    }
}

fn promotion_decision_for_promotion(model: &LearnedModel) -> PromotionDecision {
    let mut reasons = Vec::new();
    if model.validation_rows < model.config.min_validation_rows {
        reasons.push("candidate has insufficient validation rows".to_string());
    }
    if model.holdout_rows < model.config.min_holdout_rows {
        reasons.push("candidate has insufficient holdout rows".to_string());
    }
    if model.validation.relative_mae > model.config.max_relative_holdout_error {
        reasons.push("candidate validation error exceeds the gate".to_string());
    }
    if model.holdout.relative_mae > model.config.max_relative_holdout_error {
        reasons.push("candidate holdout error exceeds the gate".to_string());
    }
    if model.provenance.drift_status != QeaDriftStatus::Stable {
        reasons.push("candidate drift status is not Stable".to_string());
    }
    PromotionDecision {
        eligible: reasons.is_empty(),
        promoted: false,
        reasons,
        validation_relative_mae: model.validation.relative_mae,
        holdout_relative_mae: model.holdout.relative_mae,
        drift_status: model.provenance.drift_status,
    }
}

fn trim_history(history: &mut Vec<LearningHistoryEntry>) {
    if history.len() > LEARNING_MAX_HISTORY {
        let excess = history.len() - LEARNING_MAX_HISTORY;
        history.drain(0..excess);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(
        id: &str,
        backend: &str,
        shots: u64,
        latency: f64,
        at: u64,
    ) -> LearningObservation {
        LearningObservation {
            record_id: id.to_string(),
            family: "bell".to_string(),
            backend: backend.to_string(),
            method: "optimized_state_vector".to_string(),
            qubits: 2,
            gates: 3,
            shots,
            latency_seconds: latency,
            quality_half_width: None,
            actual_cost_microusd: Some(0),
            recorded_unix: at,
            evidence: QeaEvidenceSource::ActualLocal,
        }
    }

    #[test]
    fn model_hash_and_ood_gate_are_content_bound() {
        let mut pipeline = LearningPipeline::new(LearningConfig {
            enabled: true,
            shadow_mode: false,
            min_train_rows: 3,
            ..LearningConfig::default()
        })
        .unwrap();
        let rows = (0..8)
            .map(|index| {
                observation(
                    &format!("row-{index}"),
                    "local-statevector",
                    100 + (index % 3) * 100,
                    0.001 * (1 + (index % 3)) as f64,
                    index,
                )
            })
            .collect::<Vec<_>>();
        pipeline.ingest_observations(rows).unwrap();
        let report = pipeline.fit(10_000).unwrap();
        let model = pipeline.candidate().unwrap().clone();
        assert_eq!(report.model_version, model.model_version);
        assert_eq!(model.model_version, model.compute_version().unwrap());
        let good = model.predict(
            &LearningQuery {
                family: "bell".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized_state_vector".to_string(),
                qubits: 2,
                gates: 3,
                shots: 200,
            },
            10_001,
        );
        assert!(good.allowed, "{good:?}");
        let ood = model.predict(
            &LearningQuery {
                family: "bell".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized_state_vector".to_string(),
                qubits: 2,
                gates: 3,
                shots: 1_000_000,
            },
            10_001,
        );
        assert!(ood.fallback, "{ood:?}");
        let stale = model.predict(
            &LearningQuery {
                family: "bell".to_string(),
                backend: "local-statevector".to_string(),
                method: "optimized_state_vector".to_string(),
                qubits: 2,
                gates: 3,
                shots: 200,
            },
            10_001 + 100_000,
        );
        assert!(stale.fallback, "{stale:?}");
    }

    fn sealed_record(with_features: bool) -> crate::qea::QeaRecord {
        use crate::qea::{
            QeaDecision, QeaEvidenceSource, QeaMoney, QeaProvenance, QeaQuality, QeaRecord,
            QeaStage, QEA_PROTOCOL_VERSION, QEA_SCHEMA_VERSION,
        };
        let record = QeaRecord {
            schema_version: QEA_SCHEMA_VERSION,
            protocol_version: QEA_PROTOCOL_VERSION.to_string(),
            record_id: String::new(),
            record_hash: String::new(),
            job_id: "job-learning-qea".to_string(),
            parent_id: None,
            tenant_id: "tenant-a".to_string(),
            child_ordinal: None,
            plan_revision: None,
            plan_hash: None,
            request_fingerprint: "a".repeat(64),
            input_hash: "b".repeat(64),
            created_unix: 100,
            state: "succeeded".to_string(),
            evidence: QeaEvidenceSource::ActualLocal,
            decision: QeaDecision {
                chosen_backend: "local-statevector".to_string(),
                chosen_method: Some("optimized-statevector".to_string()),
                rationale: "test envelope".to_string(),
                rejected_alternatives: Vec::new(),
                decision_trace: Vec::new(),
                evidence: QeaEvidenceSource::ActualLocal,
            },
            timeline: Vec::new(),
            stages: vec![QeaStage {
                stage: "run".to_string(),
                predicted_seconds: Some(0.4),
                observed_seconds: Some(0.5),
                evidence: QeaEvidenceSource::ActualLocal,
                note: "test observation".to_string(),
            }],
            money: QeaMoney {
                currency: "micro-USD".to_string(),
                reserved_microusd: 0,
                estimated_microusd: Some(0),
                actual_microusd: Some(0),
                unknown_usage: false,
                note: "local".to_string(),
            },
            quality: QeaQuality {
                target_half_width: None,
                observed_half_width: Some(0.05),
                interval_lower: Some(0.45),
                interval_upper: Some(0.55),
                confidence: Some(0.95),
                attainment: "test".to_string(),
                systematic_bias: "not_applicable_counts".to_string(),
                assumptions: "test".to_string(),
                exact: false,
            },
            provenance: QeaProvenance {
                source: QeaEvidenceSource::ActualLocal,
                model_versions: Default::default(),
                plan_revision: None,
                parent_id: None,
                child_ordinal: None,
                contains_circuit_data: false,
                contains_secrets: false,
                external_id_sha256: None,
                provider: None,
                device: Some("local-cpu".to_string()),
                transport: None,
                workload_family: with_features.then(|| "bell-family".to_string()),
                circuit_qubits: with_features.then_some(2),
                circuit_gates: with_features.then_some(3),
                completed_shots: Some(100),
            },
            failures: Vec::new(),
            unresolved_usage: false,
            notes: Vec::new(),
        }
        .seal()
        .unwrap();
        record.verify().unwrap();
        record
    }

    #[test]
    fn sealed_qea_records_train_only_when_labelled_actual_local() {
        let mut pipeline = LearningPipeline::new(LearningConfig::default()).unwrap();
        let unlabelled = sealed_record(false);
        let report = pipeline.ingest_records(&[unlabelled]).unwrap();
        assert_eq!(report.added, 0);
        assert_eq!(report.skipped, 1);
        let labelled = sealed_record(true);
        let report = pipeline.ingest_records(&[labelled.clone()]).unwrap();
        assert_eq!(report.added, 1);
        let dataset = LearningDataset::from_qea_records(&[labelled]).unwrap();
        assert_eq!(dataset.observations.len(), 1);
        assert_eq!(dataset.observations[0].latency_seconds, 0.5);
        assert_eq!(
            dataset.observations[0].evidence,
            QeaEvidenceSource::ActualLocal
        );
    }

    #[test]
    fn shadow_and_rollback_never_apply_the_candidate() {
        let mut pipeline = LearningPipeline::new(LearningConfig {
            enabled: true,
            shadow_mode: false,
            min_train_rows: 3,
            min_validation_rows: 1,
            min_holdout_rows: 1,
            max_relative_holdout_error: 2.0,
            drift_threshold: 10.0,
            ..LearningConfig::default()
        })
        .unwrap();
        let rows = (0..12)
            .map(|index| {
                observation(
                    &format!("row-{index}"),
                    "local-statevector",
                    100,
                    0.002,
                    index,
                )
            })
            .collect::<Vec<_>>();
        pipeline.ingest_observations(rows).unwrap();
        let report = pipeline.fit(10_000).unwrap();
        assert!(report.promotion.eligible, "{report:?}");
        pipeline.set_shadow(true);
        let query = LearningQuery {
            family: "bell".to_string(),
            backend: "local-statevector".to_string(),
            method: "optimized_state_vector".to_string(),
            qubits: 2,
            gates: 3,
            shots: 100,
        };
        let shadow = pipeline.predict(&query, 10_001);
        assert!(shadow.fallback);
        assert!(shadow.reason.contains("shadow"));
        pipeline.set_shadow(false);
        pipeline.promote_candidate(10_002).unwrap();
        let applied = pipeline.predict(&query, 10_003);
        assert!(applied.allowed, "{applied:?}");
        pipeline.rollback(10_004);
        let rolled = pipeline.predict(&query, 10_005);
        assert!(rolled.fallback);
        assert!(pipeline.promoted().is_none());
    }
}
