//! Typed result contracts and provenance. Invalid combinations fail validation
//! instead of being serialized as apparently trustworthy results.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Result, RuntimeError};

pub const RESULT_SCHEMA_VERSION: u32 = 1;
pub const BIT_ORDER: &str = "char_at_len_minus_1_minus_k_is_clbit_k";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    IdealSimulation,
    NoisySimulation,
    ApproximateSimulation,
    Hardware,
    Mock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Simulator,
    Hardware,
    Mock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminationReason {
    Completed,
    Cancelled,
    TimedOut,
    Failed,
    Partial,
}

/// Format classical bits for output as `c[n-1]...c[0]`.
pub fn format_bitstring(bits: &[bool], num_bits: usize) -> String {
    let mut out = String::with_capacity(num_bits);
    for k in (0..num_bits).rev() {
        out.push(if bits.get(k).copied().unwrap_or(false) {
            '1'
        } else {
            '0'
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub schema_version: u32,
    pub num_bits: usize,
    pub bit_order: String,
    pub shots: u64,
    pub counts: BTreeMap<String, u64>,
}

impl Counts {
    pub fn new(num_bits: usize, shots: u64, counts: BTreeMap<String, u64>) -> Result<Self> {
        let value = Self {
            schema_version: RESULT_SCHEMA_VERSION,
            num_bits,
            bit_order: BIT_ORDER.to_string(),
            shots,
            counts,
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != RESULT_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported result schema version {}",
                self.schema_version
            )));
        }
        if self.bit_order != BIT_ORDER {
            return Err(RuntimeError::invalid(format!(
                "unsupported bit order '{}'",
                self.bit_order
            )));
        }
        if self.num_bits == 0 {
            return Err(RuntimeError::invalid("counts must have at least one bit"));
        }
        if self.counts.is_empty() {
            return Err(RuntimeError::invalid("counts must not be empty"));
        }
        let mut total: u64 = 0;
        for (bits, count) in &self.counts {
            if bits.len() != self.num_bits || !bits.chars().all(|c| c == '0' || c == '1') {
                return Err(RuntimeError::invalid(
                    "counts contain a bitstring with invalid width or characters",
                ));
            }
            if *count == 0 {
                return Err(RuntimeError::invalid(
                    "zero-count outcomes must be omitted from counts",
                ));
            }
            total = total
                .checked_add(*count)
                .ok_or_else(|| RuntimeError::invalid("counts overflow u64"))?;
        }
        if total != self.shots {
            return Err(RuntimeError::invalid(format!(
                "counts sum to {total} but shots is {}",
                self.shots
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interval {
    pub lower: f64,
    pub upper: f64,
    pub confidence: f64,
}

impl Interval {
    pub fn new(lower: f64, upper: f64, confidence: f64) -> Result<Self> {
        let value = Self {
            lower,
            upper,
            confidence,
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.lower.is_finite() || !self.upper.is_finite() {
            return Err(RuntimeError::invalid("interval bounds must be finite"));
        }
        if self.lower > self.upper {
            return Err(RuntimeError::invalid(
                "interval lower bound exceeds upper bound",
            ));
        }
        if !(self.confidence > 0.0 && self.confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "interval confidence must be strictly between 0 and 1",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expectation {
    pub schema_version: u32,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<Interval>,
    pub exact: bool,
    pub method: String,
    pub effective_shots: u64,
    pub num_terms: usize,
    /// Declared range of the weighted observable. `None` means the range is not
    /// established by this result and must not be assumed to be `[-1, 1]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observable_range: Option<[f64; 2]>,
    /// Absolute per-term Pauli coefficients when the result is a weighted sum.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub term_coefficients: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub assumptions: String,
    pub bias_caveat: String,
}

impl Expectation {
    pub fn exact(value: f64, num_terms: usize) -> Result<Self> {
        let value = Self {
            schema_version: RESULT_SCHEMA_VERSION,
            value,
            interval: None,
            exact: true,
            method: "exact_state_vector".to_string(),
            effective_shots: 0,
            num_terms,
            observable_range: None,
            term_coefficients: Vec::new(),
            stop_reason: Some("exact".to_string()),
            assumptions: "Exact local state-vector computation; floating-point tolerance applies."
                .to_string(),
            bias_caveat: "No sampling bias; numerical floating-point error only.".to_string(),
        };
        value.validate()?;
        Ok(value)
    }

    pub fn sampled(
        value: f64,
        interval: Interval,
        method: impl Into<String>,
        effective_shots: u64,
        num_terms: usize,
        assumptions: impl Into<String>,
    ) -> Result<Self> {
        let value = Self {
            schema_version: RESULT_SCHEMA_VERSION,
            value,
            interval: Some(interval),
            exact: false,
            method: method.into(),
            effective_shots,
            num_terms,
            observable_range: None,
            term_coefficients: Vec::new(),
            stop_reason: None,
            assumptions: assumptions.into(),
            bias_caveat:
                "Interval covers sampling variation under stated assumptions; it does not certify closeness to an ideal target."
                    .to_string(),
        };
        value.validate()?;
        Ok(value)
    }

    /// Attach the declared weighted-observable range and coefficients. The
    /// range is used by quality evidence; it is never silently assumed.
    pub fn with_observable_range(
        mut self,
        range: [f64; 2],
        coefficients: Vec<f64>,
    ) -> Result<Self> {
        self.observable_range = Some(range);
        self.term_coefficients = coefficients;
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != RESULT_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported expectation schema version",
            ));
        }
        if !self.value.is_finite() {
            return Err(RuntimeError::invalid("expectation value must be finite"));
        }
        if let Some(reason) = &self.stop_reason {
            if reason.is_empty() {
                return Err(RuntimeError::invalid(
                    "stop_reason must not be empty when present",
                ));
            }
        }
        if self.method.is_empty() || self.assumptions.is_empty() {
            return Err(RuntimeError::invalid(
                "expectation method and assumptions must be documented",
            ));
        }
        if let Some(range) = self.observable_range {
            if !range[0].is_finite() || !range[1].is_finite() || range[0] >= range[1] {
                return Err(RuntimeError::invalid(
                    "expectation observable range must be finite and non-degenerate",
                ));
            }
        }
        for coefficient in &self.term_coefficients {
            if !coefficient.is_finite() {
                return Err(RuntimeError::invalid(
                    "expectation term coefficients must be finite",
                ));
            }
        }
        if !self.term_coefficients.is_empty() && self.term_coefficients.len() != self.num_terms {
            return Err(RuntimeError::invalid(
                "expectation coefficient count must match its term count",
            ));
        }
        if self.exact {
            if self.interval.is_some() {
                return Err(RuntimeError::invalid(
                    "exact expectation must not carry a sampling interval",
                ));
            }
        } else {
            let interval = self
                .interval
                .ok_or_else(|| RuntimeError::invalid("sampled expectation requires an interval"))?;
            interval.validate()?;
            if self.effective_shots == 0 {
                return Err(RuntimeError::invalid(
                    "sampled expectation requires a positive effective sample count",
                ));
            }
            if self.value < interval.lower - 1e-12 || self.value > interval.upper + 1e-12 {
                return Err(RuntimeError::invalid(
                    "expectation value lies outside its reported interval",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateVectorResult {
    pub schema_version: u32,
    pub num_qubits: usize,
    /// Amplitudes in little-endian qubit-index order; each pair is (real, imag).
    pub amplitudes: Vec<[f64; 2]>,
}

impl StateVectorResult {
    pub fn new(num_qubits: usize, amplitudes: Vec<[f64; 2]>) -> Result<Self> {
        let value = Self {
            schema_version: RESULT_SCHEMA_VERSION,
            num_qubits,
            amplitudes,
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != RESULT_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported state-vector schema version",
            ));
        }
        if self.num_qubits >= 63 {
            return Err(RuntimeError::invalid(
                "state-vector qubit count is too large",
            ));
        }
        let expected = 1usize
            .checked_shl(self.num_qubits as u32)
            .ok_or_else(|| RuntimeError::invalid("state-vector size overflow"))?;
        if self.amplitudes.len() != expected {
            return Err(RuntimeError::invalid(format!(
                "state vector has {} amplitudes, expected {}",
                self.amplitudes.len(),
                expected
            )));
        }
        for [re, im] in &self.amplitudes {
            if !re.is_finite() || !im.is_finite() {
                return Err(RuntimeError::invalid(
                    "state-vector amplitudes must be finite",
                ));
            }
        }
        let norm: f64 = self
            .amplitudes
            .iter()
            .map(|[re, im]| re * re + im * im)
            .sum();
        if !norm.is_finite() || (norm - 1.0).abs() > 1e-9 {
            return Err(RuntimeError::invalid(
                "state-vector norm deviates from 1 beyond 1e-9",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionResult {
    Counts { counts: Counts },
    Expectation { expectation: Expectation },
    StateVector { state_vector: StateVectorResult },
}

impl ExecutionResult {
    pub fn validate(&self) -> Result<()> {
        match self {
            ExecutionResult::Counts { counts } => counts.validate(),
            ExecutionResult::Expectation { expectation } => expectation.validate(),
            ExecutionResult::StateVector { state_vector } => state_vector.validate(),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            ExecutionResult::Counts { .. } => "counts",
            ExecutionResult::Expectation { .. } => "expectation",
            ExecutionResult::StateVector { .. } => "state_vector",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub schema_version: u32,
    pub requested_backend: String,
    pub selected_backend: String,
    pub backend_kind: BackendKind,
    pub mode: ExecutionMode,
    pub mock: bool,
    pub input_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_hash: Option<String>,
    pub runtime_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub requested_shots: Option<u64>,
    pub completed_shots: u64,
    pub started_utc: String,
    pub completed_utc: String,
    pub termination: TerminationReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_snapshot_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approximation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_cost_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Provenance {
    pub fn new(
        input_hash: impl Into<String>,
        selected_backend: impl Into<String>,
        backend_kind: BackendKind,
        mode: ExecutionMode,
        started_utc: impl Into<String>,
        completed_utc: impl Into<String>,
        completed_shots: u64,
    ) -> Self {
        let selected = selected_backend.into();
        Self {
            schema_version: RESULT_SCHEMA_VERSION,
            requested_backend: selected.clone(),
            selected_backend: selected,
            backend_kind,
            mode,
            mock: matches!(backend_kind, BackendKind::Mock),
            input_hash: input_hash.into(),
            compiled_hash: None,
            runtime_version: env!("CARGO_PKG_VERSION").to_string(),
            compiler_version: None,
            seed: None,
            requested_shots: None,
            completed_shots,
            started_utc: started_utc.into(),
            completed_utc: completed_utc.into(),
            termination: TerminationReason::Completed,
            plan_hash: None,
            capability_snapshot_utc: None,
            approximation: None,
            engine: None,
            calibration_id: None,
            estimated_cost_microusd: None,
            actual_cost_microusd: None,
            cost_source: None,
            notes: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != RESULT_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported provenance schema version",
            ));
        }
        if self.selected_backend.is_empty() || self.requested_backend.is_empty() {
            return Err(RuntimeError::invalid(
                "provenance backend names must not be empty",
            ));
        }
        if self.input_hash.len() != 64 || !self.input_hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(RuntimeError::invalid(
                "provenance input hash must be a 64-character hex digest",
            ));
        }
        if let Some(h) = &self.compiled_hash {
            if h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(RuntimeError::invalid(
                    "provenance compiled hash must be a 64-character hex digest",
                ));
            }
        }
        if self.started_utc.is_empty() || self.completed_utc.is_empty() {
            return Err(RuntimeError::invalid(
                "provenance timestamps must not be empty",
            ));
        }
        if self.runtime_version.is_empty() {
            return Err(RuntimeError::invalid("runtime version must not be empty"));
        }
        let mock = matches!(self.backend_kind, BackendKind::Mock);
        if self.mock != mock {
            return Err(RuntimeError::invalid(
                "mock flag must match backend kind; mocks must be labelled explicitly",
            ));
        }
        match self.mode {
            ExecutionMode::Hardware => {
                if !matches!(self.backend_kind, BackendKind::Hardware) {
                    return Err(RuntimeError::invalid(
                        "hardware mode requires a hardware backend kind",
                    ));
                }
            }
            ExecutionMode::Mock => {
                if !matches!(self.backend_kind, BackendKind::Mock) {
                    return Err(RuntimeError::invalid(
                        "mock mode requires a mock backend kind",
                    ));
                }
            }
            ExecutionMode::IdealSimulation
            | ExecutionMode::NoisySimulation
            | ExecutionMode::ApproximateSimulation => {
                if matches!(self.backend_kind, BackendKind::Hardware) {
                    return Err(RuntimeError::invalid(
                        "simulation provenance cannot name a hardware backend",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionOutcome {
    pub result: ExecutionResult,
    pub provenance: Provenance,
}

impl ExecutionOutcome {
    pub fn validate(&self) -> Result<()> {
        self.result.validate()?;
        self.provenance.validate()?;
        match &self.result {
            ExecutionResult::Counts { counts } => {
                if counts.shots != self.provenance.completed_shots {
                    return Err(RuntimeError::invalid(
                        "counts shots do not match provenance completed shots",
                    ));
                }
            }
            ExecutionResult::Expectation { expectation } => {
                if !expectation.exact
                    && expectation.effective_shots != self.provenance.completed_shots
                {
                    return Err(RuntimeError::invalid(
                        "expectation effective shots do not match provenance completed shots",
                    ));
                }
            }
            ExecutionResult::StateVector { .. } => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interval() -> Interval {
        Interval::new(0.4, 0.6, 0.95).unwrap()
    }

    #[test]
    fn counts_validation() {
        let mut map = BTreeMap::new();
        map.insert("00".to_string(), 5);
        map.insert("11".to_string(), 5);
        let c = Counts::new(2, 10, map.clone()).unwrap();
        assert_eq!(c.bit_order, BIT_ORDER);
        assert!(Counts::new(2, 11, map.clone()).is_err());
        let mut zero = map.clone();
        zero.insert("01".to_string(), 0);
        assert!(Counts::new(2, 10, zero).is_err());
        let mut badwidth = BTreeMap::new();
        badwidth.insert("0".to_string(), 10);
        assert!(Counts::new(2, 10, badwidth).is_err());
    }

    #[test]
    fn bitstring_display_order() {
        let bits = [true, false, true];
        assert_eq!(format_bitstring(&bits, 3), "101");
        assert_eq!(format_bitstring(&[false, true], 4), "0010");
    }

    #[test]
    fn expectation_modes() {
        let exact = Expectation::exact(0.5, 2).unwrap();
        assert!(exact.validate().is_ok());
        let sampled =
            Expectation::sampled(0.5, interval(), "hoeffding", 100, 2, "independent shots")
                .unwrap();
        assert!(sampled.validate().is_ok());
        let mut bad = sampled.clone();
        bad.value = 2.0;
        assert!(bad.validate().is_err());
        let mut bad = sampled;
        bad.effective_shots = 0;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn state_vector_validation() {
        let amps = vec![[1.0, 0.0], [0.0, 0.0]];
        assert!(StateVectorResult::new(1, amps).is_ok());
        assert!(StateVectorResult::new(1, vec![[1.0, 0.0]]).is_err());
        assert!(StateVectorResult::new(1, vec![[0.9, 0.0], [0.9, 0.0]]).is_err());
        assert!(StateVectorResult::new(1, vec![[f64::NAN, 0.0], [0.0, 0.0]]).is_err());
    }

    #[test]
    fn provenance_truthfulness_rules() {
        let h = "a".repeat(64);
        let mut p = Provenance::new(
            h,
            "local-statevector",
            BackendKind::Simulator,
            ExecutionMode::IdealSimulation,
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:01Z",
            10,
        );
        assert!(p.validate().is_ok());
        p.mock = true;
        assert!(p.validate().is_err());
        p.mock = false;
        p.backend_kind = BackendKind::Hardware;
        assert!(p.validate().is_err());
    }

    #[test]
    fn outcome_consistency() {
        let h = "b".repeat(64);
        let mut map = BTreeMap::new();
        map.insert("0".to_string(), 3);
        map.insert("1".to_string(), 7);
        let counts = Counts::new(1, 10, map).unwrap();
        let provenance = Provenance::new(
            h,
            "local-statevector",
            BackendKind::Simulator,
            ExecutionMode::IdealSimulation,
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:01Z",
            10,
        );
        let outcome = ExecutionOutcome {
            result: ExecutionResult::Counts { counts },
            provenance,
        };
        assert!(outcome.validate().is_ok());
        let mut broken = outcome;
        if let ExecutionResult::Counts { counts } = &mut broken.result {
            counts.shots = 11;
        }
        assert!(broken.validate().is_err());
    }
}
