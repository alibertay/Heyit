//! Result-specific numerical quality evidence (HR211).
//!
//! Hard accuracy guarantees are never synthesized from a backend label. The
//! evidence separates: exact numerical error (known only for verified local
//! engines), finite-shot sampling uncertainty, approximation/truncation,
//! systematic bias (unknown unless declared), calibration age and domain.
//! `total_error_bound` is present only when every hard component is known.

use serde::{Deserialize, Serialize};

use qrt_core::{ExecutionOutcome, ExecutionResult};

use crate::analyze::Analysis;
use crate::capabilities::{BackendCapabilities, BackendMethod, EvidenceClass};

pub const QUALITY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityEvidence {
    pub schema_version: u32,
    pub domain: String,
    pub observable: String,
    pub value_range: [f64; 2],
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
    pub numerical_error: Option<f64>,
    pub sampling_half_width: Option<f64>,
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
        if self.value_range[0] > self.value_range[1] {
            return Err(qrt_core::RuntimeError::invalid(
                "quality evidence value range is inverted",
            ));
        }
        Ok(())
    }
}

/// Build hard/numerical quality evidence for one completed result. The
/// `confidence` governs the finite-shot half-width only; it is not a hardware
/// fidelity claim.
pub fn evidence_for(
    caps: &BackendCapabilities,
    analysis: &Analysis,
    outcome: &ExecutionOutcome,
    confidence: f64,
    now_unix: u64,
) -> QualityEvidence {
    let confidence = if confidence.is_finite() && confidence > 0.0 && confidence < 1.0 {
        confidence
    } else {
        0.95
    };
    let alpha = (1.0 - confidence).max(1e-12);
    let method = caps
        .methods
        .first()
        .copied()
        .unwrap_or(BackendMethod::ReferenceStateVector);
    let (domain, observable, range, shots, sampling) = match &outcome.result {
        ExecutionResult::Counts { counts } => (
            "counts".to_string(),
            "z-basis bitstring probability".to_string(),
            [0.0, 1.0],
            counts.shots,
            Some((2.0 * (2.0 / alpha).ln() / (2.0 * counts.shots.max(1) as f64)).sqrt()),
        ),
        ExecutionResult::Expectation { expectation } => (
            "expectation".to_string(),
            format!("pauli-sum terms={}", expectation.num_terms),
            [-1.0, 1.0],
            expectation.effective_shots,
            if expectation.exact {
                None
            } else {
                Some(
                    (2.0 * (2.0 / alpha).ln() / (2.0 * expectation.effective_shots.max(1) as f64))
                        .sqrt(),
                )
            },
        ),
        ExecutionResult::StateVector { state_vector } => (
            "state_vector".to_string(),
            format!("state_vector[{}]", state_vector.num_qubits),
            [0.0, 1.0],
            0,
            None,
        ),
    };
    let (numerical, approximation, bias, hard, notes) = match method {
        BackendMethod::ReferenceStateVector | BackendMethod::OptimizedStateVector => (
            Some(0.0),
            Some(0.0),
            Some(0.0),
            true,
            vec!["exact f64 local arithmetic for the supported gate set".to_string()],
        ),
        BackendMethod::Stabilizer => (
            Some(0.0),
            Some(0.0),
            Some(0.0),
            true,
            vec!["exact Clifford sampling; state is stabilizer-representable".to_string()],
        ),
        BackendMethod::AerStateVector => (
            Some(1e-12),
            Some(0.0),
            None,
            false,
            vec![
                "pinned Aer statevector f64 numerical tolerance only".to_string(),
                "sampling uncertainty is separate from numerical tolerance".to_string(),
            ],
        ),
        BackendMethod::CudaStateVector | BackendMethod::CudaqStateVector => (
            Some(1e-11),
            Some(0.0),
            None,
            false,
            vec!["local GPU/CUDA-Q f64 parity tolerance; not hardware fidelity".to_string()],
        ),
        BackendMethod::AerMps => (
            None,
            None,
            None,
            false,
            vec![
                "MPS truncation error is not bounded by this evidence".to_string(),
                "approximation requires explicit opt-in".to_string(),
            ],
        ),
        BackendMethod::AerNoise => (
            None,
            None,
            None,
            false,
            vec!["simulated noise model is not calibrated hardware bias".to_string()],
        ),
        BackendMethod::ProviderStateVector => (
            None,
            None,
            None,
            false,
            vec![
                "provider device quality requires live calibration; fixture metadata is not live"
                    .to_string(),
            ],
        ),
        BackendMethod::MockStateVector => (
            None,
            None,
            None,
            false,
            vec!["mock/fixture result is not a physical measurement".to_string()],
        ),
    };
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
        sampling_half_width: sampling,
        approximation_error: approximation,
        systematic_bias: bias,
        total_error_bound: total,
        confidence: Some(confidence),
        hard_bound: hard && total.is_some(),
        notes,
    }
}

pub fn is_hard_bound_class(class: EvidenceClass) -> bool {
    matches!(class, EvidenceClass::MeasuredLocal)
}
