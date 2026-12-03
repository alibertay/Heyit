//! Typed execution policy, desired result and request contracts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qrt_core::{Circuit, Limits, PauliSum, Result, RuntimeError};

pub const POLICY_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionModePolicy {
    #[default]
    Simulation,
    Hardware,
    Either,
}

/// Versioned objective axis. `BALANCED` is the default; `MinTime` remains a
/// wire-compatible legacy alias with the same selection semantics as
/// `MaxPerformance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanObjective {
    #[default]
    Balanced,
    #[serde(alias = "max-performance")]
    MaxPerformance,
    #[serde(alias = "min-cost")]
    MinCost,
    #[serde(alias = "max-accuracy")]
    MaxAccuracy,
    Custom,
    /// Legacy alias retained for existing clients and policy files.
    #[serde(alias = "min-time", alias = "time")]
    MinTime,
}

impl PlanObjective {
    pub fn parse(text: &str) -> Result<Self> {
        let normalized = text.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "balanced" | "balance" => Ok(Self::Balanced),
            "max_performance" | "performance" => Ok(Self::MaxPerformance),
            "min_cost" | "cost" => Ok(Self::MinCost),
            "max_accuracy" | "accuracy" => Ok(Self::MaxAccuracy),
            "custom" => Ok(Self::Custom),
            "min_time" | "time" => Ok(Self::MinTime),
            other => Err(RuntimeError::invalid(format!(
                "unknown objective '{other}'; expected balanced, max-performance, min-cost, max-accuracy, custom, min-time or min-cost"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::MaxPerformance => "max_performance",
            Self::MinCost => "min_cost",
            Self::MaxAccuracy => "max_accuracy",
            Self::Custom => "custom",
            Self::MinTime => "min_time",
        }
    }

    pub fn is_legacy(self) -> bool {
        matches!(self, Self::MinTime)
    }

    pub fn uses_time(self) -> bool {
        matches!(
            self,
            Self::Balanced | Self::MaxPerformance | Self::MinTime | Self::Custom
        )
    }

    pub fn uses_cost(self) -> bool {
        matches!(self, Self::Balanced | Self::MinCost | Self::Custom)
    }

    pub fn uses_quality(self) -> bool {
        matches!(self, Self::Balanced | Self::MaxAccuracy | Self::Custom)
    }
}

/// Deterministic, normalized objective weights. Values are finite and
/// nonnegative; at least one must be positive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectiveWeights {
    pub cost: f64,
    pub time: f64,
    pub quality: f64,
}

impl Default for ObjectiveWeights {
    fn default() -> Self {
        Self {
            cost: 1.0,
            time: 1.0,
            quality: 1.0,
        }
    }
}

impl ObjectiveWeights {
    pub fn new(cost: f64, time: f64, quality: f64) -> Result<Self> {
        let weights = Self {
            cost,
            time,
            quality,
        };
        weights.validate()?;
        Ok(weights)
    }

    pub fn validate(&self) -> Result<()> {
        let values = [self.cost, self.time, self.quality];
        if values
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err(RuntimeError::invalid(
                "objective weights must be finite and nonnegative",
            ));
        }
        if values.iter().all(|value| *value == 0.0) {
            return Err(RuntimeError::invalid(
                "objective weights must not all be zero",
            ));
        }
        Ok(())
    }

    pub fn sum(&self) -> f64 {
        self.cost + self.time + self.quality
    }

    /// Normalize to a unit sum. A neutral dimension stays 0.0 and does not
    /// fabricate a preference.
    pub fn normalized(&self) -> Result<Self> {
        self.validate()?;
        let sum = self.sum();
        if !sum.is_finite() || sum <= 0.0 {
            return Err(RuntimeError::invalid(
                "objective weights cannot be normalized",
            ));
        }
        Ok(Self {
            cost: self.cost / sum,
            time: self.time / sum,
            quality: self.quality / sum,
        })
    }
}

