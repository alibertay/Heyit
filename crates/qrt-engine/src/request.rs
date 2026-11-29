//! Typed execution policy, desired result and request contracts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qrt_core::{Circuit, Limits, PauliSum, Result, RuntimeError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionModePolicy {
    #[default]
    Simulation,
    Hardware,
    Either,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanObjective {
    #[default]
    MinTime,
    MinCost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPolicy {
    #[serde(default)]
    pub mode: ExecutionModePolicy,
    #[serde(default)]
    pub backend_allowlist: Vec<String>,
    pub max_wall_seconds: Option<u64>,
    pub max_memory_bytes: Option<u64>,
    pub max_shots: Option<u64>,
    /// Hard provider spend cap. Default is zero external spend.
    #[serde(default = "zero_cost")]
    pub max_provider_cost_microusd: Option<u64>,
    #[serde(default)]
    pub allow_approximation: bool,
    #[serde(default)]
    pub objective: PlanObjective,
}

fn zero_cost() -> Option<u64> {
    Some(0)
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            mode: ExecutionModePolicy::Simulation,
            backend_allowlist: Vec::new(),
            max_wall_seconds: None,
            max_memory_bytes: None,
            max_shots: None,
            max_provider_cost_microusd: Some(0),
            allow_approximation: false,
            objective: PlanObjective::MinTime,
        }
    }
}

impl ExecutionPolicy {
    pub fn validate(&self) -> Result<()> {
        if self.max_wall_seconds == Some(0) {
            return Err(RuntimeError::invalid("max_wall_seconds must be positive"));
        }
        if self.max_memory_bytes == Some(0) {
            return Err(RuntimeError::invalid("max_memory_bytes must be positive"));
        }
        if self.max_shots == Some(0) {
            return Err(RuntimeError::invalid("max_shots must be positive"));
        }
        for id in &self.backend_allowlist {
            if id.is_empty()
                || id.len() > 128
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            {
                return Err(RuntimeError::invalid(
                    "backend allowlist entries must be safe backend identifiers",
                ));
            }
        }
        Ok(())
    }

    pub fn memory_budget(&self, limits: &Limits) -> u64 {
        self.max_memory_bytes
            .unwrap_or(limits.max_state_bytes)
            .min(limits.max_state_bytes)
    }

    pub fn shot_budget(&self, limits: &Limits) -> u64 {
        self.max_shots
            .unwrap_or(limits.max_shots)
            .min(limits.max_shots)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "estimation", rename_all = "snake_case", deny_unknown_fields)]
pub enum EstimationMode {
    Exact,
    FixedShot {
        shots: u64,
        confidence: f64,
    },
    Adaptive {
        epsilon: f64,
        confidence: f64,
        max_shots: u64,
        min_shots: u64,
        max_looks: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesiredResult {
    Counts {
        shots: u64,
    },
    Expectation {
        observable: PauliSum,
        estimation: EstimationMode,
    },
    StateVector,
}

impl DesiredResult {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Counts { .. } => "counts",
            Self::Expectation { .. } => "expectation",
            Self::StateVector => "state_vector",
        }
    }

    pub fn reserved_shots(&self) -> u64 {
        match self {
            Self::Counts { shots } => *shots,
            Self::Expectation { estimation, .. } => match estimation {
                EstimationMode::Exact => 0,
                EstimationMode::FixedShot { shots, .. } => *shots,
                EstimationMode::Adaptive { max_shots, .. } => *max_shots,
            },
            Self::StateVector => 0,
        }
    }

