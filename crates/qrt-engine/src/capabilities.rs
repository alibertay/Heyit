//! Backend capability snapshots with explicit units, expiry and cost semantics.
//! Unknown required fields, unsupported schema versions and ambiguous costs are
//! rejected; the planner never treats missing cost as zero.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use qrt_core::{BackendKind, Gate, Limits, MicroUsd, Result, RuntimeError};

pub const CAPABILITY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendMethod {
    ReferenceStateVector,
    OptimizedStateVector,
    Stabilizer,
    MockStateVector,
    ProviderStateVector,
    AerNoise,
    AerMps,
    CudaStateVector,
}

impl BackendMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReferenceStateVector => "reference-statevector",
            Self::OptimizedStateVector => "optimized-statevector",
            Self::Stabilizer => "stabilizer",
            Self::MockStateVector => "mock-statevector",
            Self::ProviderStateVector => "provider-statevector",
            Self::AerNoise => "aer-noise",
            Self::AerMps => "aer-mps",
            Self::CudaStateVector => "cuda-statevector",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultCapability {
    Counts,
    Expectation,
    StateVector,
}

impl ResultCapability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Counts => "counts",
            Self::Expectation => "expectation",
            Self::StateVector => "state_vector",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Connectivity {
    Full,
    Line,
    LineDirectional,
    Graph,
}