/// Allocation axis. Only `SINGLE` is executable by the HR17 single-backend
/// router; the remaining typed policies are carried through the public schema
/// and rejected with a typed unsupported error until the split/aggregation
/// tasks are implemented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AllocationPolicy {
    #[default]
    Single,
    Split,
    #[serde(alias = "noise-aware-split")]
    NoiseAwareSplit,
    #[serde(alias = "redundant-validation")]
    RedundantValidation,
    Adaptive,
    Hybrid,
    Failover,
}

impl AllocationPolicy {
    pub fn parse(text: &str) -> Result<Self> {
        let normalized = text.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "single" => Ok(Self::Single),
            "split" => Ok(Self::Split),
            "noise_aware_split" => Ok(Self::NoiseAwareSplit),
            "redundant_validation" => Ok(Self::RedundantValidation),
            "adaptive" => Ok(Self::Adaptive),
            "hybrid" => Ok(Self::Hybrid),
            "failover" => Ok(Self::Failover),
            other => Err(RuntimeError::invalid(format!(
                "unknown allocation '{other}'"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Split => "split",
            Self::NoiseAwareSplit => "noise_aware_split",
            Self::RedundantValidation => "redundant_validation",
            Self::Adaptive => "adaptive",
            Self::Hybrid => "hybrid",
            Self::Failover => "failover",
        }
    }

    pub fn is_single(self) -> bool {
        matches!(self, Self::Single)
    }
}

/// Scope axis. `LOCAL_ONLY` excludes provider/hardware candidates and
/// `QPU_ONLY` excludes local/mock/simulator candidates. Scope is a hard filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionScope {
    #[default]
    Any,
    #[serde(alias = "local-only")]
    LocalOnly,
    #[serde(alias = "qpu-only")]
    QpuOnly,
}

impl ExecutionScope {
    pub fn parse(text: &str) -> Result<Self> {
        let normalized = text.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "any" | "auto" => Ok(Self::Any),
            "local" | "local_only" => Ok(Self::LocalOnly),
            "qpu" | "qpu_only" | "hardware" => Ok(Self::QpuOnly),
            other => Err(RuntimeError::invalid(format!("unknown scope '{other}'"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::LocalOnly => "local_only",
            Self::QpuOnly => "qpu_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPolicy {
    /// Explicit schema version. Omitted legacy documents default to the
    /// current version and are normalized on validation.
    #[serde(default = "policy_schema_version")]
    pub schema_version: u32,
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
    /// Explicit policy opt-in for external local engines (Aer, CUDA-Q) and the
    /// local GPU worker when the planner legitimately prefers/requires them.
    /// Native local engines are always eligible. Without this flag those
    /// engines remain explicit-selection-only.
    #[serde(default)]
    pub allow_external_engines: bool,
    #[serde(default)]
    pub objective: PlanObjective,
    /// Custom objective weights. Required for `CUSTOM`, optional otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_weights: Option<ObjectiveWeights>,
    #[serde(default)]
    pub allocation: AllocationPolicy,
    #[serde(default)]
    pub scope: ExecutionScope,
    /// Optional hard absolute-error bound. Applied as a hard filter; candidates
    /// with unknown accuracy are rejected when this bound is required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_abs_error: Option<f64>,
    /// Optional minimum quality confidence required with the error bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_quality_confidence: Option<f64>,
}

fn policy_schema_version() -> u32 {
    POLICY_SCHEMA_VERSION
}

fn zero_cost() -> Option<u64> {
    Some(0)
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            schema_version: POLICY_SCHEMA_VERSION,
            mode: ExecutionModePolicy::Simulation,
            backend_allowlist: Vec::new(),
            max_wall_seconds: None,
            max_memory_bytes: None,
            max_shots: None,
            max_provider_cost_microusd: Some(0),
            allow_approximation: false,
            allow_external_engines: false,
            objective: PlanObjective::Balanced,
            custom_weights: None,
            allocation: AllocationPolicy::Single,
            scope: ExecutionScope::Any,
            max_abs_error: None,
            min_quality_confidence: None,
        }
    }
}

impl ExecutionPolicy {
    /// Effective weights for scoring. Legacy objectives map to deterministic
    /// one-hot or equal weights; custom weights are normalized here.
    pub fn normalized_weights(&self) -> Result<ObjectiveWeights> {
        match self.objective {
            PlanObjective::Balanced => ObjectiveWeights::default().normalized(),
            PlanObjective::MaxPerformance | PlanObjective::MinTime => {
                ObjectiveWeights::new(0.0, 1.0, 0.0)?.normalized()
            }
            PlanObjective::MinCost => ObjectiveWeights::new(1.0, 0.0, 0.0)?.normalized(),
            PlanObjective::MaxAccuracy => ObjectiveWeights::new(0.0, 0.0, 1.0)?.normalized(),
            PlanObjective::Custom => self
                .custom_weights
                .as_ref()
                .ok_or_else(|| RuntimeError::invalid("custom objective requires custom_weights"))?
                .normalized(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version == 0 || self.schema_version > POLICY_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported execution policy schema version {}",
                self.schema_version
            )));
        }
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
        if let Some(weights) = &self.custom_weights {
            weights.validate()?;
        }
        if matches!(self.objective, PlanObjective::Custom) && self.custom_weights.is_none() {
            return Err(RuntimeError::invalid(
                "custom objective requires custom_weights",
            ));
        }
        if let Some(error) = self.max_abs_error {
            if !error.is_finite() || error <= 0.0 {
                return Err(RuntimeError::invalid(
                    "max_abs_error must be finite and positive",
                ));
            }
        }
        if let Some(confidence) = self.min_quality_confidence {
            if !(0.0..1.0).contains(&confidence) {
                return Err(RuntimeError::invalid(
                    "min_quality_confidence must be in [0, 1)",
                ));
            }
        }
        match (self.scope, self.mode) {
            (ExecutionScope::LocalOnly, ExecutionModePolicy::Hardware) => {
                return Err(RuntimeError::invalid(
                    "local-only scope is incompatible with hardware mode",
                ))
            }
            (ExecutionScope::QpuOnly, ExecutionModePolicy::Simulation) => {
                return Err(RuntimeError::invalid(
                    "qpu-only scope is incompatible with simulation mode",
                ))
            }
            _ => {}
        }
        Ok(())
    }

