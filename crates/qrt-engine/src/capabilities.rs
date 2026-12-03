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
    AerStateVector,
    CudaStateVector,
    CudaqStateVector,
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
            Self::AerStateVector => "aer-statevector",
            Self::CudaStateVector => "cuda-statevector",
            Self::CudaqStateVector => "cudaq-statevector",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    /// Actual observations on this local host.
    MeasuredLocal,
    /// Offline provider/device fixture; never live hardware metadata.
    OfflineFixture,
    /// Synthetic or replay trace used only for research evidence.
    SyntheticReplay,
    /// Replayed provider trace supplied by an operator.
    ProviderReplay,
    /// Configured live device metadata that has not been exercised by this run.
    ConfiguredLive,
    #[default]
    Unknown,
}

impl EvidenceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MeasuredLocal => "measured_local",
            Self::OfflineFixture => "offline_fixture",
            Self::SyntheticReplay => "synthetic_replay",
            Self::ProviderReplay => "provider_replay",
            Self::ConfiguredLive => "configured_live",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Self::ConfiguredLive)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CalibrationDescriptor {
    pub epoch: Option<String>,
    pub source: Option<String>,
    pub updated_unix: Option<u64>,
    pub ttl_seconds: Option<u64>,
}

impl CalibrationDescriptor {
    pub fn validate(&self) -> Result<()> {
        if let Some(epoch) = &self.epoch {
            if epoch.is_empty() || epoch.len() > 128 || epoch.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("calibration epoch is invalid"));
            }
        }
        if let Some(source) = &self.source {
            if source.is_empty() || source.len() > 512 || source.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("calibration source is invalid"));
            }
        }
        if let Some(ttl) = self.ttl_seconds {
            if ttl == 0 || ttl > 86_400 * 3650 {
                return Err(RuntimeError::invalid(
                    "calibration ttl_seconds is outside a safe range",
                ));
            }
        }
        Ok(())
    }

    pub fn is_stale(&self, now_unix: u64) -> Option<bool> {
        let updated = self.updated_unix?;
        let ttl = self.ttl_seconds?;
        Some(now_unix.saturating_sub(updated) > ttl)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyDescriptor {
    pub max_concurrent_jobs: Option<u32>,
    pub max_queue_depth: Option<u32>,
}

/// Checked integer price breakdown in micro-USD. All components are explicit;
/// unknown or overflowing arithmetic returns `None`, never zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostQuote {
    pub activation_microusd: u64,
    pub billable_shots: u64,
    pub shot_granularity: u64,
    pub variable_microusd: u64,
    pub minimum_microusd: u64,
    pub total_microusd: u64,
    pub source: String,
    pub quoted_unix: Option<u64>,
}

/// Typed candidate-specific compile/quality features derived from the request
/// circuit and the capability snapshot. Unknown quality stays absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateFeatures {
    pub backend: String,
    pub method: BackendMethod,
    pub qubits: usize,
    pub depth: usize,
    pub gates: usize,
    pub two_qubit_gates: usize,
    pub measurements: usize,
    pub connectivity: Connectivity,
    pub requires_approximation: bool,
    pub terminal_measurements_only: bool,
    pub exact: bool,
    pub expected_abs_error: Option<f64>,
    pub upper_abs_error: Option<f64>,
    pub quality_confidence: Option<f64>,
    /// Declared numerical/roundoff tolerance, separate from sampling.
    #[serde(default)]
    pub numerical_error: Option<f64>,
    /// True only when a proven bound (not an empirical tolerance) supports the
    /// upper error. No current local/provider method makes this claim.
    #[serde(default)]
    pub hard_bound: bool,
    #[serde(default)]
    pub evidence_provenance: String,
    pub evidence_class: EvidenceClass,
    pub evidence_source: String,
    pub notes: Vec<String>,
}

/// Registry-facing profile: capability snapshot plus actual availability, price
/// quote, freshness, calibration metadata, location, concurrency and evidence
/// class. `available` and `stale` are observations at `observed_unix`; they are
/// not authorization or admission decisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendProfile {
    pub schema_version: u32,
    pub capabilities: BackendCapabilities,
    pub available: bool,
    pub availability_reason: String,
    pub stale: bool,
    pub snapshot_age_seconds: u64,
    pub snapshot_expires_unix: u64,
    pub snapshot_source: String,
    pub evidence_class: EvidenceClass,
    pub location: Option<String>,
    pub concurrency: ConcurrencyDescriptor,
    pub calibration: CalibrationDescriptor,
    pub calibration_stale: Option<bool>,
    pub max_memory_bytes: Option<u64>,
    pub price: Option<CostQuote>,
    pub price_fresh: Option<bool>,
    pub observed_unix: u64,
    pub cache_signature: Option<String>,
}

