//! Result-specific numerical quality evidence (HR211/HR304).
//!
//! Hard accuracy guarantees are never synthesized from a backend label. The
//! evidence separates: declared numerical/roundoff tolerance, finite-shot
//! sampling uncertainty, approximation/truncation, systematic bias (unknown
//! unless declared), calibration age and domain. Finite f64 precision is not a
//! mathematically proven zero-error bound, so `hard_bound` is false unless a
//! backend supplies an explicitly proven bound (none do today).

use serde::{Deserialize, Serialize};

use qrt_core::inference;
use qrt_core::{ExecutionOutcome, ExecutionResult};

use crate::analyze::Analysis;
use crate::capabilities::{BackendCapabilities, BackendMethod, EvidenceClass};

pub const QUALITY_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityEvidence {
    pub schema_version: u32,
    pub domain: String,
    pub observable: String,
    /// Declared range of the result-specific observable. `None` means the range
    /// is not established and no range-dependent bound is claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_range: Option<[f64; 2]>,
    pub completed_shots: u64,
    pub circuit_depth: usize,
    pub two_qubit_gates: usize,
    pub measurements: usize,
    pub connectivity: String,
    pub method: String,
    pub calibration_epoch: Option<String>,
    pub calibration_age_seconds: Option<u64>,
    pub calibration_stale: Option<bool>,
    pub evidence_class: String,
    pub evidence_source: String,
    /// Declared numerical/roundoff tolerance. Not a proof of exact zero error.
    pub numerical_error: Option<f64>,
    #[serde(default)]
    pub numerical_error_class: String,
    pub sampling_half_width: Option<f64>,
    #[serde(default)]
    pub sampling_method: String,
    pub approximation_error: Option<f64>,
    pub systematic_bias: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_error_bound: Option<f64>,
    pub confidence: Option<f64>,
    pub hard_bound: bool,
    pub notes: Vec<String>,
}

impl QualityEvidence {
    pub fn validate(&self) -> qrt_core::Result<()> {
        if self.schema_version != QUALITY_SCHEMA_VERSION {
            return Err(qrt_core::RuntimeError::unsupported(
                "unsupported quality evidence schema version",
            ));
        }
        for (label, value) in [
            ("numerical_error", self.numerical_error),
            ("sampling_half_width", self.sampling_half_width),
            ("approximation_error", self.approximation_error),
            ("systematic_bias", self.systematic_bias),
            ("total_error_bound", self.total_error_bound),
        ] {
            if let Some(value) = value {
                if !value.is_finite() || value < 0.0 {
                    return Err(qrt_core::RuntimeError::invalid(format!(
                        "quality evidence {label} must be finite and nonnegative"
                    )));
                }
            }
        }
        if let Some(confidence) = self.confidence {
            if !(0.0..1.0).contains(&confidence) {
                return Err(qrt_core::RuntimeError::invalid(
                    "quality evidence confidence must be in [0,1)",
                ));
            }
        }
        if let Some(range) = self.value_range {
            if !range[0].is_finite() || !range[1].is_finite() || range[0] > range[1] {
                return Err(qrt_core::RuntimeError::invalid(
                    "quality evidence value range is invalid",
                ));
            }
        }
        if self.hard_bound {
            let has_provenance = self
                .notes
                .iter()
                .any(|note| note.contains("proven") || note.contains("validated bound"));
            if !has_provenance {
                return Err(qrt_core::RuntimeError::invalid(
                    "hard quality bound requires a proven-bound provenance note",
                ));
            }
        }
        Ok(())
    }
}

fn declared_numerical_tolerance(method: BackendMethod) -> Option<f64> {
    match method {
        BackendMethod::ReferenceStateVector | BackendMethod::OptimizedStateVector => Some(1e-12),
        BackendMethod::Stabilizer => Some(1e-15),
        BackendMethod::AerStateVector => Some(1e-11),
        BackendMethod::CudaStateVector | BackendMethod::CudaqStateVector => Some(1e-10),
        BackendMethod::AerMps => Some(1e-11),
        BackendMethod::AerNoise
        | BackendMethod::ProviderStateVector
        | BackendMethod::MockStateVector => None,
    }
}

fn ideal_simulation_bias(method: BackendMethod) -> Option<f64> {
    match method {
        BackendMethod::ReferenceStateVector
        | BackendMethod::OptimizedStateVector
        | BackendMethod::Stabilizer
        | BackendMethod::AerStateVector
        | BackendMethod::CudaStateVector
        | BackendMethod::CudaqStateVector => Some(0.0),
        _ => None,
    }
}