    pub fn manual_selection(&self, request: &ExecutionRequest) -> bool {
        request.backend.id().is_some()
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

/// Typed hybrid stage input. A spec stage executes a complete bounded circuit
/// with its own parameter binding set; `depends_on` creates a barrier so a
/// stage cannot start before every prerequisite stage committed. There is no
/// arbitrary classical code surface here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridStageSpec {
    pub id: usize,
    #[serde(default)]
    pub depends_on: Vec<usize>,
    #[serde(default)]
    pub bindings: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shots: Option<u64>,
    #[serde(default)]
    pub label: String,
    /// Bounded typed classical operation. The execution-graph workflow path
    /// refuses arbitrary callbacks; supported VQE/QAOA optimizers are provided
    /// by the typed adaptive workflow module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classical: Option<ClassicalStageSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClassicalStageSpec {
    ParameterUpdate {
        parameter: String,
        source: String,
        scale: f64,
        offset: f64,
    },
    PauliExpectation {
        qubits: Vec<usize>,
    },
}

impl ClassicalStageSpec {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ParameterUpdate { .. } => "parameter_update",
            Self::PauliExpectation { .. } => "pauli_expectation",
        }
    }
}

/// Mode-specific graph policy. All fields are optional and default to the
/// documented versioned defaults, so existing request JSON remains readable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GraphOptions {
    /// Minimum number of distinct physical resource identities required by the
    /// automatic planner. `None` uses the mode default (two for split-like
    /// modes, one for SINGLE/ADAPTIVE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_distinct_targets: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_distinct_targets: Option<usize>,
    /// Explicit fixed mixture weights keyed by engine/backend id. Required for
    /// NOISE_AWARE_SPLIT; the normalized weights are stored in the plan.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mixture_weights: BTreeMap<String, f64>,
    /// Absolute observable tolerance for REDUNDANT_VALIDATION.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redundancy_tolerance: Option<f64>,
    /// Confidence for the redundant discrepancy interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redundancy_confidence: Option<f64>,
    /// Adaptive bounded-observable target half-width and confidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_epsilon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_min_shots: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_max_shots: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_max_batches: Option<usize>,
    /// Qubit indices used by the adaptive parity observable. Defaults to [0].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adaptive_parity_qubits: Vec<usize>,
    /// Ordered alternative backend ids for FAILOVER. When empty the planner
    /// derives a deterministic ordered list from eligible candidates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failover_alternatives: Vec<String>,
    /// Optional typed workflow stages for HYBRID. Empty means a bounded
    /// one-quantum-stage plus checkpoint DAG.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hybrid_stages: Vec<HybridStageSpec>,
    /// Bounded parallel dispatch slots for independent graph nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallelism: Option<usize>,
    /// Per-provider-child admission documents keyed by engine/backend id. Each
    /// provider child uses its own authorization and durable child job; there is
    /// no blanket provider-child rejection and no credential sharing.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_provider_admissions: BTreeMap<String, String>,
}