/// Cost metadata. `None` means unknown, never zero. Units are integer
/// micro-USD; no floating-point money is used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostDescriptor {
    /// Per-job activation/fixed fee.
    pub fixed_microusd: Option<u64>,
    pub per_shot_microusd: Option<u64>,
    /// Minimum billable total (activation + variable).
    #[serde(default)]
    pub minimum_microusd: Option<u64>,
    /// Shots are rounded up to this granularity for billing.
    #[serde(default)]
    pub shot_granularity: Option<u64>,
    pub source: String,
    pub quoted_unix: Option<u64>,
}

impl CostDescriptor {
    /// Checked integer quote. Returns `None` for unknown components,
    /// non-positive granularity or arithmetic overflow.
    pub fn quote(&self, shots: u64) -> Option<CostQuote> {
        let activation = self.fixed_microusd?;
        let per_shot = self.per_shot_microusd?;
        let granularity = self.shot_granularity.unwrap_or(1);
        if granularity == 0 {
            return None;
        }
        let billable_shots = shots
            .checked_add(granularity.checked_sub(1)?)?
            .checked_div(granularity)?
            .checked_mul(granularity)?;
        let variable = per_shot.checked_mul(billable_shots)?;
        let subtotal = activation.checked_add(variable)?;
        let minimum = self.minimum_microusd.unwrap_or(0);
        let total = subtotal.max(minimum);
        Some(CostQuote {
            activation_microusd: activation,
            billable_shots,
            shot_granularity: granularity,
            variable_microusd: variable,
            minimum_microusd: minimum,
            total_microusd: total,
            source: self.source.clone(),
            quoted_unix: self.quoted_unix,
        })
    }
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
    /// Where the snapshot came from (local build, measured probe, offline
    /// provider fixture, configured live metadata). Never implies live use.
    #[serde(default = "default_snapshot_source")]
    pub snapshot_source: String,
    #[serde(default)]
    pub evidence_class: EvidenceClass,
    #[serde(default)]
    pub calibration: CalibrationDescriptor,
    #[serde(default)]
    pub concurrency: ConcurrencyDescriptor,
    #[serde(default)]
    pub max_memory_bytes: Option<u64>,
    /// Configured device/endpoint identifier (for example local CPU, CUDA
    /// device index or provider device id). Not a live availability claim.
    #[serde(default)]
    pub device_id: Option<String>,
}

