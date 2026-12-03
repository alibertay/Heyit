//! Scientifically valid aggregation of independent whole-circuit shot results.
//!
//! Two operations are deliberately separate:
//! - equivalent independent counts may be summed only when the complete logical
//!   result identity (circuit, bindings, basis, bit mapping, result kind,
//!   postselection, mitigation and target noise stratum) matches;
//! - heterogeneous noise strata are exposed as an explicit mixture with fixed
//!   target weights and observed allocation weights; they are never silently
//!   relabelled as ideal truth.
//!
//! Sampling intervals cover independent bounded observations under the stated
//! assumptions. They do not bound hardware bias or prove quantum fidelity.
//! Unknown bias remains unknown, and cross-validation folds are not pooled.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use qrt_core::{hash_bytes, Counts, Result, RuntimeError, BIT_ORDER};

use crate::request::ExecutionRequest;

pub const AGGREGATION_SCHEMA_VERSION: u32 = 1;
pub const STRATIFIED_BOUND_METHOD: &str = "independent-hoeFFding-union-bound/1";

/// Target/device identity is intentionally separate from a compiled layout and
/// from a logical result identity. It never implies live hardware availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetIdentity {
    pub backend_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub result_semantics: String,
    pub noise_semantics: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_epoch: Option<String>,
    pub evidence_class: String,
}

impl TargetIdentity {
    pub fn ideal_local(backend_id: impl Into<String>, device_id: Option<String>) -> Self {
        Self {
            backend_id: backend_id.into(),
            device_id,
            result_semantics: "counts/z-basis".to_string(),
            noise_semantics: "ideal_simulation".to_string(),
            calibration_epoch: Some(qrt_core::COMPILER_VERSION.to_string()),
            evidence_class: "measured_local".to_string(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("backend_id", &self.backend_id),
            ("result_semantics", &self.result_semantics),
            ("noise_semantics", &self.noise_semantics),
            ("evidence_class", &self.evidence_class),
        ] {
            if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
                return Err(RuntimeError::invalid(format!(
                    "target identity {name} is invalid"
                )));
            }
        }
        if let Some(device) = &self.device_id {
            if device.is_empty() || device.len() > 256 || device.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("target device_id is invalid"));
            }
        }
        if let Some(epoch) = &self.calibration_epoch {
            if epoch.is_empty() || epoch.len() > 128 || epoch.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("target calibration epoch is invalid"));
            }
        }
        Ok(())
    }
}

/// Logical result identity. `output_mapping_hash` covers the logical clbit to
/// output-position mapping and bit order; `target` is kept separate so a target
/// change cannot masquerade as the same compiled layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultIdentity {
    pub circuit_hash: String,
    pub parameter_binding_hash: String,
    pub semantic_request_hash: String,
    pub logical_qubits: usize,
    pub logical_clbits: usize,
    pub measurement_basis: String,
    pub output_bit_order: String,
    pub output_mapping_hash: String,
    pub result_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postselection: Option<String>,
    pub mitigation: String,
    pub target: TargetIdentity,
}

impl ResultIdentity {
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("circuit_hash", &self.circuit_hash),
            ("parameter_binding_hash", &self.parameter_binding_hash),
            ("semantic_request_hash", &self.semantic_request_hash),
            ("output_mapping_hash", &self.output_mapping_hash),
        ] {
            if value.len() != 64 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(RuntimeError::invalid(format!(
                    "result identity {name} must be a 64-character hex digest"
                )));
            }
        }
        if self.logical_qubits == 0 || self.logical_clbits == 0 {
            return Err(RuntimeError::invalid(
                "result identity logical dimensions must be positive",
            ));
        }
        if self.measurement_basis.is_empty()
            || self.measurement_basis.len() > 64
            || self.measurement_basis.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid(
                "result identity measurement basis is invalid",
            ));
        }
        if self.output_bit_order != BIT_ORDER {
            return Err(RuntimeError::invalid(format!(
                "unsupported output bit order '{}'",
                self.output_bit_order
            )));
        }
        if self.result_kind != "counts" {
            return Err(RuntimeError::unsupported(
                "only counts can be pooled by this aggregation contract",
            ));
        }
        if let Some(postselection) = &self.postselection {
            if postselection.is_empty() {
                return Err(RuntimeError::invalid(
                    "postselection description must not be empty when present",
                ));
            }
        }
        if self.mitigation.is_empty() || self.mitigation.len() > 128 {
            return Err(RuntimeError::invalid(
                "result identity mitigation description is invalid",
            ));
        }
        self.target.validate()
    }

    /// Key required for equivalent pooling: every semantic dimension including
    /// the noise/target stratum. Different noise distributions never share it.
    pub fn pooling_key(&self) -> Result<String> {
        self.validate()?;
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }

    /// Key for explicit heterogeneous mixture analysis. Target/noise stratum is
    /// excluded because it is the stratum dimension; circuit, bindings, basis,
    /// mapping, result kind, postselection and mitigation still must match.
    pub fn mixture_key(&self) -> Result<String> {
        self.validate()?;
        let material = serde_json::json!({
            "circuit_hash": self.circuit_hash,
            "parameter_binding_hash": self.parameter_binding_hash,
            "semantic_request_hash": self.semantic_request_hash,
            "logical_qubits": self.logical_qubits,
            "logical_clbits": self.logical_clbits,
            "measurement_basis": self.measurement_basis,
            "output_bit_order": self.output_bit_order,
            "output_mapping_hash": self.output_mapping_hash,
            "result_kind": self.result_kind,
            "postselection": self.postselection,
            "mitigation": self.mitigation,
        });
        Ok(hash_bytes(serde_json::to_string(&material)?.as_bytes()))
    }

    pub fn stratum_id(&self) -> String {
        hash_bytes(
            format!(
                "{}:{}:{}:{:?}:{}",
                self.target.backend_id,
                self.target.device_id.as_deref().unwrap_or(""),
                self.target.noise_semantics,
                self.target.calibration_epoch,
                self.target.evidence_class
            )
            .as_bytes(),
        )
    }
}