impl GraphOptions {
    pub fn validate(&self) -> Result<()> {
        if self.min_distinct_targets == Some(0) || self.max_distinct_targets == Some(0) {
            return Err(RuntimeError::invalid(
                "graph distinct-target bounds must be positive",
            ));
        }
        if let (Some(min), Some(max)) = (self.min_distinct_targets, self.max_distinct_targets) {
            if min > max {
                return Err(RuntimeError::invalid(
                    "graph min_distinct_targets exceeds max_distinct_targets",
                ));
            }
        }
        if self
            .max_distinct_targets
            .map(|value| value > 64)
            .unwrap_or(false)
        {
            return Err(RuntimeError::invalid(
                "graph max_distinct_targets is outside a safe range",
            ));
        }
        for (key, weight) in &self.mixture_weights {
            if key.is_empty() || key.len() > 128 || !weight.is_finite() || *weight < 0.0 {
                return Err(RuntimeError::invalid(
                    "mixture weights must name engines with finite nonnegative values",
                ));
            }
        }
        if !self.mixture_weights.is_empty() {
            let sum: f64 = self.mixture_weights.values().sum();
            if (sum - 1.0).abs() > 1e-9 {
                return Err(RuntimeError::invalid(format!(
                    "mixture weights sum to {sum}, expected 1"
                )));
            }
        }
        for value in [self.redundancy_tolerance, self.adaptive_epsilon]
            .into_iter()
            .flatten()
        {
            if !value.is_finite() || value <= 0.0 {
                return Err(RuntimeError::invalid(
                    "graph tolerance/epsilon must be finite and positive",
                ));
            }
        }
        for value in [self.redundancy_confidence, self.adaptive_confidence]
            .into_iter()
            .flatten()
        {
            if !(0.0..1.0).contains(&value) {
                return Err(RuntimeError::invalid(
                    "graph confidence must be strictly between 0 and 1",
                ));
            }
        }
        if let Some(batches) = self.adaptive_max_batches {
            if batches == 0 || batches > 4096 {
                return Err(RuntimeError::invalid(
                    "adaptive max_batches is outside a safe range",
                ));
            }
        }
        if let (Some(min), Some(max)) = (self.adaptive_min_shots, self.adaptive_max_shots) {
            if min == 0 || max == 0 || min > max {
                return Err(RuntimeError::invalid("adaptive shot bounds are invalid"));
            }
        }
        if let Some(parallelism) = self.max_parallelism {
            if parallelism == 0 || parallelism > 64 {
                return Err(RuntimeError::invalid(
                    "graph max_parallelism must be in 1..=64",
                ));
            }
        }
        for (engine, path) in &self.child_provider_admissions {
            if engine.is_empty() || path.is_empty() || path.len() > 1024 {
                return Err(RuntimeError::invalid(
                    "child provider admission entries must name an engine and path",
                ));
            }
        }
        let mut seen = BTreeMap::new();
        for stage in &self.hybrid_stages {
            if seen.insert(stage.id, ()).is_some() {
                return Err(RuntimeError::invalid("duplicate hybrid stage id"));
            }
            for (name, value) in &stage.bindings {
                if name.is_empty() || !value.is_finite() {
                    return Err(RuntimeError::invalid(
                        "hybrid stage bindings must be named and finite",
                    ));
                }
            }
            if stage.shots == Some(0) {
                return Err(RuntimeError::invalid("hybrid stage shots must be positive"));
            }
        }
        for stage in &self.hybrid_stages {
            let mut deps = BTreeMap::new();
            for dep in &stage.depends_on {
                if dep == &stage.id {
                    return Err(
                        RuntimeError::invalid("hybrid stage cannot depend on itself")
                            .with_detail("code", "SELF_STAGE_DEPENDENCY"),
                    );
                }
                if !seen.contains_key(dep) {
                    return Err(RuntimeError::invalid(format!(
                        "hybrid stage {} depends on missing stage {dep}",
                        stage.id
                    ))
                    .with_detail("code", "MISSING_STAGE_DEPENDENCY"));
                }
                if deps.insert(*dep, ()).is_some() {
                    return Err(RuntimeError::invalid("duplicate hybrid dependency")
                        .with_detail("code", "DUPLICATE_STAGE_DEPENDENCY"));
                }
            }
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
    #[serde(default)]
    pub graph: GraphOptions,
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
            graph: GraphOptions::default(),
            note: None,
        }
    }