/// Build hard/numerical quality evidence for one completed result. The
/// `confidence` governs finite-shot intervals only; it is not a hardware
/// fidelity claim and it is never converted into a systematic-bias bound.
pub fn evidence_for(
    caps: &BackendCapabilities,
    analysis: &Analysis,
    outcome: &ExecutionOutcome,
    confidence: f64,
    now_unix: u64,
) -> QualityEvidence {
    let confidence = inference::validate_confidence(confidence, "quality").unwrap_or(0.95);
    let alpha = 1.0 - confidence;
    let method = caps
        .methods
        .first()
        .copied()
        .unwrap_or(BackendMethod::ReferenceStateVector);
    let mut notes = Vec::new();
    let (domain, observable, range, shots, sampling, sampling_method, numerical_class) =
        match &outcome.result {
            ExecutionResult::Counts { counts } => {
                let sampling = inference::indicator_half_width(counts.shots, alpha).ok();
                (
                    "counts".to_string(),
                    "single z-basis bitstring probability".to_string(),
                    Some([0.0, 1.0]),
                    counts.shots,
                    sampling,
                    "hoeffding_indicator_fixed_n".to_string(),
                    "not_applicable".to_string(),
                )
            }
            ExecutionResult::Expectation { expectation } => {
                let range = expectation.observable_range.or_else(|| {
                    if expectation.term_coefficients.is_empty() {
                        notes.push(
                            "weighted-observable range is not declared; no range-dependent sampling bound is claimed"
                                .to_string(),
                        );
                        None
                    } else {
                        inference::weighted_pauli_range(&expectation.term_coefficients).ok()
                    }
                });
                let interval_half = expectation
                    .interval
                    .map(|interval| (interval.upper - interval.lower).max(0.0) / 2.0);
                let sampling = if expectation.exact {
                    notes.push(
                        "exact/local expectation has no sampling interval; finite f64 tolerance remains separate"
                            .to_string(),
                    );
                    None
                } else {
                    interval_half.or_else(|| {
                        range.and_then(|range| {
                            inference::hoeffding_half_width(
                                range[1] - range[0],
                                expectation.effective_shots,
                                alpha,
                            )
                            .ok()
                        })
                    })
                };
                (
                    "expectation".to_string(),
                    format!("weighted Pauli sum terms={}", expectation.num_terms),
                    range,
                    expectation.effective_shots,
                    sampling,
                    if expectation.exact {
                        "none_exact".to_string()
                    } else {
                        "reported_or_hoeffding_weighted".to_string()
                    },
                    "declared_numerical_tolerance".to_string(),
                )
            }
            ExecutionResult::StateVector { state_vector } => (
                "state_vector".to_string(),
                format!("state_vector[{}]", state_vector.num_qubits),
                None,
                0,
                None,
                "none_statevector".to_string(),
                "declared_numerical_tolerance".to_string(),
            ),
        };
    let numerical = declared_numerical_tolerance(method);
    let approximation = match method {
        BackendMethod::AerMps => {
            notes.push(
                "MPS truncation error depends on explicit truncation options and is not bounded here"
                    .to_string(),
            );
            None
        }
        BackendMethod::AerNoise => {
            notes.push("simulated noise model is not calibrated hardware bias".to_string());
            None
        }
        BackendMethod::ProviderStateVector => {
            notes.push(
                "provider simulator quality is provider-reported; no local hard bound is claimed"
                    .to_string(),
            );
            None
        }
        BackendMethod::MockStateVector => {
            notes.push("mock/fixture result is not a physical measurement".to_string());
            None
        }
        _ => Some(0.0),
    };
    let bias = ideal_simulation_bias(method);
    if bias.is_some() {
        notes.push(
            "declared ideal-simulation bias is zero relative to the declared mathematical model; hardware bias is not implied"
                .to_string(),
        );
    }
    if numerical.is_some() {
        notes.push(
            "numerical value is a declared f64 tolerance, not a proven hard upper bound"
                .to_string(),
        );
    }
    let total = match (numerical, approximation, bias, sampling) {
        (Some(n), Some(a), Some(b), Some(s)) => Some(n + a + b + s),
        (Some(n), Some(a), Some(b), None) => Some(n + a + b),
        _ => None,
    };
    let calibration_age = caps
        .calibration
        .updated_unix
        .map(|updated| now_unix.saturating_sub(updated));
    QualityEvidence {
        schema_version: QUALITY_SCHEMA_VERSION,
        domain,
        observable,
        value_range: range,
        completed_shots: outcome.provenance.completed_shots.max(shots),
        circuit_depth: analysis.depth,
        two_qubit_gates: analysis.two_qubit_gates,
        measurements: analysis.measurements,
        connectivity: format!("{:?}", caps.connectivity).to_ascii_lowercase(),
        method: method.as_str().to_string(),
        calibration_epoch: caps.calibration.epoch.clone(),
        calibration_age_seconds: calibration_age,
        calibration_stale: caps.calibration.is_stale(now_unix),
        evidence_class: caps.evidence_class.as_str().to_string(),
        evidence_source: caps.snapshot_source.clone(),
        numerical_error: numerical,
        numerical_error_class: numerical_class,
        sampling_half_width: sampling,
        sampling_method,
        approximation_error: approximation,
        systematic_bias: bias,
        total_error_bound: total,
        confidence: sampling.map(|_| confidence),
        hard_bound: false,
        notes,
    }
}

pub fn is_hard_bound_class(class: EvidenceClass) -> bool {
    matches!(class, EvidenceClass::MeasuredLocal)
}