    pub fn validate(&self, limits: &Limits) -> Result<()> {
        match self {
            Self::Counts { shots } => {
                if *shots == 0 || *shots > limits.max_shots {
                    return Err(RuntimeError::budget(format!(
                        "counts shots {shots} outside supported range 1..={}",
                        limits.max_shots
                    )));
                }
            }
            Self::Expectation {
                observable,
                estimation,
            } => {
                if observable.terms.is_empty() {
                    return Err(RuntimeError::invalid("observable has no terms"));
                }
                match estimation {
                    EstimationMode::Exact => {}
                    EstimationMode::FixedShot { shots, confidence } => {
                        if *shots == 0 || *shots > limits.max_shots {
                            return Err(RuntimeError::budget("fixed-shot count is outside limits"));
                        }
                        if !(*confidence > 0.0 && *confidence < 1.0) {
                            return Err(RuntimeError::invalid(
                                "confidence must be strictly between 0 and 1",
                            ));
                        }
                    }
                    EstimationMode::Adaptive {
                        epsilon,
                        confidence,
                        max_shots,
                        min_shots,
                        max_looks,
                    } => {
                        if !epsilon.is_finite() || *epsilon <= 0.0 {
                            return Err(RuntimeError::invalid(
                                "epsilon must be finite and positive",
                            ));
                        }
                        if !(*confidence > 0.0 && *confidence < 1.0) {
                            return Err(RuntimeError::invalid(
                                "confidence must be strictly between 0 and 1",
                            ));
                        }
                        if *min_shots == 0 || *max_shots == 0 || min_shots > max_shots {
                            return Err(RuntimeError::invalid("adaptive shot bounds are invalid"));
                        }
                        if *max_shots > limits.max_shots {
                            return Err(RuntimeError::budget(
                                "adaptive max_shots exceeds runtime limit",
                            ));
                        }
                        if *max_looks == 0 {
                            return Err(RuntimeError::invalid("max_looks must be positive"));
                        }
                    }
                }
            }
            Self::StateVector => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case", deny_unknown_fields)]
pub enum BackendSelection {
    #[default]
    Auto,
    Id {
        id: String,
    },
}

impl BackendSelection {
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Auto => None,
            Self::Id { id } => Some(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionRequest {
    #[serde(default)]
    pub policy: ExecutionPolicy,
    pub desired: DesiredResult,
    pub seed: Option<u64>,
    #[serde(default)]
    pub backend: BackendSelection,
    #[serde(default)]
    pub bindings: BTreeMap<String, f64>,
    #[serde(default)]
    pub backend_options: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ExecutionRequest {
    pub fn new(desired: DesiredResult) -> Self {
        Self {
            policy: ExecutionPolicy::default(),
            desired,
            seed: None,
            backend: BackendSelection::Auto,
            bindings: BTreeMap::new(),
            backend_options: BTreeMap::new(),
            note: None,
        }
    }

    pub fn validate(&self, limits: &Limits) -> Result<()> {
        self.policy.validate()?;
        self.desired.validate(limits)?;
        for (name, value) in &self.bindings {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(RuntimeError::invalid("invalid parameter binding name"));
            }
            if !value.is_finite() {
                return Err(RuntimeError::invalid(format!(
                    "binding for '{name}' must be finite"
                )));
            }
        }
        if let BackendSelection::Id { id } = &self.backend {
            if id.is_empty()
                || id.len() > 128
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            {
                return Err(RuntimeError::invalid("requested backend id is invalid"));
            }
        }
        if matches!(self.desired, DesiredResult::StateVector)
            && matches!(self.policy.mode, ExecutionModePolicy::Hardware)
        {
            return Err(RuntimeError::invalid(
                "state-vector results are local-only and cannot be requested in hardware mode",
            ));
        }
        Ok(())
    }

    pub fn reserved_shots(&self) -> u64 {
        self.desired.reserved_shots()
    }

    /// Stable fingerprint of the (bound) request. The caller includes the bound
    /// circuit hash separately when forming a job fingerprint.
    pub fn fingerprint(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        let digest = Sha256::digest(&bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        Ok(out)
    }

    pub fn request_fingerprint(&self, circuit: &Circuit) -> Result<String> {
        let request_hash = self.fingerprint()?;
        let circuit_hash = qrt_core::hash_circuit(circuit);
        let digest = Sha256::digest(format!("{request_hash}:{circuit_hash}").as_bytes());
        let mut out = String::with_capacity(64);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_defaults_are_zero_spend_simulation() {
        let policy = ExecutionPolicy::default();
        assert_eq!(policy.mode, ExecutionModePolicy::Simulation);
        assert_eq!(policy.max_provider_cost_microusd, Some(0));
        assert!(policy.validate().is_ok());
    }

    #[test]
    fn request_validation_rejects_bad_values() {
        let limits = Limits::default();
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        req.policy.max_wall_seconds = Some(0);
        assert!(req.validate(&limits).is_err());
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots: 0 });
        req.policy = ExecutionPolicy::default();
        assert!(req.validate(&limits).is_err());
        let mut req = ExecutionRequest::new(DesiredResult::StateVector);
        req.policy.mode = ExecutionModePolicy::Hardware;
        assert!(req.validate(&limits).is_err());
    }

    #[test]
    fn adaptive_bounds_are_validated() {
        let limits = Limits::default();
        let observable = PauliSum::parse("Z", 1, None).unwrap();
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable,
            estimation: EstimationMode::Adaptive {
                epsilon: 0.02,
                confidence: 0.95,
                max_shots: 50_000,
                min_shots: 100,
                max_looks: 16,
            },
        });
        assert!(req.validate(&limits).is_ok());
        assert_eq!(req.reserved_shots(), 50_000);
    }

    #[test]
    fn fingerprints_are_stable_and_sensitive() {
        let a = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let b = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let mut c = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        c.seed = Some(1);
        assert_eq!(a.fingerprint().unwrap(), b.fingerprint().unwrap());
        assert_ne!(a.fingerprint().unwrap(), c.fingerprint().unwrap());
    }
}