    pub fn validate(&self, limits: &Limits) -> Result<()> {
        self.policy.validate()?;
        self.desired.validate(limits)?;
        self.graph.validate()?;
        if !matches!(self.policy.allocation, AllocationPolicy::Single)
            && matches!(self.desired, DesiredResult::StateVector)
        {
            return Err(RuntimeError::unsupported(
                "an exact state vector is one coherent object and cannot use a multi-node graph allocation",
            )
            .with_detail("code", "STATEEVECTOR_SPLIT_REJECTED"));
        }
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
            && (matches!(self.policy.mode, ExecutionModePolicy::Hardware)
                || matches!(self.policy.scope, ExecutionScope::QpuOnly))
        {
            return Err(RuntimeError::invalid(
                "state-vector results are local-only and cannot be requested in hardware/qpu-only scope",
            ));
        }
        for (key, value) in &self.backend_options {
            if key.is_empty()
                || key.len() > 64
                || !key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(RuntimeError::invalid("invalid backend option key"));
            }
            if value.len() > 1024 || value.contains('\0') || value.contains('\n') {
                return Err(RuntimeError::invalid(
                    "invalid backend option value; paths and identifiers must be single-line and bounded",
                ));
            }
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
        assert_eq!(policy.objective, PlanObjective::Balanced);
        assert_eq!(policy.allocation, AllocationPolicy::Single);
        assert_eq!(policy.scope, ExecutionScope::Any);
        assert_eq!(policy.schema_version, POLICY_SCHEMA_VERSION);
        assert!(policy.validate().is_ok());
    }