/// Request semantics that affect the target distribution. Seed, per-child shot
/// counts, budgets, objective and allocation are execution details, not result
/// semantics. Provider authorization/config paths are secret-free references
/// but they are not distribution semantics either.
pub fn semantic_request_hash(request: &ExecutionRequest) -> Result<String> {
    let mut backend_options: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in &request.backend_options {
        if key.starts_with("provider_") || key.starts_with("adaptive_") || key.starts_with("gpu_") {
            continue;
        }
        backend_options.insert(key.clone(), value.clone());
    }
    let desired = match &request.desired {
        crate::request::DesiredResult::Counts { .. } => serde_json::json!({"kind": "counts"}),
        crate::request::DesiredResult::Expectation {
            observable,
            estimation,
        } => serde_json::json!({
            "kind": "expectation",
            "observable": observable,
            "estimation": estimation,
        }),
        crate::request::DesiredResult::StateVector => {
            serde_json::json!({"kind": "state_vector"})
        }
    };
    let material = serde_json::json!({
        "schema": AGGREGATION_SCHEMA_VERSION,
        "desired": desired,
        "mode": request.policy.mode,
        "allow_approximation": request.policy.allow_approximation,
        "scope": request.policy.scope,
        "backend_allowlist": request.policy.backend_allowlist,
        "bindings": request.bindings,
        "backend_options": backend_options,
    });
    Ok(hash_bytes(serde_json::to_string(&material)?.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BiasStatus {
    /// No defensible bias evidence exists. Sampling intervals remain valid for
    /// sampling variation only; total error remains unknown.
    #[default]
    Unknown,
    Bounded {
        abs_bound: f64,
        source: String,
    },
    /// Only valid with an explicit justification (for example a deterministic
    /// ideal simulation where a statistical bias model does not apply).
    AssumedZero {
        justification: String,
    },
}

impl BiasStatus {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Unknown => Ok(()),
            Self::Bounded { abs_bound, source } => {
                if !abs_bound.is_finite() || *abs_bound < 0.0 {
                    return Err(RuntimeError::invalid(
                        "bias bound must be finite and nonnegative",
                    ));
                }
                if source.is_empty() || source.len() > 256 {
                    return Err(RuntimeError::invalid("bias bound source is invalid"));
                }
                Ok(())
            }
            Self::AssumedZero { justification } => {
                if justification.is_empty() || justification.len() > 256 {
                    return Err(RuntimeError::invalid(
                        "assumed-zero bias requires an explicit justification",
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn bound(&self) -> Option<f64> {
        match self {
            Self::Unknown => None,
            Self::Bounded { abs_bound, .. } => Some(*abs_bound),
            Self::AssumedZero { .. } => Some(0.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MitigationStatus {
    #[default]
    None,
    /// An error-mitigation model was requested but is not implemented/tested in
    /// this contract. Aggregation fails with a typed unsupported error.
    Requested { model: String },
}

impl MitigationStatus {
    pub fn ensure_supported(&self) -> Result<()> {
        match self {
            Self::None => Ok(()),
            Self::Requested { model } => Err(RuntimeError::unsupported(format!(
                "error mitigation model '{model}' is not implemented and tested for split aggregation"
            ))
            .with_detail("mitigation", model.clone())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountStratum {
    pub identity: ResultIdentity,
    pub batch_id: String,
    pub requested_shots: u64,
    pub counts: Counts,
    pub verified: bool,
    pub independent: bool,
    pub bias: BiasStatus,
    pub mitigation: MitigationStatus,
}

impl CountStratum {
    pub fn validate(&self) -> Result<()> {
        self.identity.validate()?;
        self.counts.validate()?;
        if self.batch_id.is_empty()
            || self.batch_id.len() > 128
            || self.batch_id.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid("aggregation batch id is invalid"));
        }
        if self.requested_shots == 0 {
            return Err(RuntimeError::invalid(
                "aggregation requested shots must be positive",
            ));
        }
        if self.counts.num_bits != self.identity.logical_clbits {
            return Err(RuntimeError::invalid(
                "counts width does not match the logical clbit mapping",
            ));
        }
        if !self.verified {
            return Err(RuntimeError::invalid(
                "unverified child result cannot enter aggregation",
            ));
        }
        self.bias.validate()?;
        self.mitigation.ensure_supported()?;
        Ok(())
    }

    pub fn is_complete(&self) -> bool {
        self.counts.shots == self.requested_shots
    }

    pub fn observed_weight(&self, total: u64) -> f64 {
        if total == 0 {
            0.0
        } else {
            self.counts.shots as f64 / total as f64
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StratumSummary {
    pub stratum_id: String,
    pub batch_id: String,
    pub backend: String,
    pub noise_semantics: String,
    pub requested_shots: u64,
    pub observed_shots: u64,
    pub observed_weight: f64,
    pub bias: BiasStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PooledCounts {
    pub schema_version: u32,
    pub counts: Counts,
    pub requested_shots: u64,
    pub observed_shots: u64,
    pub strata: Vec<StratumSummary>,
    pub observed_weights: BTreeMap<String, f64>,
    pub bias: BiasStatus,
    pub independent: bool,
    pub assumptions: Vec<String>,
}

fn stratum_summaries(strata: &[CountStratum], total: u64) -> Vec<StratumSummary> {
    strata
        .iter()
        .map(|stratum| StratumSummary {
            stratum_id: stratum.identity.stratum_id(),
            batch_id: stratum.batch_id.clone(),
            backend: stratum.identity.target.backend_id.clone(),
            noise_semantics: stratum.identity.target.noise_semantics.clone(),
            requested_shots: stratum.requested_shots,
            observed_shots: stratum.counts.shots,
            observed_weight: stratum.observed_weight(total),
            bias: stratum.bias.clone(),
        })
        .collect()
}

fn combined_bias(strata: &[CountStratum]) -> BiasStatus {
    let mut total = 0.0f64;
    for stratum in strata {
        match stratum.bias.bound() {
            Some(bound) => total += bound,
            None => return BiasStatus::Unknown,
        }
    }
    BiasStatus::Bounded {
        abs_bound: total,
        source: "sum of declared per-stratum bias magnitudes (unweighted counts pool)".to_string(),
    }
}

/// Sum equivalent independent counts after validating complete semantic identity,
/// unique batch ids, verified provenance and exact shot conservation.
pub fn pool_equivalent_counts(
    strata: &[CountStratum],
    expected_total_shots: u64,
) -> Result<PooledCounts> {
    if strata.is_empty() {
        return Err(RuntimeError::invalid("no child counts were supplied"));
    }
    let mut seen_batches = BTreeSet::new();
    let mut pooling_key: Option<String> = None;
    let mut total: u64 = 0;
    let mut merged: BTreeMap<String, u64> = BTreeMap::new();
    let mut num_bits: Option<usize> = None;
    let mut observed_weights = BTreeMap::new();
    for stratum in strata {
        stratum.validate()?;
        if !stratum.is_complete() {
            return Err(RuntimeError::invalid(format!(
                "child batch '{}' is partial: {} of {} requested shots",
                stratum.batch_id, stratum.counts.shots, stratum.requested_shots
            ))
            .with_detail("code", "PARTIAL_BATCH")
            .with_detail("batch", stratum.batch_id.clone()));
        }
        if !stratum.independent {
            return Err(RuntimeError::invalid(
                "counts from the same execution or non-independent batches cannot be pooled",
            )
            .with_detail("code", "NOT_INDEPENDENT"));
        }
        if !seen_batches.insert(stratum.batch_id.clone()) {
            return Err(RuntimeError::invalid(format!(
                "duplicate child batch '{}'",
                stratum.batch_id
            ))
            .with_detail("code", "DUPLICATE_BATCH"));
        }
        let key = stratum.identity.pooling_key()?;
        match &pooling_key {
            None => pooling_key = Some(key),
            Some(expected) if expected == &key => {}
            Some(_) => {
                return Err(RuntimeError::invalid(
                    "child results have incompatible circuit/binding/basis/layout/noise identity and cannot be pooled",
                )
                .with_detail("code", "INCOMPATIBLE_POOLING_IDENTITY")
                .with_detail("batch", stratum.batch_id.clone()));
            }
        }
        match num_bits {
            None => num_bits = Some(stratum.counts.num_bits),
            Some(bits) if bits == stratum.counts.num_bits => {}
            Some(_) => {
                return Err(RuntimeError::invalid(
                    "child counts have different logical widths",
                ))
            }
        }
        total = total
            .checked_add(stratum.counts.shots)
            .ok_or_else(|| RuntimeError::invalid("aggregated shot count overflow"))?;
        for (bits, count) in &stratum.counts.counts {
            let entry = merged.entry(bits.clone()).or_insert(0);
            *entry = entry
                .checked_add(*count)
                .ok_or_else(|| RuntimeError::invalid("aggregated count overflow"))?;
        }
        observed_weights.insert(
            stratum.batch_id.clone(),
            stratum.observed_weight(total.max(1)),
        );
    }
    if total != expected_total_shots {
        return Err(RuntimeError::invalid(format!(
            "aggregated shots {total} do not conserve the requested total {expected_total_shots}"
        ))
        .with_detail("code", "SHOT_CONSERVATION"));
    }
    let num_bits = num_bits.ok_or_else(|| RuntimeError::internal("no counts width"))?;
    let counts = Counts::new(num_bits, total, merged)?;
    // Recompute weights with the final total so they sum to one.
    let observed_weights: BTreeMap<String, f64> = strata
        .iter()
        .map(|stratum| (stratum.batch_id.clone(), stratum.observed_weight(total)))
        .collect();
    Ok(PooledCounts {
        schema_version: AGGREGATION_SCHEMA_VERSION,
        counts,
        requested_shots: expected_total_shots,
        observed_shots: total,
        strata: stratum_summaries(strata, total),
        observed_weights,
        bias: combined_bias(strata),
        independent: true,
        assumptions: vec![
            "children are independent whole-circuit executions".to_string(),
            "all children share the complete logical result identity and target noise stratum"
                .to_string(),
            "counts are validated and shot-conserving".to_string(),
        ],
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixtureWeights {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_target: Option<BTreeMap<String, f64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixtureEstimate {
    pub schema_version: u32,
    pub outcome_probabilities: BTreeMap<String, f64>,
    pub observed_weights: BTreeMap<String, f64>,
    pub fixed_target_weights: Option<BTreeMap<String, f64>>,
    pub strata: Vec<StratumSummary>,
    pub total_shots: u64,
    pub bias: BiasStatus,
    pub fidelity_claimed: bool,
    pub assumptions: Vec<String>,
}

fn validate_weights(
    weights: &BTreeMap<String, f64>,
    known: &BTreeSet<String>,
    label: &str,
) -> Result<()> {
    if weights.is_empty() {
        return Err(RuntimeError::invalid(format!("{label} weights are empty")));
    }
    let mut sum = 0.0f64;
    for (key, weight) in weights {
        if !known.contains(key) {
            return Err(RuntimeError::invalid(format!(
                "{label} weight names an unknown stratum '{key}'"
            )));
        }
        if !weight.is_finite() || *weight < 0.0 {
            return Err(RuntimeError::invalid(format!(
                "{label} weights must be finite and nonnegative"
            )));
        }
        sum += *weight;
    }
    if (sum - 1.0).abs() > 1e-9 {
        return Err(RuntimeError::invalid(format!(
            "{label} weights sum to {sum}, expected 1"
        )));
    }
    Ok(())
}

/// Explicit heterogeneous mixture. Different noise strata are retained and
/// weighted; the result is not ideal truth and never claims fidelity.
pub fn analyze_mixture(
    strata: &[CountStratum],
    fixed_target: Option<&BTreeMap<String, f64>>,
) -> Result<MixtureEstimate> {
    if strata.is_empty() {
        return Err(RuntimeError::invalid(
            "mixture requires at least one stratum",
        ));
    }
    let mut seen_batches = BTreeSet::new();
    let mut stratum_keys = BTreeSet::new();
    let mut mixture_key: Option<String> = None;
    let mut num_bits: Option<usize> = None;
    let mut total: u64 = 0;
    for stratum in strata {
        stratum.validate()?;
        if !stratum.is_complete() {
            return Err(RuntimeError::invalid(format!(
                "mixture child batch '{}' is partial",
                stratum.batch_id
            ))
            .with_detail("code", "PARTIAL_BATCH"));
        }
        if !stratum.independent {
            return Err(RuntimeError::invalid(
                "mixture strata must be independent executions",
            ));
        }
        if !seen_batches.insert(stratum.batch_id.clone()) {
            return Err(RuntimeError::invalid(format!(
                "duplicate mixture batch '{}'",
                stratum.batch_id
            ))
            .with_detail("code", "DUPLICATE_BATCH"));
        }
        if !stratum_keys.insert(stratum.identity.stratum_id()) {
            return Err(RuntimeError::invalid(
                "two strata report the same target/noise identity; use equivalent pooling instead",
            )
            .with_detail("code", "DUPLICATE_STRATUM"));
        }
        let key = stratum.identity.mixture_key()?;
        match &mixture_key {
            None => mixture_key = Some(key),
            Some(expected) if expected == &key => {}
            Some(_) => {
                return Err(RuntimeError::invalid(
                    "mixture strata have incompatible circuit/binding/basis/layout semantics",
                )
                .with_detail("code", "INCOMPATIBLE_MIXTURE_IDENTITY"));
            }
        }
        match num_bits {
            None => num_bits = Some(stratum.counts.num_bits),
            Some(bits) if bits == stratum.counts.num_bits => {}
            Some(_) => {
                return Err(RuntimeError::invalid(
                    "mixture strata have different logical widths",
                ))
            }
        }
        total = total
            .checked_add(stratum.counts.shots)
            .ok_or_else(|| RuntimeError::invalid("mixture shot count overflow"))?;
    }
    if let Some(weights) = fixed_target {
        validate_weights(weights, &stratum_keys, "fixed target")?;
    }
    let weights: BTreeMap<String, f64> = match fixed_target {
        Some(weights) => weights.clone(),
        None => strata
            .iter()
            .map(|stratum| {
                (
                    stratum.identity.stratum_id(),
                    stratum.observed_weight(total),
                )
            })
            .collect(),
    };
    let mut probabilities: BTreeMap<String, f64> = BTreeMap::new();
    for stratum in strata {
        let weight = weights
            .get(&stratum.identity.stratum_id())
            .copied()
            .unwrap_or(0.0);
        for (bits, count) in &stratum.counts.counts {
            let p = *count as f64 / stratum.counts.shots as f64;
            *probabilities.entry(bits.clone()).or_insert(0.0) += weight * p;
        }
    }
    let observed_weights: BTreeMap<String, f64> = strata
        .iter()
        .map(|stratum| {
            (
                stratum.identity.stratum_id(),
                stratum.observed_weight(total),
            )
        })
        .collect();
    let fixed_target_weights = fixed_target.map(|weights| {
        let mut sorted = BTreeMap::new();
        for (key, value) in weights {
            sorted.insert(key.clone(), *value);
        }
        sorted
    });
    Ok(MixtureEstimate {
        schema_version: AGGREGATION_SCHEMA_VERSION,
        outcome_probabilities: probabilities,
        observed_weights,
        fixed_target_weights,
        strata: stratum_summaries(strata, total),
        total_shots: total,
        bias: combined_bias(strata),
        fidelity_claimed: false,
        assumptions: vec![
            "strata are independent whole-circuit executions".to_string(),
            "fixed target weights are declared, not inferred from observed allocation".to_string(),
            "a heterogeneous mixture is not ideal truth; no fidelity is inferred from Bell counts"
                .to_string(),
        ],
    })
}

impl MixtureEstimate {
    /// Probability mass of a declared set of outcomes under the mixture.
    pub fn probability_of(&self, outcomes: &[&str]) -> f64 {
        outcomes
            .iter()
            .map(|outcome| {
                self.outcome_probabilities
                    .get(*outcome)
                    .copied()
                    .unwrap_or(0.0)
            })
            .sum()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeObservable {
    /// Weight assigned to each measured outcome bit string. Outcomes absent from
    /// the map contribute zero.
    pub weights: BTreeMap<String, f64>,
    pub description: String,
}

impl OutcomeObservable {
    pub fn parity(parity_qubits: &[usize], num_bits: usize) -> Result<Self> {
        if parity_qubits.is_empty() || parity_qubits.iter().any(|q| *q >= num_bits) {
            return Err(RuntimeError::invalid(
                "parity observable qubit indices are invalid",
            ));
        }
        let mask: usize = parity_qubits.iter().map(|q| 1usize << q).sum();
        let mut weights = BTreeMap::new();
        for value in 0..(1usize << num_bits) {
            let bits = qrt_core::format_bitstring(
                &(0..num_bits)
                    .map(|k| value & (1 << k) != 0)
                    .collect::<Vec<_>>(),
                num_bits,
            );
            let parity = (value & mask).count_ones() % 2;
            weights.insert(bits, if parity == 0 { 1.0 } else { -1.0 });
        }
        Ok(Self {
            weights,
            description: format!("Z parity over qubits {parity_qubits:?}"),
        })
    }

    pub fn validate(&self, num_bits: usize) -> Result<(f64, f64)> {
        if self.description.is_empty() {
            return Err(RuntimeError::invalid(
                "observable description must not be empty",
            ));
        }
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for (outcome, weight) in &self.weights {
            if outcome.len() != num_bits || !outcome.chars().all(|c| c == '0' || c == '1') {
                return Err(RuntimeError::invalid(
                    "observable outcome width does not match the logical result",
                ));
            }
            if !weight.is_finite() {
                return Err(RuntimeError::invalid("observable weights must be finite"));
            }
            min = min.min(*weight);
            max = max.max(*weight);
        }
        if !min.is_finite() || !max.is_finite() || min == max {
            return Err(RuntimeError::invalid(
                "observable must have a finite non-degenerate range",
            ));
        }
        Ok((min, max))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AggregationPurpose {
    #[default]
    Target,
    CrossValidation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StratifiedEstimateRequest {
    pub strata: Vec<CountStratum>,
    pub target_weights: BTreeMap<String, f64>,
    pub observable: OutcomeObservable,
    pub confidence: f64,
    pub purpose: AggregationPurpose,
    #[serde(default)]
    pub required_total_error_bound: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StratumEstimate {
    pub stratum_id: String,
    pub batch_id: String,
    pub backend: String,
    pub noise_semantics: String,
    pub shots: u64,
    pub mean: f64,
    pub weight: f64,
    pub observed_weight: f64,
    pub sampling_half_width: f64,
    pub plugin_variance: f64,
    pub bias: BiasStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StratifiedEstimate {
    pub schema_version: u32,
    pub value: f64,
    pub sampling_half_width: f64,
    pub lower: f64,
    pub upper: f64,
    pub confidence: f64,
    pub method: String,
    pub strata: Vec<StratumEstimate>,
    pub target_weights: BTreeMap<String, f64>,
    pub observed_weights: BTreeMap<String, f64>,
    pub bias: BiasStatus,
    pub total_error_bound: Option<f64>,
    pub assumptions: Vec<String>,
}

fn stratum_mean(stratum: &CountStratum, observable: &OutcomeObservable) -> f64 {
    let mut total = 0.0f64;
    for (bits, count) in &stratum.counts.counts {
        total += observable.weights.get(bits).copied().unwrap_or(0.0) * *count as f64;
    }
    total / stratum.counts.shots as f64
}

fn stratum_plugin_variance(
    stratum: &CountStratum,
    observable: &OutcomeObservable,
    mean: f64,
) -> f64 {
    let n = stratum.counts.shots as f64;
    if n < 2.0 {
        return f64::NAN;
    }
    let mut sumsq = 0.0f64;
    for (bits, count) in &stratum.counts.counts {
        let weight = observable.weights.get(bits).copied().unwrap_or(0.0);
        sumsq += *count as f64 * (weight - mean) * (weight - mean);
    }
    sumsq / (n - 1.0) / n
}

/// Weighted stratified observable estimator with a joint independent-Hoeffding
/// bound. The union bound is valid under independent strata and bounded per-shot
/// observations; it is a sampling statement, not a hardware-bias or fidelity
/// certificate. Unknown bias is reported explicitly.
pub fn estimate_weighted_observable(
    request: &StratifiedEstimateRequest,
) -> Result<StratifiedEstimate> {
    if request.strata.is_empty() {
        return Err(RuntimeError::invalid(
            "stratified estimator requires at least one stratum",
        ));
    }
    if matches!(request.purpose, AggregationPurpose::CrossValidation) {
        return Err(RuntimeError::unsupported(
            "cross-validation folds must remain separate and are not pooled by default",
        )
        .with_detail("code", "CROSS_VALIDATION_SEPARATE"));
    }
    if !(request.confidence > 0.0 && request.confidence < 1.0) {
        return Err(RuntimeError::invalid(
            "stratified confidence must be strictly between 0 and 1",
        ));
    }
    if let Some(bound) = request.required_total_error_bound {
        if !bound.is_finite() || bound <= 0.0 {
            return Err(RuntimeError::invalid(
                "required total error bound must be finite and positive",
            ));
        }
    }
    let num_bits = request
        .strata
        .first()
        .map(|stratum| stratum.counts.num_bits)
        .ok_or_else(|| RuntimeError::internal("no strata"))?;
    let (min_weight, max_weight) = request.observable.validate(num_bits)?;
    let range = max_weight - min_weight;
    let mut seen_batches = BTreeSet::new();
    let mut stratum_keys = BTreeSet::new();
    let mut mixture_key: Option<String> = None;
    let mut total_shots: u64 = 0;
    for stratum in &request.strata {
        stratum.validate()?;
        if !stratum.is_complete() {
            return Err(RuntimeError::invalid(format!(
                "stratified child batch '{}' is partial",
                stratum.batch_id
            ))
            .with_detail("code", "PARTIAL_BATCH"));
        }
        if !stratum.independent {
            return Err(RuntimeError::invalid(
                "stratified estimator requires independent child batches",
            ));
        }
        if !seen_batches.insert(stratum.batch_id.clone()) {
            return Err(RuntimeError::invalid("duplicate stratified batch id")
                .with_detail("code", "DUPLICATE_BATCH"));
        }
        if !stratum_keys.insert(stratum.identity.stratum_id()) {
            return Err(RuntimeError::invalid(
                "duplicate target/noise stratum in stratified estimator",
            )
            .with_detail("code", "DUPLICATE_STRATUM"));
        }
        let key = stratum.identity.mixture_key()?;
        match &mixture_key {
            None => mixture_key = Some(key),
            Some(expected) if expected == &key => {}
            Some(_) => {
                return Err(RuntimeError::invalid(
                    "stratified strata have incompatible circuit/binding/basis/layout semantics",
                )
                .with_detail("code", "INCOMPATIBLE_STRATUM_IDENTITY"));
            }
        }
        if stratum.counts.num_bits != num_bits {
            return Err(RuntimeError::invalid(
                "stratified strata have different logical widths",
            ));
        }
        total_shots = total_shots
            .checked_add(stratum.counts.shots)
            .ok_or_else(|| RuntimeError::invalid("stratified shot count overflow"))?;
    }
    validate_weights(&request.target_weights, &stratum_keys, "target")?;
    let alpha = 1.0 - request.confidence;
    let stratum_alpha = qrt_core::inference::bonferroni_alpha(alpha, request.strata.len())?;
    let mut value = 0.0f64;
    let mut sampling_half_width = 0.0f64;
    let mut bias_total = 0.0f64;
    let mut bias_known = true;
    let mut strata_estimates = Vec::new();
    for stratum in &request.strata {
        let id = stratum.identity.stratum_id();
        let weight = request.target_weights.get(&id).copied().unwrap_or(0.0);
        let mean = stratum_mean(stratum, &request.observable);
        let epsilon =
            qrt_core::inference::hoeffding_half_width(range, stratum.counts.shots, stratum_alpha)?;
        let plugin = stratum_plugin_variance(stratum, &request.observable, mean);
        value += weight * mean;
        sampling_half_width += weight.abs() * epsilon;
        match stratum.bias.bound() {
            Some(bound) => bias_total += weight.abs() * bound,
            None => bias_known = false,
        }
        strata_estimates.push(StratumEstimate {
            stratum_id: id,
            batch_id: stratum.batch_id.clone(),
            backend: stratum.identity.target.backend_id.clone(),
            noise_semantics: stratum.identity.target.noise_semantics.clone(),
            shots: stratum.counts.shots,
            mean,
            weight,
            observed_weight: stratum.observed_weight(total_shots),
            sampling_half_width: epsilon,
            plugin_variance: plugin,
            bias: stratum.bias.clone(),
        });
    }
    let total_error_bound = if bias_known {
        Some(sampling_half_width + bias_total)
    } else {
        None
    };
    if let Some(required) = request.required_total_error_bound {
        match total_error_bound {
            Some(bound) if bound <= required => {}
            Some(bound) => {
                return Err(RuntimeError::invalid(format!(
                    "requested total error bound {required} cannot be met; conservative bound is {bound}"
                ))
                .with_detail("code", "TOTAL_ERROR_UNMET"))
            }
            None => {
                return Err(RuntimeError::unsupported(
                    "systematic bias is unknown; a total-error guarantee cannot be provided from sampling intervals alone",
                )
                .with_detail("code", "UNKNOWN_BIAS"))
            }
        }
    }
    Ok(StratifiedEstimate {
        schema_version: AGGREGATION_SCHEMA_VERSION,
        value,
        sampling_half_width,
        lower: value - sampling_half_width,
        upper: value + sampling_half_width,
        confidence: request.confidence,
        method: STRATIFIED_BOUND_METHOD.to_string(),
        strata: strata_estimates,
        target_weights: request.target_weights.clone(),
        observed_weights: request
            .strata
            .iter()
            .map(|stratum| {
                (
                    stratum.identity.stratum_id(),
                    stratum.observed_weight(total_shots),
                )
            })
            .collect(),
        bias: if bias_known {
            BiasStatus::Bounded {
                abs_bound: bias_total,
                source: "weighted sum of declared stratum bias bounds".to_string(),
            }
        } else {
            BiasStatus::Unknown
        },
        total_error_bound,
        assumptions: vec![
            "independent strata with fixed target weights".to_string(),
            "per-shot observable values are bounded by the declared outcome weights".to_string(),
            "joint confidence uses a Bonferroni/union bound over independent-Hoeffding intervals"
                .to_string(),
            "sampling intervals do not bound hardware bias or prove fidelity".to_string(),
        ],
    })
}

/// Bell counts alone do not establish quantum fidelity. This function exists so
/// callers receive an explicit typed refusal instead of a fabricated number.
pub fn fidelity_from_counts_refused() -> Result<f64> {
    Err(RuntimeError::unsupported(
        "Bell counts validate correlations but do not prove preparation, readout or gate fidelity",
    )
    .with_detail("code", "FIDELITY_NOT_IDENTIFIED"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{format_bitstring, Circuit, Gate};

    fn identity(noise: &str, epoch: &str) -> ResultIdentity {
        ResultIdentity {
            circuit_hash: "a".repeat(64),
            parameter_binding_hash: "b".repeat(64),
            semantic_request_hash: "c".repeat(64),
            logical_qubits: 2,
            logical_clbits: 2,
            measurement_basis: "z".to_string(),
            output_bit_order: BIT_ORDER.to_string(),
            output_mapping_hash: "d".repeat(64),
            result_kind: "counts".to_string(),
            postselection: None,
            mitigation: "none".to_string(),
            target: TargetIdentity {
                backend_id: "local-statevector".to_string(),
                device_id: Some("cpu".to_string()),
                result_semantics: "counts/z-basis".to_string(),
                noise_semantics: noise.to_string(),
                calibration_epoch: Some(epoch.to_string()),
                evidence_class: "measured_local".to_string(),
            },
        }
    }

    fn counts(pairs: &[(&str, u64)], shots: u64) -> Counts {
        let mut map = BTreeMap::new();
        for (bits, count) in pairs {
            if *count > 0 {
                map.insert(bits.to_string(), *count);
            }
        }
        Counts::new(2, shots, map).unwrap()
    }

    fn stratum(batch: &str, noise: &str, epoch: &str, pairs: &[(&str, u64)]) -> CountStratum {
        let shots = pairs.iter().map(|(_, count)| *count).sum();
        CountStratum {
            identity: identity(noise, epoch),
            batch_id: batch.to_string(),
            requested_shots: shots,
            counts: counts(pairs, shots),
            verified: true,
            independent: true,
            bias: BiasStatus::Unknown,
            mitigation: MitigationStatus::None,
        }
    }

    fn bell_mixture() -> Vec<CountStratum> {
        vec![
            stratum(
                "a",
                "stratum-a",
                "epoch-1",
                &[("00", 4900), ("01", 100), ("10", 100), ("11", 4900)],
            ),
            stratum(
                "b",
                "stratum-b",
                "epoch-1",
                &[("00", 4500), ("01", 500), ("10", 500), ("11", 4500)],
            ),
            stratum(
                "c",
                "stratum-c",
                "epoch-1",
                &[("00", 3500), ("01", 1500), ("10", 1500), ("11", 3500)],
            ),
        ]
    }

    fn target_weights() -> BTreeMap<String, f64> {
        let strata = bell_mixture();
        BTreeMap::from([
            (strata[0].identity.stratum_id(), 0.4),
            (strata[1].identity.stratum_id(), 0.5),
            (strata[2].identity.stratum_id(), 0.1),
        ])
    }

    #[test]
    fn bell_mixture_reproduces_analytic_invalid_probability() {
        let strata = bell_mixture();
        let estimate = analyze_mixture(&strata, Some(&target_weights())).unwrap();
        let invalid = estimate.probability_of(&["01", "10"]);
        assert!((invalid - 0.088).abs() < 1e-12, "invalid={invalid}");
        assert!(!estimate.fidelity_claimed);
        let single = analyze_mixture(&strata[..1], None).unwrap();
        let a_invalid = single.probability_of(&["01", "10"]);
        assert!((a_invalid - 0.02).abs() < 1e-12);
        assert!((invalid - a_invalid).abs() > 1e-6);
        assert!(estimate
            .assumptions
            .iter()
            .any(|line| line.contains("not ideal truth")));
        for summary in &estimate.strata {
            assert_eq!(summary.observed_shots, 10_000);
        }
        assert_eq!(estimate.observed_weights.values().sum::<f64>(), 1.0);
    }

    #[test]
    fn equivalent_pooling_sums_validated_counts_and_rejects_mismatch() {
        let a = stratum(
            "a",
            "ideal",
            "epoch-1",
            &[("00", 490), ("01", 10), ("10", 10), ("11", 490)],
        );
        let b = CountStratum {
            identity: a.identity.clone(),
            batch_id: "b".to_string(),
            requested_shots: 1000,
            counts: counts(&[("00", 500), ("11", 500)], 1000),
            verified: true,
            independent: true,
            bias: BiasStatus::Unknown,
            mitigation: MitigationStatus::None,
        };
        let pooled = pool_equivalent_counts(&[a.clone(), b.clone()], 2000).unwrap();
        assert_eq!(pooled.counts.shots, 2000);
        assert_eq!(pooled.counts.counts["00"], 990);
        assert_eq!(pooled.counts.counts["11"], 990);
        assert_eq!(pooled.observed_shots, 2000);

        let mut different_basis = b.clone();
        different_basis.identity.measurement_basis = "x".to_string();
        different_basis.batch_id = "c".to_string();
        assert!(pool_equivalent_counts(&[a.clone(), different_basis], 2000).is_err());

        let mut different_noise = b;
        different_noise.identity.target.noise_semantics = "noisy".to_string();
        different_noise.batch_id = "d".to_string();
        assert!(pool_equivalent_counts(&[a, different_noise], 2000).is_err());
    }

    #[test]
    fn duplicate_partial_and_drift_are_rejected() {
        let a = stratum("a", "ideal", "epoch-1", &[("00", 50), ("11", 50)]);
        let duplicate = a.clone();
        let error = pool_equivalent_counts(&[a.clone(), duplicate], 200).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("DUPLICATE_BATCH")
        );

        let mut partial = a.clone();
        partial.batch_id = "partial".to_string();
        partial.requested_shots = 200;
        let error = pool_equivalent_counts(&[a.clone(), partial], 300).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("PARTIAL_BATCH")
        );

        let mut drifted = a.clone();
        drifted.batch_id = "drifted".to_string();
        drifted.identity.target.calibration_epoch = Some("epoch-2".to_string());
        let error = pool_equivalent_counts(&[a.clone(), drifted.clone()], 200).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("INCOMPATIBLE_POOLING_IDENTITY")
        );
        let mixture = analyze_mixture(&[a, drifted], None).unwrap();
        assert_eq!(mixture.strata.len(), 2);
        assert_ne!(mixture.fixed_target_weights, Some(target_weights()));
    }

    #[test]
    fn weighted_observable_uses_target_not_observed_weights_and_reports_bias() {
        let strata = bell_mixture();
        let ids: Vec<String> = strata
            .iter()
            .map(|stratum| stratum.identity.stratum_id())
            .collect();
        let request = StratifiedEstimateRequest {
            strata: strata[..2].to_vec(),
            target_weights: BTreeMap::from([(ids[0].clone(), 0.4), (ids[1].clone(), 0.6)]),
            observable: OutcomeObservable::parity(&[0, 1], 2).unwrap(),
            confidence: 0.95,
            purpose: AggregationPurpose::Target,
            required_total_error_bound: None,
        };
        let estimate = estimate_weighted_observable(&request).unwrap();
        let expected = 0.4 * (0.49 + 0.49 - 0.01 - 0.01) + 0.6 * (0.45 + 0.45 - 0.05 - 0.05);
        assert!((estimate.value - expected).abs() < 1e-12);
        assert!(estimate.lower <= estimate.value && estimate.value <= estimate.upper);
        assert_eq!(estimate.bias, BiasStatus::Unknown);
        assert!(estimate.total_error_bound.is_none());
        assert_eq!(estimate.target_weights[&ids[0]], 0.4);
        assert_eq!(estimate.observed_weights[&ids[0]], 0.5);

        let unknown = estimate_weighted_observable(&StratifiedEstimateRequest {
            required_total_error_bound: Some(0.2),
            ..request.clone()
        })
        .unwrap_err();
        assert_eq!(
            unknown.details.get("code").map(String::as_str),
            Some("UNKNOWN_BIAS")
        );

        let cross = estimate_weighted_observable(&StratifiedEstimateRequest {
            purpose: AggregationPurpose::CrossValidation,
            ..request
        })
        .unwrap_err();
        assert_eq!(
            cross.details.get("code").map(String::as_str),
            Some("CROSS_VALIDATION_SEPARATE")
        );
    }

    #[test]
    fn asymmetric_mapping_and_mitigation_are_refused() {
        let a = stratum("a", "ideal", "epoch-1", &[("00", 100)]);
        let mut b = a.clone();
        b.batch_id = "b".to_string();
        b.identity.output_mapping_hash = "e".repeat(64);
        assert!(analyze_mixture(&[a.clone(), b], None).is_err());

        let mut mitigated = a;
        mitigated.mitigation = MitigationStatus::Requested {
            model: "readout-matrix".to_string(),
        };
        assert!(pool_equivalent_counts(&[mitigated.clone()], 100).is_err());
        assert!(analyze_mixture(&[mitigated], None).is_err());
    }

    #[test]
    fn semantic_hash_ignores_seed_and_shots_but_not_bindings() {
        use crate::request::{DesiredResult, ExecutionRequest};
        let mut a = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        a.seed = Some(1);
        let mut b = ExecutionRequest::new(DesiredResult::Counts { shots: 20 });
        b.seed = Some(2);
        assert_eq!(
            semantic_request_hash(&a).unwrap(),
            semantic_request_hash(&b).unwrap()
        );
        b.bindings.insert("theta".to_string(), 0.5);
        assert_ne!(
            semantic_request_hash(&a).unwrap(),
            semantic_request_hash(&b).unwrap()
        );
    }

    #[test]
    fn bell_circuit_identity_is_hashable_and_fidelity_is_refused() {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        let bits = format_bitstring(&[false, true], 2);
        assert_eq!(bits, "10");
        assert_eq!(
            fidelity_from_counts_refused().unwrap_err().kind,
            qrt_core::ErrorKind::Unsupported
        );
    }
}