/// Cost metadata. `None` means unknown, never zero. Units are integer
/// micro-USD; no floating-point money is used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostDescriptor {
    pub fixed_microusd: Option<u64>,
    pub per_shot_microusd: Option<u64>,
    pub source: String,
    pub quoted_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueDescriptor {
    pub known: bool,
    pub estimate_seconds: Option<f64>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendCapabilities {
    pub schema_version: u32,
    pub id: String,
    pub vendor: Option<String>,
    pub kind: BackendKind,
    pub methods: Vec<BackendMethod>,
    pub results: Vec<ResultCapability>,
    pub gates: Vec<Gate>,
    pub connectivity: Connectivity,
    pub max_qubits: usize,
    pub max_shots: u64,
    pub supports_mid_circuit: bool,
    pub supports_reset: bool,
    pub supports_conditionals: bool,
    pub precision: String,
    pub live: bool,
    pub cost: CostDescriptor,
    pub queue: QueueDescriptor,
    pub snapshot_unix: u64,
    pub snapshot_ttl_seconds: u64,
    pub region: Option<String>,
}

impl BackendCapabilities {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != CAPABILITY_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported capability schema version {}",
                self.schema_version
            )));
        }
        if self.id.is_empty()
            || self.id.len() > 128
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(RuntimeError::invalid("backend id is invalid"));
        }
        if self.methods.is_empty() || self.results.is_empty() || self.gates.is_empty() {
            return Err(RuntimeError::invalid(
                "capabilities must declare methods, results and gates",
            ));
        }
        let mut methods = BTreeSet::new();
        for method in &self.methods {
            if !methods.insert(*method) {
                return Err(RuntimeError::invalid("duplicate backend method"));
            }
        }
        let mut results = BTreeSet::new();
        for result in &self.results {
            if !results.insert(*result) {
                return Err(RuntimeError::invalid("duplicate result capability"));
            }
        }
        let mut gates = BTreeSet::new();
        for gate in &self.gates {
            if !gates.insert(*gate) {
                return Err(RuntimeError::invalid("duplicate gate capability"));
            }
        }
        if self.max_qubits == 0 || self.max_qubits > 4096 {
            return Err(RuntimeError::invalid("max_qubits is outside a safe range"));
        }
        if self.max_shots == 0 || self.max_shots > 1_000_000_000 {
            return Err(RuntimeError::invalid("max_shots is outside a safe range"));
        }
        if !matches!(self.precision.as_str(), "f64" | "f32" | "mixed") {
            return Err(RuntimeError::invalid(
                "precision must be one of f64, f32 or mixed",
            ));
        }
        if self.cost.source.is_empty() || self.queue.source.is_empty() {
            return Err(RuntimeError::invalid(
                "cost and queue descriptors must document their source",
            ));
        }
        if matches!(self.kind, BackendKind::Hardware) && !self.live {
            return Err(RuntimeError::invalid(
                "hardware capabilities must be marked live only when a real provider path exists",
            ));
        }
        if self.snapshot_ttl_seconds == 0 {
            return Err(RuntimeError::invalid(
                "capability snapshot TTL must be positive",
            ));
        }
        if let Some(seconds) = self.queue.estimate_seconds {
            if !seconds.is_finite() || seconds < 0.0 {
                return Err(RuntimeError::invalid(
                    "queue estimate must be finite and nonnegative",
                ));
            }
        }
        if self.queue.known && self.queue.estimate_seconds.is_none() {
            return Err(RuntimeError::invalid(
                "known queue metadata must include an estimate",
            ));
        }
        Ok(())
    }

    pub fn supports_gate(&self, gate: Gate) -> bool {
        self.gates.contains(&gate)
    }

    pub fn supports_result(&self, kind: &str) -> bool {
        self.results.iter().any(|r| r.as_str() == kind)
    }

    pub fn is_stale(&self, now_unix: u64) -> bool {
        now_unix.saturating_sub(self.snapshot_unix) > self.snapshot_ttl_seconds
    }

    /// Estimated provider cost, or `None` when any required component is
    /// unknown. Local zero fees are explicit and sourced.
    pub fn estimated_cost(&self, shots: u64) -> Option<MicroUsd> {
        let fixed = self.cost.fixed_microusd?;
        let per_shot = self.cost.per_shot_microusd?;
        let variable = per_shot.checked_mul(shots)?;
        fixed.checked_add(variable).map(MicroUsd)
    }

    pub fn local_statevector(snapshot_unix: u64, limits: &Limits, assembly_enabled: bool) -> Self {
        let max_qubits = (1..=62usize)
            .take_while(|n| {
                Limits::default()
                    .state_vector_bytes(*n)
                    .map(|b| b <= limits.max_state_bytes)
                    .unwrap_or(false)
                    && *n <= limits.max_qubits
            })
            .last()
            .unwrap_or(0);
        Self {
            schema_version: CAPABILITY_SCHEMA_VERSION,
            id: "local-statevector".to_string(),
            vendor: Some("qrt".to_string()),
            kind: BackendKind::Simulator,
            methods: vec![if assembly_enabled {
                BackendMethod::OptimizedStateVector
            } else {
                BackendMethod::ReferenceStateVector
            }],
            results: vec![
                ResultCapability::Counts,
                ResultCapability::Expectation,
                ResultCapability::StateVector,
            ],
            gates: all_gates(),
            connectivity: Connectivity::Full,
            max_qubits,
            max_shots: limits.max_shots,
            supports_mid_circuit: true,
            supports_reset: true,
            supports_conditionals: true,
            precision: "f64".to_string(),
            live: false,
            cost: CostDescriptor {
                fixed_microusd: Some(0),
                per_shot_microusd: Some(0),
                source: "local_no_provider_fee".to_string(),
                quoted_unix: Some(snapshot_unix),
            },
            queue: QueueDescriptor {
                known: true,
                estimate_seconds: Some(0.0),
                source: "local_in_process".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 86_400,
            region: None,
        }
    }

    pub fn local_stabilizer(snapshot_unix: u64, limits: &Limits) -> Self {
        Self {
            schema_version: CAPABILITY_SCHEMA_VERSION,
            id: "local-stabilizer".to_string(),
            vendor: Some("qrt".to_string()),
            kind: BackendKind::Simulator,
            methods: vec![BackendMethod::Stabilizer],
            results: vec![ResultCapability::Counts],
            gates: clifford_gates(),
            connectivity: Connectivity::Full,
            max_qubits: limits.max_qubits,
            max_shots: limits.max_shots,
            supports_mid_circuit: true,
            supports_reset: true,
            supports_conditionals: true,
            precision: "f64".to_string(),
            live: false,
            cost: CostDescriptor {
                fixed_microusd: Some(0),
                per_shot_microusd: Some(0),
                source: "local_no_provider_fee".to_string(),
                quoted_unix: Some(snapshot_unix),
            },
            queue: QueueDescriptor {
                known: true,
                estimate_seconds: Some(0.0),
                source: "local_in_process".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 86_400,
            region: None,
        }
    }

    pub fn mock(
        snapshot_unix: u64,
        per_shot_microusd: u64,
        queue_seconds: f64,
        max_qubits: usize,
        max_shots: u64,
    ) -> Self {
        let mut caps = Self::mock_with_id(
            "mock-simulator",
            snapshot_unix,
            per_shot_microusd,
            queue_seconds,
            max_qubits,
            max_shots,
        );
        caps.id = "mock-simulator".to_string();
        caps
    }

    pub fn mock_with_id(
        id: impl Into<String>,
        snapshot_unix: u64,
        per_shot_microusd: u64,
        queue_seconds: f64,
        max_qubits: usize,
        max_shots: u64,
    ) -> Self {
        Self {
            schema_version: CAPABILITY_SCHEMA_VERSION,
            id: id.into(),
            vendor: Some("qrt-test".to_string()),
            kind: BackendKind::Mock,
            methods: vec![BackendMethod::MockStateVector],
            results: vec![ResultCapability::Counts],
            gates: all_gates(),
            connectivity: Connectivity::Full,
            max_qubits,
            max_shots,
            supports_mid_circuit: true,
            supports_reset: true,
            supports_conditionals: true,
            precision: "f64".to_string(),
            live: false,
            cost: CostDescriptor {
                fixed_microusd: Some(1000),
                per_shot_microusd: Some(per_shot_microusd),
                source: "mock_price_not_a_real_charge".to_string(),
                quoted_unix: Some(snapshot_unix),
            },
            queue: QueueDescriptor {
                known: true,
                estimate_seconds: Some(queue_seconds),
                source: "mock_virtual_clock".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 3600,
            region: None,
        }
    }
}

pub fn all_gates() -> Vec<Gate> {
    vec![
        Gate::Id,
        Gate::X,
        Gate::Y,
        Gate::Z,
        Gate::H,
        Gate::S,
        Gate::Sdg,
        Gate::T,
        Gate::Tdg,
        Gate::Rx,
        Gate::Ry,
        Gate::Rz,
        Gate::Cx,
        Gate::Cz,
        Gate::Swap,
        Gate::Cp,
    ]
}

pub fn clifford_gates() -> Vec<Gate> {
    vec![
        Gate::Id,
        Gate::X,
        Gate::Y,
        Gate::Z,
        Gate::H,
        Gate::S,
        Gate::Sdg,
        Gate::Cx,
        Gate::Cz,
        Gate::Swap,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_capabilities_are_valid_and_zero_cost_sourced() {
        let caps = BackendCapabilities::local_statevector(100, &Limits::default(), true);
        caps.validate().unwrap();
        assert_eq!(caps.estimated_cost(1000), Some(MicroUsd(0)));
        assert_eq!(caps.max_qubits, 23);
        assert!(caps.supports_gate(Gate::Rz));
        assert!(caps.supports_result("expectation"));
        assert!(!caps.supports_result("hardware_magic"));
    }

    #[test]
    fn unknown_cost_is_not_zero() {
        let mut caps = BackendCapabilities::local_statevector(100, &Limits::default(), true);
        caps.cost.per_shot_microusd = None;
        assert_eq!(caps.estimated_cost(10), None);
    }

    #[test]
    fn exact_unknown_fields_are_rejected_by_serde() {
        let caps = BackendCapabilities::local_statevector(100, &Limits::default(), true);
        let mut value = serde_json::to_value(&caps).unwrap();
        value["mystery_field"] = serde_json::json!(true);
        assert!(serde_json::from_value::<BackendCapabilities>(value).is_err());
    }

    #[test]
    fn stale_snapshots_are_detected() {
        let mut caps = BackendCapabilities::local_statevector(100, &Limits::default(), true);
        caps.snapshot_ttl_seconds = 10;
        assert!(!caps.is_stale(105));
        assert!(caps.is_stale(111));
    }

    #[test]
    fn simulated_hardware_without_live_path_is_rejected() {
        let mut caps = BackendCapabilities::local_statevector(100, &Limits::default(), true);
        caps.kind = BackendKind::Hardware;
        assert!(caps.validate().is_err());
    }

    #[test]
    fn stabilizer_capabilities_are_clifford_only() {
        let caps = BackendCapabilities::local_stabilizer(1, &Limits::default());
        caps.validate().unwrap();
        assert!(caps.supports_gate(Gate::Cx));
        assert!(!caps.supports_gate(Gate::T));
        assert!(caps.supports_result("counts"));
        assert!(!caps.supports_result("expectation"));
    }
}