    #[test]
    fn legacy_objectives_and_schema_migrate() {
        let legacy: ExecutionPolicy = serde_json::from_str(
            r#"{"mode":"simulation","max_provider_cost_microusd":0,"objective":"min_time"}"#,
        )
        .unwrap();
        assert_eq!(legacy.objective, PlanObjective::MinTime);
        assert_eq!(legacy.schema_version, POLICY_SCHEMA_VERSION);
        legacy.validate().unwrap();
        let cost: ExecutionPolicy = serde_json::from_str(r#"{"objective":"min_cost"}"#).unwrap();
        assert_eq!(cost.objective, PlanObjective::MinCost);
        let old_schema = ExecutionPolicy {
            schema_version: 1,
            ..ExecutionPolicy::default()
        };
        old_schema.validate().unwrap();
        let future = ExecutionPolicy {
            schema_version: POLICY_SCHEMA_VERSION + 1,
            ..ExecutionPolicy::default()
        };
        assert_eq!(
            future.validate().unwrap_err().kind,
            qrt_core::ErrorKind::Unsupported
        );
    }

    #[test]
    fn custom_weights_validate_and_normalize_deterministically() {
        let weights = ObjectiveWeights::new(1.0, 2.0, 3.0).unwrap();
        let normalized = weights.normalized().unwrap();
        assert!((normalized.sum() - 1.0).abs() < 1e-12);
        assert!((normalized.cost - 1.0 / 6.0).abs() < 1e-12);
        let policy = ExecutionPolicy {
            objective: PlanObjective::Custom,
            custom_weights: Some(weights),
            ..ExecutionPolicy::default()
        };
        policy.validate().unwrap();
        let a = policy.normalized_weights().unwrap();
        let b = policy.normalized_weights().unwrap();
        assert_eq!(a, b);
        for bad in [
            ObjectiveWeights {
                cost: f64::NAN,
                time: 1.0,
                quality: 0.0,
            },
            ObjectiveWeights {
                cost: -1.0,
                time: 1.0,
                quality: 0.0,
            },
            ObjectiveWeights {
                cost: 0.0,
                time: 0.0,
                quality: 0.0,
            },
        ] {
            let mut invalid = policy.clone();
            invalid.custom_weights = Some(bad);
            assert!(invalid.validate().is_err());
        }
        let mut missing = policy.clone();
        missing.custom_weights = None;
        assert!(missing.validate().is_err());
        let infinite = ObjectiveWeights {
            time: f64::INFINITY,
            ..ObjectiveWeights::default()
        };
        assert!(infinite.normalized().is_err());
    }

    #[test]
    fn allocation_and_scope_parsing_is_typed() {
        assert_eq!(
            AllocationPolicy::parse("NOISE_AWARE_SPLIT").unwrap(),
            AllocationPolicy::NoiseAwareSplit
        );
        assert!(AllocationPolicy::parse("teleport").is_err());
        assert_eq!(
            ExecutionScope::parse("local-only").unwrap(),
            ExecutionScope::LocalOnly
        );
        assert_eq!(
            ExecutionScope::parse("qpu_only").unwrap(),
            ExecutionScope::QpuOnly
        );
        let mut hard_local = ExecutionPolicy {
            mode: ExecutionModePolicy::Hardware,
            scope: ExecutionScope::LocalOnly,
            ..ExecutionPolicy::default()
        };
        assert!(hard_local.validate().is_err());
        let mut qpu_sim = ExecutionPolicy {
            mode: ExecutionModePolicy::Simulation,
            scope: ExecutionScope::QpuOnly,
            ..ExecutionPolicy::default()
        };
        assert!(qpu_sim.validate().is_err());
        hard_local.mode = ExecutionModePolicy::Either;
        hard_local.validate().unwrap();
        qpu_sim.mode = ExecutionModePolicy::Hardware;
        qpu_sim.validate().unwrap();
    }

    #[test]
    fn quality_bounds_and_statevector_scope_are_validated() {
        let limits = Limits::default();
        let mut policy = ExecutionPolicy {
            max_abs_error: Some(-1.0),
            ..ExecutionPolicy::default()
        };
        assert!(policy.validate().is_err());
        policy.max_abs_error = Some(f64::NAN);
        assert!(policy.validate().is_err());
        policy.max_abs_error = Some(0.1);
        policy.min_quality_confidence = Some(1.0);
        assert!(policy.validate().is_err());
        let mut req = ExecutionRequest::new(DesiredResult::StateVector);
        req.policy.scope = ExecutionScope::QpuOnly;
        req.policy.mode = ExecutionModePolicy::Hardware;
        assert!(req.validate(&limits).is_err());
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