fn default_snapshot_source() -> String {
    "unspecified".to_string()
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
        if self.snapshot_source.is_empty()
            || self.snapshot_source.len() > 512
            || self.snapshot_source.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid("snapshot_source is invalid"));
        }
        self.calibration.validate()?;
        if let Some(granularity) = self.cost.shot_granularity {
            if granularity == 0 {
                return Err(RuntimeError::invalid(
                    "cost shot_granularity must be positive",
                ));
            }
        }
        if let Some(max_bytes) = self.max_memory_bytes {
            if max_bytes == 0 || max_bytes > 1 << 50 {
                return Err(RuntimeError::invalid(
                    "max_memory_bytes is outside a safe range",
                ));
            }
        }
        if let Some(device) = &self.device_id {
            if device.is_empty() || device.len() > 256 || device.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("device_id is invalid"));
            }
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
        self.cost
            .quote(shots)
            .map(|quote| MicroUsd(quote.total_microusd))
    }

    pub fn price_quote(&self, shots: u64) -> Option<CostQuote> {
        self.cost.quote(shots)
    }

    pub fn price_is_fresh(&self, now_unix: u64) -> Option<bool> {
        let quoted = self.cost.quoted_unix?;
        if now_unix < quoted {
            return Some(false);
        }
        Some(now_unix.saturating_sub(quoted) <= self.snapshot_ttl_seconds)
    }

    /// Candidate-specific compile/quality features. Exact local state-vector and
    /// Clifford paths report zero numerical error; approximate/bridged methods
    /// report unknown quality instead of inventing fidelity.
    pub fn candidate_features(&self, analysis: &crate::analyze::Analysis) -> CandidateFeatures {
        let method = self
            .methods
            .first()
            .copied()
            .unwrap_or(BackendMethod::ReferenceStateVector);
        let (exact, expected, upper, confidence, numerical, notes) = match method {
            BackendMethod::ReferenceStateVector | BackendMethod::OptimizedStateVector => (
                true,
                Some(1e-12),
                Some(1e-12),
                Some(0.95),
                Some(1e-12),
                vec![
                    "exact local state-vector algorithm; declared f64 numerical tolerance".to_string(),
                    "the numerical tolerance is not a proven hard upper bound".to_string(),
                ],
            ),
            BackendMethod::Stabilizer => (
                true,
                Some(1e-15),
                Some(1e-15),
                Some(0.95),
                Some(1e-15),
                vec![
                    "exact Clifford stabilizer sampling for eligible circuits".to_string(),
                    "declared numerical tolerance only; not a proven bound".to_string(),
                ],
            ),
            BackendMethod::CudaStateVector => (
                true,
                Some(1e-12),
                Some(1e-11),
                Some(0.95),
                Some(1e-11),
                vec![
                    "measured local GPU f64 parity; declared finite-precision tolerance".to_string(),
                    "not a hardware fidelity claim".to_string(),
                ],
            ),
            BackendMethod::AerMps => (
                false,
                None,
                None,
                None,
                None,
                vec![
                    "approximate MPS path; truncation error depends on explicit options".to_string(),
                    "requires allow_approximation opt-in".to_string(),
                ],
            ),
            BackendMethod::AerStateVector => (
                true,
                Some(1e-12),
                Some(1e-11),
                Some(0.95),
                Some(1e-11),
                vec![
                    "pinned Qiskit Aer statevector method; declared f64 numerical tolerance".to_string(),
                    "local simulator; not a hardware fidelity claim".to_string(),
                ],
            ),
            BackendMethod::CudaqStateVector => (
                true,
                Some(1e-12),
                Some(1e-11),
                Some(0.95),
                Some(1e-11),
                vec![
                    "optional CUDA-Q local target through an isolated WSL2/Linux bridge; fp64 option".to_string(),
                    "local simulator; not a hardware-QPU or provider fidelity claim".to_string(),
                ],
            ),
            BackendMethod::AerNoise => (
                false,
                None,
                None,
                None,
                None,
                vec![
                    "explicit simulated noise model; not calibrated hardware and not a bias bound"
                        .to_string(),
                ],
            ),
            BackendMethod::ProviderStateVector => (
                false,
                None,
                None,
                None,
                None,
                vec![
                    "provider device quality requires live calibration; fixture metadata is not live"
                        .to_string(),
                ],
            ),
            BackendMethod::MockStateVector => (
                false,
                None,
                None,
                None,
                None,
                vec!["mock/fixture result is not a physical measurement".to_string()],
            ),
        };
        CandidateFeatures {
            backend: self.id.clone(),
            method,
            qubits: analysis.qubits,
            depth: analysis.depth,
            gates: analysis.gates,
            two_qubit_gates: analysis.two_qubit_gates,
            measurements: analysis.measurements,
            connectivity: self.connectivity,
            requires_approximation: matches!(
                method,
                BackendMethod::AerMps | BackendMethod::AerNoise
            ),
            terminal_measurements_only: !self.supports_mid_circuit,
            exact,
            expected_abs_error: expected,
            upper_abs_error: upper,
            quality_confidence: confidence,
            numerical_error: numerical,
            hard_bound: false,
            evidence_provenance: "declared numerical tolerance, not a proven hard bound"
                .to_string(),
            evidence_class: self.evidence_class,
            evidence_source: self.snapshot_source.clone(),
            notes,
        }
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
                minimum_microusd: Some(0),
                shot_granularity: Some(1),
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
            snapshot_source: "local_runtime_build".to_string(),
            evidence_class: EvidenceClass::MeasuredLocal,
            calibration: CalibrationDescriptor {
                epoch: Some(qrt_core::COMPILER_VERSION.to_string()),
                source: Some("local deterministic engine build".to_string()),
                updated_unix: Some(snapshot_unix),
                ttl_seconds: Some(86_400),
            },
            concurrency: ConcurrencyDescriptor {
                max_concurrent_jobs: None,
                max_queue_depth: None,
            },
            max_memory_bytes: Some(limits.max_state_bytes),
            device_id: Some("local-cpu".to_string()),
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
                minimum_microusd: Some(0),
                shot_granularity: Some(1),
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
            snapshot_source: "local_runtime_build".to_string(),
            evidence_class: EvidenceClass::MeasuredLocal,
            calibration: CalibrationDescriptor {
                epoch: Some(qrt_core::COMPILER_VERSION.to_string()),
                source: Some("local deterministic engine build".to_string()),
                updated_unix: Some(snapshot_unix),
                ttl_seconds: Some(86_400),
            },
            concurrency: ConcurrencyDescriptor {
                max_concurrent_jobs: None,
                max_queue_depth: None,
            },
            max_memory_bytes: None,
            device_id: Some("local-stabilizer".to_string()),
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
                minimum_microusd: Some(1000),
                shot_granularity: Some(1),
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
            snapshot_source: "mock_fixture".to_string(),
            evidence_class: EvidenceClass::SyntheticReplay,
            calibration: CalibrationDescriptor::default(),
            concurrency: ConcurrencyDescriptor::default(),
            max_memory_bytes: None,
            device_id: Some("mock-fixture".to_string()),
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
    use qrt_core::Circuit;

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
    fn price_arithmetic_uses_activation_granularity_and_minimum() {
        let mut caps = BackendCapabilities::mock_with_id("fixture-price", 100, 7, 0.0, 8, 10_000);
        caps.cost.fixed_microusd = Some(1000);
        caps.cost.per_shot_microusd = Some(3);
        caps.cost.minimum_microusd = Some(2000);
        caps.cost.shot_granularity = Some(100);
        let quote = caps.price_quote(101).unwrap();
        assert_eq!(quote.billable_shots, 200);
        assert_eq!(quote.variable_microusd, 600);
        assert_eq!(quote.total_microusd, 2000);
        let quote = caps.price_quote(1000).unwrap();
        assert_eq!(quote.billable_shots, 1000);
        assert_eq!(quote.total_microusd, 1000 + 3000);
        caps.cost.per_shot_microusd = Some(u64::MAX);
        assert!(caps.price_quote(2).is_none());
        caps.cost.per_shot_microusd = None;
        assert!(caps.price_quote(1).is_none());
    }

    #[test]
    fn price_freshness_is_explicit_and_rejects_clock_skew() {
        let mut caps = BackendCapabilities::local_statevector(1_000, &Limits::default(), true);
        caps.snapshot_ttl_seconds = 60;
        assert_eq!(caps.price_is_fresh(1_030), Some(true));
        assert_eq!(caps.price_is_fresh(1_061), Some(false));
        assert_eq!(caps.price_is_fresh(999), Some(false));
        caps.cost.quoted_unix = None;
        assert_eq!(caps.price_is_fresh(1_030), None);
    }

    #[test]
    fn candidate_features_are_method_specific_and_do_not_invent_quality() {
        let limits = Limits::default();
        let mut circuit = Circuit::new(4, 4);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.add_gate(Gate::Cx, &[1, 2]).unwrap();
        circuit.add_gate(Gate::T, &[2]).unwrap();
        circuit.measure_all().unwrap();
        let analysis = crate::analyze::analyze(&circuit, &limits).unwrap();
        let statevector = BackendCapabilities::local_statevector(100, &limits, true);
        let features = statevector.candidate_features(&analysis);
        assert!(features.exact);
        assert_eq!(features.upper_abs_error, Some(1e-12));
        assert_eq!(features.numerical_error, Some(1e-12));
        assert!(!features.hard_bound);
        assert_eq!(features.method, BackendMethod::OptimizedStateVector);
        let mut noise = BackendCapabilities::mock_with_id("noise", 100, 0, 0.0, 8, 1000);
        noise.methods = vec![BackendMethod::AerNoise];
        let features = noise.candidate_features(&analysis);
        assert!(!features.exact);
        assert!(features.upper_abs_error.is_none());
        assert!(features.requires_approximation);
    }

    #[test]
    fn calibration_descriptor_ttl_and_unknown_are_explicit() {
        let descriptor = CalibrationDescriptor {
            epoch: Some("epoch-a".to_string()),
            source: Some("test".to_string()),
            updated_unix: Some(100),
            ttl_seconds: Some(10),
        };
        assert_eq!(descriptor.is_stale(105), Some(false));
        assert_eq!(descriptor.is_stale(111), Some(true));
        assert_eq!(CalibrationDescriptor::default().is_stale(100), None);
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
