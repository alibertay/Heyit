//! Integer, feasibility-first allocation across multiple backends.
//!
//! The solver works in whole shots. Activation fees are per provider job,
//! per-shot prices are checked integer micro-USD, and capacity/concurrency,
//! minimum/maximum shots, shot granularity, queue/makespan, deadline and global
//! cost reservation are hard constraints. Infeasible or unrepresentable totals
//! return typed errors; the solver never silently rounds a plan into feasibility.
//!
//! Small problems use deterministic exhaustive enumeration. Large problems use a
//! bounded deterministic greedy/local-search heuristic that always retains a
//! feasible incumbent and discloses optimality status. A noise-aware objective
//! consumes only separately declared bias/uncertainty values; it never treats a
//! synthetic fidelity number as truth.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use qrt_core::{Result, RuntimeError};

pub const ALLOCATION_SCHEMA_VERSION: u32 = 1;
pub const EXACT_ENUMERATION_NODE_LIMIT: u64 = 200_000;
pub const HEURISTIC_STEP_LIMIT: u64 = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "objective", rename_all = "snake_case", deny_unknown_fields)]
pub enum AllocationObjective {
    MinCost,
    /// Legacy explicit makespan objective. Kept separate from the user-facing
    /// MAX_PERFORMANCE objective rather than silently aliased.
    MinMakespan,
    MaxPerformance,
    MaxAccuracy,
    Balanced,
    Custom {
        weights: AllocationWeights,
    },
    /// Minimize sum_i w_i^2 (bias_i^2 + uncertainty_i^2 / n_i) using declared
    /// per-backend bias/uncertainty evidence.
    MinStatistical {
        target_weights: BTreeMap<String, f64>,
    },
    /// Minimize sum_i w_i^2 uncertainty_i^2 / n_i for a fixed mixture. Unlike
    /// `MinStatistical`, unknown systematic bias does not block allocation; it
    /// is still reported as unknown by aggregation.
    MinVariance {
        target_weights: BTreeMap<String, f64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationWeights {
    pub cost: f64,
    pub time: f64,
    pub quality: f64,
}

impl Default for AllocationWeights {
    fn default() -> Self {
        Self {
            cost: 0.35,
            time: 0.35,
            quality: 0.30,
        }
    }
}

impl AllocationWeights {
    pub fn new(cost: f64, time: f64, quality: f64) -> Result<Self> {
        let weights = Self {
            cost,
            time,
            quality,
        };
        weights.normalized()
    }

    pub fn normalized(&self) -> Result<Self> {
        for (label, value) in [
            ("cost", self.cost),
            ("time", self.time),
            ("quality", self.quality),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(RuntimeError::invalid(format!(
                    "allocation {label} weight must be finite and nonnegative"
                )));
            }
        }
        let sum = self.cost + self.time + self.quality;
        if !sum.is_finite() || sum <= 0.0 {
            return Err(RuntimeError::invalid(
                "allocation weights must contain at least one positive value",
            ));
        }
        Ok(Self {
            cost: self.cost / sum,
            time: self.time / sum,
            quality: self.quality / sum,
        })
    }
}

impl AllocationObjective {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MinCost => "min_cost",
            Self::MinMakespan => "min_makespan",
            Self::MaxPerformance => "max_performance",
            Self::MaxAccuracy => "max_accuracy",
            Self::Balanced => "balanced",
            Self::Custom { .. } => "custom",
            Self::MinStatistical { .. } => "min_statistical",
            Self::MinVariance { .. } => "min_variance",
        }
    }

    fn target_weights(&self) -> Option<&BTreeMap<String, f64>> {
        match self {
            Self::MinStatistical { target_weights } | Self::MinVariance { target_weights } => {
                Some(target_weights)
            }
            _ => None,
        }
    }

    fn is_variance_only(&self) -> bool {
        matches!(self, Self::MinVariance { .. })
    }

    fn weights(&self) -> Result<AllocationWeights> {
        match self {
            Self::Balanced
            | Self::MinCost
            | Self::MinMakespan
            | Self::MaxPerformance
            | Self::MaxAccuracy
            | Self::MinStatistical { .. }
            | Self::MinVariance { .. } => Ok(AllocationWeights::default()),
            Self::Custom { weights } => weights.normalized(),
        }
    }

    fn needs_time(&self) -> Result<bool> {
        Ok(match self {
            Self::MinMakespan | Self::MaxPerformance => true,
            Self::Balanced => self.weights()?.time > 0.0,
            Self::Custom { .. } => self.weights()?.time > 0.0,
            Self::MinCost
            | Self::MaxAccuracy
            | Self::MinStatistical { .. }
            | Self::MinVariance { .. } => false,
        })
    }

    fn needs_quality(&self) -> Result<bool> {
        Ok(match self {
            Self::MaxAccuracy => true,
            Self::Balanced => self.weights()?.quality > 0.0,
            Self::Custom { .. } => self.weights()?.quality > 0.0,
            _ => false,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationBackend {
    pub id: String,
    /// Physical resource identity. Engines/aliases sharing one resource must use
    /// the same key so cardinality is not inflated.
    #[serde(default)]
    pub resource_key: String,
    pub available: bool,
    #[serde(default = "zero")]
    pub activation_microusd: u64,
    #[serde(default = "zero")]
    pub per_shot_microusd: u64,
    #[serde(default = "zero")]
    pub minimum_microusd: u64,
    #[serde(default = "one")]
    pub shot_granularity: u64,
    #[serde(default = "one")]
    pub min_shots: u64,
    pub max_shots_per_job: u64,
    #[serde(default = "one_u32")]
    pub max_jobs: u32,
    #[serde(default = "one_u32")]
    pub concurrent_slots: u32,
    #[serde(default)]
    pub queue_seconds: f64,
    #[serde(default)]
    pub seconds_per_shot: f64,
    /// Explicit declared bias magnitude. `None` means unknown, never zero.
    #[serde(default)]
    pub bias_abs: Option<f64>,
    /// Explicit declared per-shot standard uncertainty. `None` means unknown.
    #[serde(default)]
    pub uncertainty_per_shot: Option<f64>,
    pub statistical_source: String,
    /// False means the quote is unknown/stale and cannot be reserved.
    pub price_fresh: bool,
    /// False means queue/latency is unknown and cannot satisfy a time objective.
    #[serde(default = "truth")]
    pub time_known: bool,
    /// Declared result-specific quality error/proxy. `None` means unknown and is
    /// never treated as perfect accuracy.
    #[serde(default)]
    pub quality_error: Option<f64>,
    #[serde(default)]
    pub quality_confidence: Option<f64>,
    #[serde(default)]
    pub quality_provenance: String,
    pub evidence_class: String,
}

fn zero() -> u64 {
    0
}

fn one() -> u64 {
    1
}

fn one_u32() -> u32 {
    1
}

fn one_usize() -> usize {
    1
}

fn truth() -> bool {
    true
}

impl AllocationBackend {
    /// Build allocation metadata from a capability snapshot. Unknown price or
    /// queue values stay unknown; no zero substitute is invented. Bias and
    /// statistical uncertainty are not inferred from capability metadata.
    pub fn from_capabilities(caps: &crate::capabilities::BackendCapabilities) -> Self {
        let price_known =
            caps.cost.fixed_microusd.is_some() && caps.cost.per_shot_microusd.is_some();
        let queue_known = caps.queue.known && caps.queue.estimate_seconds.is_some();
        let jobs = caps
            .concurrency
            .max_concurrent_jobs
            .unwrap_or(1)
            .clamp(1, 1024);
        let vendor = caps.vendor.clone().unwrap_or_else(|| "local".to_string());
        let device = caps.device_id.clone().unwrap_or_else(|| caps.id.clone());
        let region = caps.region.clone().unwrap_or_else(|| "local".to_string());
        Self {
            id: caps.id.clone(),
            resource_key: format!("{vendor}|{device}|{region}"),
            available: true,
            activation_microusd: caps.cost.fixed_microusd.unwrap_or(0),
            per_shot_microusd: caps.cost.per_shot_microusd.unwrap_or(0),
            minimum_microusd: caps.cost.minimum_microusd.unwrap_or(0),
            shot_granularity: caps.cost.shot_granularity.unwrap_or(1).max(1),
            min_shots: 1,
            max_shots_per_job: caps.max_shots,
            max_jobs: jobs,
            concurrent_slots: jobs,
            queue_seconds: caps.queue.estimate_seconds.unwrap_or(0.0),
            seconds_per_shot: 0.0,
            bias_abs: None,
            uncertainty_per_shot: None,
            statistical_source: format!(
                "capability metadata from {} (no bias model declared)",
                caps.snapshot_source
            ),
            price_fresh: price_known,
            time_known: queue_known,
            quality_error: None,
            quality_confidence: None,
            quality_provenance: "no result-specific quality evidence in capability metadata"
                .to_string(),
            evidence_class: caps.evidence_class.as_str().to_string(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self.id.len() > 128
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(RuntimeError::invalid("allocation backend id is invalid"));
        }
        if self.shot_granularity == 0 {
            return Err(RuntimeError::invalid(
                "allocation shot granularity must be positive",
            ));
        }
        if self.min_shots == 0 || self.max_shots_per_job == 0 {
            return Err(RuntimeError::invalid(
                "allocation min/max shots must be positive",
            ));
        }
        if self.min_shots > self.max_shots_per_job {
            return Err(RuntimeError::invalid(
                "allocation min_shots exceeds max_shots_per_job",
            ));
        }
        if self.max_jobs == 0 || self.concurrent_slots == 0 {
            return Err(RuntimeError::invalid(
                "allocation jobs and concurrency must be positive",
            ));
        }
        if !self.queue_seconds.is_finite() || self.queue_seconds < 0.0 {
            return Err(RuntimeError::invalid(
                "allocation queue time must be finite and nonnegative",
            ));
        }
        if !self.seconds_per_shot.is_finite() || self.seconds_per_shot < 0.0 {
            return Err(RuntimeError::invalid(
                "allocation seconds_per_shot must be finite and nonnegative",
            ));
        }
        if let Some(bias) = self.bias_abs {
            if !bias.is_finite() || bias < 0.0 {
                return Err(RuntimeError::invalid(
                    "allocation bias_abs must be finite and nonnegative",
                ));
            }
        }
        if let Some(uncertainty) = self.uncertainty_per_shot {
            if !uncertainty.is_finite() || uncertainty < 0.0 {
                return Err(RuntimeError::invalid(
                    "allocation uncertainty_per_shot must be finite and nonnegative",
                ));
            }
        }
        if self.statistical_source.is_empty()
            || self.statistical_source.len() > 256
            || self.statistical_source.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid(
                "allocation statistical source is invalid",
            ));
        }
        if self.resource_key.len() > 512 || self.resource_key.chars().any(char::is_control) {
            return Err(RuntimeError::invalid("allocation resource key is invalid"));
        }
        if let Some(error) = self.quality_error {
            if !error.is_finite() || error < 0.0 {
                return Err(RuntimeError::invalid(
                    "allocation quality_error must be finite and nonnegative",
                ));
            }
        }
        if let Some(confidence) = self.quality_confidence {
            if !confidence.is_finite() || !(0.0..1.0).contains(&confidence) {
                return Err(RuntimeError::invalid(
                    "allocation quality confidence must be in [0,1)",
                ));
            }
        }
        if self.quality_provenance.len() > 256
            || self.quality_provenance.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid(
                "allocation quality provenance is invalid",
            ));
        }
        if self.evidence_class.is_empty() {
            return Err(RuntimeError::invalid(
                "allocation evidence class must be documented",
            ));
        }
        Ok(())
    }

    pub fn jobs_for(&self, shots: u64) -> Result<u64> {
        let jobs = shots
            .checked_add(self.max_shots_per_job - 1)
            .ok_or_else(|| RuntimeError::invalid("allocation job count overflow"))?
            / self.max_shots_per_job;
        Ok(jobs.max(1))
    }

    pub fn quote(&self, shots: u64) -> Result<AllocationQuote> {
        self.validate()?;
        if shots == 0 {
            return Err(RuntimeError::invalid(
                "allocation quote requires positive shots",
            ));
        }
        if shots < self.min_shots {
            return Err(RuntimeError::budget(format!(
                "backend '{}' requires at least {} shots",
                self.id, self.min_shots
            )));
        }
        if shots % self.shot_granularity != 0 {
            return Err(RuntimeError::invalid(format!(
                "backend '{}' allocation {} is not a multiple of granularity {}",
                self.id, shots, self.shot_granularity
            ))
            .with_detail("code", "GRANULARITY")
            .with_detail("backend", self.id.clone()));
        }
        let jobs = self.jobs_for(shots)?;
        if jobs > self.max_jobs as u64 {
            return Err(RuntimeError::budget(format!(
                "backend '{}' requires {} jobs, maximum {}",
                self.id, jobs, self.max_jobs
            ))
            .with_detail("code", "CAPACITY"));
        }
        let billable_shots = shots
            .checked_add(self.shot_granularity - 1)
            .ok_or_else(|| RuntimeError::invalid("allocation billable shot overflow"))?
            / self.shot_granularity
            * self.shot_granularity;
        let activation = self
            .activation_microusd
            .checked_mul(jobs)
            .ok_or_else(|| RuntimeError::invalid("allocation activation overflow"))?;
        let variable = self
            .per_shot_microusd
            .checked_mul(billable_shots)
            .ok_or_else(|| RuntimeError::invalid("allocation per-shot overflow"))?;
        let minimum = self
            .minimum_microusd
            .checked_mul(jobs)
            .ok_or_else(|| RuntimeError::invalid("allocation minimum overflow"))?;
        let cost = activation
            .checked_add(variable)
            .ok_or_else(|| RuntimeError::invalid("allocation cost overflow"))?
            .max(minimum);
        let wave = jobs.div_ceil(self.concurrent_slots as u64);
        let seconds =
            self.queue_seconds + self.seconds_per_shot * shots as f64 * wave as f64 / jobs as f64;
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(RuntimeError::invalid(
                "allocation time estimate is not finite",
            ));
        }
        Ok(AllocationQuote {
            jobs,
            billable_shots,
            cost_microusd: cost,
            seconds,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationQuote {
    pub jobs: u64,
    pub billable_shots: u64,
    pub cost_microusd: u64,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationRequest {
    pub total_shots: u64,
    pub objective: AllocationObjective,
    pub allow_split: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_total_cost_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_jobs: Option<u32>,
    /// Minimum number of distinct physical resource keys. `>1` forbids a single
    /// target even when it is cheaper/faster.
    #[serde(default = "one_usize")]
    pub min_distinct_targets: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_distinct_targets: Option<usize>,
}

impl AllocationRequest {
    pub fn validate(&self) -> Result<()> {
        if self.total_shots == 0 {
            return Err(RuntimeError::invalid(
                "allocation total_shots must be positive",
            ));
        }
        if let Some(deadline) = self.deadline_seconds {
            if !deadline.is_finite() || deadline <= 0.0 {
                return Err(RuntimeError::invalid(
                    "allocation deadline must be finite and positive",
                ));
            }
        }
        if self.max_jobs == Some(0) {
            return Err(RuntimeError::invalid(
                "allocation max_jobs must be positive when present",
            ));
        }
        if self.min_distinct_targets == 0 || self.min_distinct_targets > 64 {
            return Err(RuntimeError::invalid(
                "allocation min_distinct_targets must be in 1..=64",
            ));
        }
        if let Some(max) = self.max_distinct_targets {
            if max == 0 || max > 64 {
                return Err(RuntimeError::invalid(
                    "allocation max_distinct_targets must be in 1..=64",
                ));
            }
            if max < self.min_distinct_targets {
                return Err(RuntimeError::invalid(
                    "allocation min_distinct_targets exceeds max_distinct_targets",
                ));
            }
        }
        self.objective.weights()?;
        if let Some(weights) = self.objective.target_weights() {
            if weights.is_empty() {
                return Err(RuntimeError::invalid(
                    "statistical allocation requires target weights",
                ));
            }
            let mut sum = 0.0f64;
            for (backend, weight) in weights {
                if backend.is_empty() || !weight.is_finite() || *weight < 0.0 {
                    return Err(RuntimeError::invalid(
                        "statistical target weights must name backends with finite nonnegative values",
                    ));
                }
                sum += *weight;
            }
            if (sum - 1.0).abs() > 1e-9 {
                return Err(RuntimeError::invalid(format!(
                    "statistical target weights sum to {sum}, expected 1"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimalityStatus {
    ProvenOptimal,
    HeuristicIncumbent,
    NodeLimitTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptimalityDisclosure {
    pub status: OptimalityStatus,
    pub nodes_explored: u64,
    pub node_limit: u64,
    pub elapsed_micros: u64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationSlice {
    pub backend: String,
    #[serde(default)]
    pub resource_key: String,
    pub shots: u64,
    pub jobs: u64,
    pub billable_shots: u64,
    pub cost_microusd: u64,
    pub seconds: f64,
    pub observed_share: f64,
    pub bias_abs: Option<f64>,
    pub uncertainty_per_shot: Option<f64>,
    pub statistical_source: String,
    pub evidence_class: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationBaseline {
    pub label: String,
    pub feasible: bool,
    pub reason: Option<String>,
    pub total_cost_microusd: Option<u64>,
    pub makespan_seconds: Option<f64>,
    pub allocations: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationSolution {
    pub schema_version: u32,
    pub objective: AllocationObjective,
    pub objective_semantics: String,
    pub total_shots: u64,
    pub allocations: Vec<AllocationSlice>,
    pub total_cost_microusd: u64,
    pub makespan_seconds: f64,
    pub objective_value: f64,
    pub distinct_targets: usize,
    pub distinct_resource_keys: Vec<String>,
    pub optimality: OptimalityDisclosure,
    pub best_single: AllocationBaseline,
    pub naive_equal_split: AllocationBaseline,
    pub assumptions: Vec<String>,
}

#[derive(Clone)]
struct Candidate {
    shots: Vec<u64>,
    cost: u64,
    makespan: f64,
    quality_error: Option<f64>,
    distinct_targets: usize,
    objective_value: f64,
}

struct Solver<'a> {
    request: &'a AllocationRequest,
    backends: &'a [AllocationBackend],
    weights: Option<&'a BTreeMap<String, f64>>,
    nodes: u64,
    node_limit: u64,
    best: Option<Candidate>,
    started: std::time::Instant,
    cost_min: f64,
    cost_max: f64,
    time_min: f64,
    time_max: f64,
    quality_min: f64,
    quality_max: f64,
}

impl<'a> Solver<'a> {
    fn new(
        request: &'a AllocationRequest,
        backends: &'a [AllocationBackend],
        node_limit: u64,
    ) -> Self {
        let mut cost_min = f64::INFINITY;
        let mut cost_max = f64::NEG_INFINITY;
        let mut time_min = f64::INFINITY;
        let mut time_max = f64::NEG_INFINITY;
        let mut quality_min = f64::INFINITY;
        let mut quality_max = f64::NEG_INFINITY;
        for backend in backends {
            if let Ok(quote) = backend.quote(request.total_shots) {
                cost_min = cost_min.min(quote.cost_microusd as f64);
                cost_max = cost_max.max(quote.cost_microusd as f64);
                if quote.seconds.is_finite() {
                    time_min = time_min.min(quote.seconds);
                    time_max = time_max.max(quote.seconds);
                }
            }
            if let Some(error) = backend.quality_error.filter(|value| value.is_finite()) {
                quality_min = quality_min.min(error);
                quality_max = quality_max.max(error);
            }
        }
        Self {
            request,
            backends,
            weights: request.objective.target_weights(),
            nodes: 0,
            node_limit,
            best: None,
            started: std::time::Instant::now(),
            cost_min,
            cost_max,
            time_min,
            time_max,
            quality_min,
            quality_max,
        }
    }

    fn backend_eligible(&self, backend: &AllocationBackend) -> std::result::Result<(), String> {
        if !backend.available {
            return Err("UNAVAILABLE".to_string());
        }
        if !backend.price_fresh {
            return Err("UNKNOWN_OR_STALE_COST".to_string());
        }
        if !backend.resource_key.is_empty() && backend.resource_key.len() > 512 {
            return Err("INVALID_RESOURCE_KEY".to_string());
        }
        if (self.request.objective.needs_time().unwrap_or(true)
            || self.request.deadline_seconds.is_some())
            && !backend.time_known
        {
            return Err("UNKNOWN_QUEUE_OR_LATENCY".to_string());
        }
        if self.request.objective.needs_quality().unwrap_or(true)
            && matches!(self.request.objective, AllocationObjective::MaxAccuracy)
            && backend.quality_error.is_none()
        {
            return Err("UNKNOWN_QUALITY".to_string());
        }
        if self.weights.is_some() {
            if backend.uncertainty_per_shot.is_none() {
                return Err("UNKNOWN_STATISTICAL_UNCERTAINTY".to_string());
            }
            if !self.request.objective.is_variance_only() && backend.bias_abs.is_none() {
                return Err("UNKNOWN_STATISTICAL_BIAS_OR_UNCERTAINTY".to_string());
            }
        }
        Ok(())
    }

    fn normalized(value: f64, min: f64, max: f64) -> f64 {
        if !value.is_finite() {
            1.0
        } else if max > min {
            ((value - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn objective_value(&self, cost: u64, makespan: f64, quality_error: Option<f64>) -> Result<f64> {
        let value = match &self.request.objective {
            AllocationObjective::MinCost => cost as f64,
            AllocationObjective::MinMakespan | AllocationObjective::MaxPerformance => makespan,
            AllocationObjective::MaxAccuracy => quality_error.unwrap_or(f64::INFINITY),
            AllocationObjective::Balanced | AllocationObjective::Custom { .. } => {
                let weights = self.request.objective.weights()?;
                let cost_component = Self::normalized(cost as f64, self.cost_min, self.cost_max);
                let time_component = Self::normalized(makespan, self.time_min, self.time_max);
                let quality_component = Self::normalized(
                    quality_error.unwrap_or(f64::INFINITY),
                    self.quality_min,
                    self.quality_max,
                );
                weights.cost * cost_component
                    + weights.time * time_component
                    + weights.quality * quality_component
            }
            AllocationObjective::MinStatistical { .. }
            | AllocationObjective::MinVariance { .. } => 0.0,
        };
        if !value.is_finite() {
            return Err(RuntimeError::internal(
                "allocation objective produced a non-finite value",
            ));
        }
        Ok(value)
    }

    fn evaluate(&self, shots: &[u64]) -> Result<Option<Candidate>> {
        let mut total: u64 = 0;
        let mut cost: u64 = 0;
        let mut makespan: f64 = 0.0;
        let mut statistical = 0.0f64;
        let mut used = 0usize;
        let mut resources = BTreeSet::new();
        let mut quality_known = true;
        let mut quality_error = 0.0f64;
        for (index, backend) in self.backends.iter().enumerate() {
            let allocation = shots[index];
            if allocation == 0 {
                continue;
            }
            if self.backend_eligible(backend).is_err() {
                return Ok(None);
            }
            total = total
                .checked_add(allocation)
                .ok_or_else(|| RuntimeError::invalid("allocation shot overflow"))?;
            let Ok(quote) = backend.quote(allocation) else {
                return Ok(None);
            };
            cost = cost
                .checked_add(quote.cost_microusd)
                .ok_or_else(|| RuntimeError::invalid("allocation cost overflow"))?;
            makespan = makespan.max(quote.seconds);
            resources.insert(if backend.resource_key.is_empty() {
                backend.id.clone()
            } else {
                backend.resource_key.clone()
            });
            match backend.quality_error {
                Some(error) => quality_error = quality_error.max(error),
                None => quality_known = false,
            }
            if let (Some(weights), Some(uncertainty)) = (self.weights, backend.uncertainty_per_shot)
            {
                let weight = weights.get(&backend.id).copied().unwrap_or(0.0);
                if weight > 0.0 {
                    let bias_term = if self.request.objective.is_variance_only() {
                        0.0
                    } else {
                        match backend.bias_abs {
                            Some(bias) => bias * bias,
                            None => return Ok(None),
                        }
                    };
                    statistical += weight
                        * weight
                        * (bias_term + uncertainty * uncertainty / allocation as f64);
                }
            }
            used += 1;
        }
        if total != self.request.total_shots {
            return Ok(None);
        }
        if used == 0 {
            return Ok(None);
        }
        if !self.request.allow_split && used > 1 {
            return Ok(None);
        }
        if resources.len() < self.request.min_distinct_targets {
            return Ok(None);
        }
        if let Some(max) = self.request.max_distinct_targets {
            if resources.len() > max {
                return Ok(None);
            }
        }
        let quality = if quality_known {
            Some(quality_error)
        } else {
            None
        };
        if let Some(cap) = self.request.max_total_cost_microusd {
            if cost > cap {
                return Ok(None);
            }
        }
        if let Some(deadline) = self.request.deadline_seconds {
            if makespan > deadline {
                return Ok(None);
            }
        }
        let total_jobs: u64 = self
            .backends
            .iter()
            .zip(shots.iter())
            .filter(|(_, allocation)| **allocation > 0)
            .map(|(backend, allocation)| backend.jobs_for(*allocation))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum();
        if let Some(cap) = self.request.max_jobs {
            if total_jobs > cap as u64 {
                return Ok(None);
            }
        }
        if let Some(weights) = self.weights {
            for (backend, weight) in weights {
                if *weight > 0.0 {
                    let index = self
                        .backends
                        .iter()
                        .position(|candidate| &candidate.id == backend);
                    match index {
                        Some(index) if shots[index] > 0 => {}
                        _ => return Ok(None),
                    }
                }
            }
        }
        let objective_value = if matches!(
            self.request.objective,
            AllocationObjective::MinStatistical { .. } | AllocationObjective::MinVariance { .. }
        ) {
            statistical
        } else {
            self.objective_value(cost, makespan, quality)?
        };
        Ok(Some(Candidate {
            shots: shots.to_vec(),
            cost,
            makespan,
            quality_error: quality,
            distinct_targets: resources.len(),
            objective_value,
        }))
    }

    fn better(&self, candidate: &Candidate) -> bool {
        match &self.best {
            None => true,
            Some(current) => {
                let value_order = candidate
                    .objective_value
                    .partial_cmp(&current.objective_value)
                    .unwrap_or(std::cmp::Ordering::Equal);
                match value_order {
                    std::cmp::Ordering::Less => true,
                    std::cmp::Ordering::Greater => false,
                    std::cmp::Ordering::Equal => {
                        candidate.cost < current.cost
                            || (candidate.cost == current.cost
                                && candidate.makespan < current.makespan)
                            || (candidate.cost == current.cost
                                && candidate.makespan == current.makespan
                                && candidate.quality_error.unwrap_or(f64::INFINITY)
                                    < current.quality_error.unwrap_or(f64::INFINITY))
                            || (candidate.cost == current.cost
                                && candidate.makespan == current.makespan
                                && candidate.quality_error == current.quality_error
                                && candidate.distinct_targets < current.distinct_targets)
                            || (candidate.cost == current.cost
                                && candidate.makespan == current.makespan
                                && candidate.quality_error == current.quality_error
                                && candidate.distinct_targets == current.distinct_targets
                                && candidate.shots < current.shots)
                    }
                }
            }
        }
    }

    fn consider(&mut self, shots: &[u64]) -> Result<()> {
        self.nodes = self.nodes.saturating_add(1);
        if let Some(candidate) = self.evaluate(shots)? {
            if self.better(&candidate) {
                self.best = Some(candidate);
            }
        }
        Ok(())
    }

    fn exhaustive(&mut self, index: usize, remaining: u64, shots: &mut Vec<u64>) -> Result<bool> {
        if self.nodes >= self.node_limit {
            return Ok(false);
        }
        if index == self.backends.len() {
            if remaining == 0 {
                self.consider(shots)?;
            }
            return Ok(true);
        }
        let backend = &self.backends[index];
        if self.backend_eligible(backend).is_err() {
            shots[index] = 0;
            return self.exhaustive(index + 1, remaining, shots);
        }
        let step = backend.shot_granularity;
        let max_units = remaining / step;
        let capacity = backend
            .max_shots_per_job
            .saturating_mul(backend.max_jobs as u64);
        let mut units = 0u64;
        loop {
            let allocation = units * step;
            if units > 0 {
                if allocation < backend.min_shots {
                    units += 1;
                    if units > max_units {
                        break;
                    }
                    continue;
                }
                if allocation > capacity {
                    break;
                }
            }
            shots[index] = allocation;
            if !self.exhaustive(index + 1, remaining - allocation, shots)? {
                shots[index] = 0;
                return Ok(false);
            }
            if units >= max_units {
                break;
            }
            units += 1;
        }
        shots[index] = 0;
        Ok(true)
    }

    fn greedy_seed(&self) -> Result<Option<Vec<u64>>> {
        let mut order: Vec<usize> = (0..self.backends.len()).collect();
        order.retain(|index| self.backend_eligible(&self.backends[*index]).is_ok());
        order.sort_by(|a, b| {
            let left = &self.backends[*a];
            let right = &self.backends[*b];
            let key = |backend: &AllocationBackend| match &self.request.objective {
                AllocationObjective::MinCost => {
                    backend.per_shot_microusd as f64
                        + backend.activation_microusd as f64 / self.request.total_shots as f64
                }
                AllocationObjective::MinMakespan | AllocationObjective::MaxPerformance => {
                    backend.seconds_per_shot
                }
                AllocationObjective::MaxAccuracy => backend.quality_error.unwrap_or(f64::INFINITY),
                AllocationObjective::Balanced | AllocationObjective::Custom { .. } => {
                    let weights = self.request.objective.weights().unwrap_or_default();
                    let cost = backend.per_shot_microusd as f64
                        + backend.activation_microusd as f64 / self.request.total_shots as f64;
                    weights.cost * cost
                        + weights.time * backend.seconds_per_shot
                        + weights.quality * backend.quality_error.unwrap_or(1.0)
                }
                AllocationObjective::MinStatistical { target_weights } => {
                    let weight = target_weights.get(&backend.id).copied().unwrap_or(0.0);
                    weight
                        * weight
                        * (backend.bias_abs.unwrap_or(f64::INFINITY).powi(2)
                            + backend
                                .uncertainty_per_shot
                                .unwrap_or(f64::INFINITY)
                                .powi(2)
                                / self.request.total_shots as f64)
                }
                AllocationObjective::MinVariance { target_weights } => {
                    let weight = target_weights.get(&backend.id).copied().unwrap_or(0.0);
                    weight
                        * weight
                        * backend
                            .uncertainty_per_shot
                            .unwrap_or(f64::INFINITY)
                            .powi(2)
                        / self.request.total_shots as f64
                }
            };
            key(left)
                .partial_cmp(&key(right))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.id.cmp(&right.id))
        });
        if order.is_empty() {
            return Ok(None);
        }
        let mut shots = vec![0u64; self.backends.len()];
        let mut remaining = self.request.total_shots;
        for (position, index) in order.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let backend = &self.backends[*index];
            let later_minimum = order[position + 1..]
                .iter()
                .map(|later| {
                    let backend = &self.backends[*later];
                    if self
                        .weights
                        .map(|weights| weights.get(&backend.id).copied().unwrap_or(0.0) > 0.0)
                        .unwrap_or(false)
                    {
                        backend.min_shots
                    } else {
                        0
                    }
                })
                .sum::<u64>();
            let max_take = remaining.saturating_sub(later_minimum);
            let capacity = backend
                .max_shots_per_job
                .saturating_mul(backend.max_jobs as u64)
                .min(max_take);
            let units = capacity / backend.shot_granularity;
            let take = units * backend.shot_granularity;
            if take >= backend.min_shots {
                shots[*index] = take;
                remaining -= take;
            }
        }
        if remaining != 0 {
            // Try to place the remainder on a backend whose granularity divides it.
            for (index, backend) in self.backends.iter().enumerate() {
                if self.backend_eligible(backend).is_err() {
                    continue;
                }
                let current = shots[index];
                let candidate = current.saturating_add(remaining);
                if candidate % backend.shot_granularity == 0
                    && candidate <= backend.max_shots_per_job * backend.max_jobs as u64
                    && backend.quote(candidate).is_ok()
                {
                    shots[index] = candidate;
                    remaining = 0;
                    break;
                }
            }
        }
        if remaining != 0 {
            return Ok(None);
        }
        Ok(Some(shots))
    }

    fn cardinality_seed(&self) -> Result<Option<Vec<u64>>> {
        let minimum = self.request.min_distinct_targets;
        if minimum <= 1 {
            return Ok(None);
        }
        let mut order: Vec<usize> = (0..self.backends.len()).collect();
        order.retain(|index| self.backend_eligible(&self.backends[*index]).is_ok());
        if order.len() < minimum {
            return Ok(None);
        }
        order.sort_by(|a, b| {
            let left = &self.backends[*a];
            let right = &self.backends[*b];
            let key = |backend: &AllocationBackend| match &self.request.objective {
                AllocationObjective::MinCost => backend.per_shot_microusd as f64,
                AllocationObjective::MinMakespan | AllocationObjective::MaxPerformance => {
                    backend.seconds_per_shot
                }
                AllocationObjective::MaxAccuracy => backend.quality_error.unwrap_or(f64::INFINITY),
                _ => backend.per_shot_microusd as f64 + backend.seconds_per_shot,
            };
            key(left)
                .partial_cmp(&key(right))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.id.cmp(&right.id))
        });
        let mut shots = vec![0u64; self.backends.len()];
        let mut assigned = 0u64;
        for index in order.iter().take(minimum) {
            let backend = &self.backends[*index];
            let granularity = backend.shot_granularity.max(1);
            let base = backend.min_shots.div_ceil(granularity) * granularity;
            let capacity = backend
                .max_shots_per_job
                .saturating_mul(backend.max_jobs as u64);
            if base == 0 || base > capacity {
                return Ok(None);
            }
            shots[*index] = base;
            assigned = assigned.saturating_add(base);
        }
        if assigned > self.request.total_shots {
            return Ok(None);
        }
        let mut remaining = self.request.total_shots - assigned;
        for index in &order {
            if remaining == 0 {
                break;
            }
            let backend = &self.backends[*index];
            let granularity = backend.shot_granularity.max(1);
            let capacity = backend
                .max_shots_per_job
                .saturating_mul(backend.max_jobs as u64);
            let available = capacity.saturating_sub(shots[*index]);
            let mut add = remaining.min(available);
            add -= add % granularity;
            if add > 0 {
                shots[*index] += add;
                remaining -= add;
            }
        }
        if remaining != 0 {
            return Ok(None);
        }
        Ok(Some(shots))
    }

    fn local_improve(&mut self, mut shots: Vec<u64>) -> Result<Vec<u64>> {
        self.consider(&shots)?;
        let mut steps = 0u64;
        loop {
            if steps >= HEURISTIC_STEP_LIMIT {
                break;
            }
            steps += 1;
            let mut best_move: Option<(usize, usize, u64, Candidate)> = None;
            for source in 0..self.backends.len() {
                if shots[source] == 0 {
                    continue;
                }
                for destination in 0..self.backends.len() {
                    if source == destination
                        || self.backend_eligible(&self.backends[destination]).is_err()
                    {
                        continue;
                    }
                    let step = lcm(
                        self.backends[source].shot_granularity,
                        self.backends[destination].shot_granularity,
                    );
                    if step == 0 || step > shots[source] {
                        continue;
                    }
                    let mut candidate_shots = shots.clone();
                    candidate_shots[source] -= step;
                    candidate_shots[destination] =
                        candidate_shots[destination].saturating_add(step);
                    let Some(candidate) = self.evaluate(&candidate_shots)? else {
                        continue;
                    };
                    let improves = match &self.best {
                        Some(current) => {
                            candidate.objective_value < current.objective_value
                                || (candidate.objective_value == current.objective_value
                                    && candidate.cost < current.cost)
                        }
                        None => true,
                    };
                    if improves
                        && best_move
                            .as_ref()
                            .map(|(_, _, _, best)| candidate.objective_value < best.objective_value)
                            .unwrap_or(true)
                    {
                        best_move = Some((source, destination, step, candidate));
                    }
                }
            }
            match best_move {
                Some((source, destination, step, candidate)) => {
                    shots[source] -= step;
                    shots[destination] += step;
                    self.best = Some(candidate);
                }
                None => break,
            }
        }
        Ok(shots)
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a
}

fn lcm(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 {
        return 0;
    }
    a.checked_div(gcd(a, b))
        .and_then(|value| value.checked_mul(b))
        .unwrap_or(0)
}

fn heuristic_pair_seeds(
    request: &AllocationRequest,
    backends: &[AllocationBackend],
) -> Vec<Vec<u64>> {
    let indices: Vec<usize> = (0..backends.len()).collect();
    let mut seeds = Vec::new();
    let mut push_seed = |combo: &[usize], shares: &[f64]| {
        let mut shots = vec![0u64; backends.len()];
        let mut assigned = 0u64;
        for (position, index) in combo.iter().enumerate() {
            let backend = &backends[*index];
            let target = (request.total_shots as f64 * shares[position]) as u64;
            let rounded = target / backend.shot_granularity * backend.shot_granularity;
            shots[*index] = rounded;
            assigned = assigned.saturating_add(rounded);
        }
        if assigned > request.total_shots {
            return;
        }
        let remainder = request.total_shots - assigned;
        for index in combo {
            let backend = &backends[*index];
            let candidate = shots[*index].saturating_add(remainder);
            if candidate % backend.shot_granularity == 0
                && candidate <= backend.max_shots_per_job * backend.max_jobs as u64
            {
                shots[*index] = candidate;
                if !seeds.contains(&shots) {
                    seeds.push(shots.clone());
                }
                return;
            }
        }
    };
    for a in 0..indices.len() {
        for b in a + 1..indices.len() {
            push_seed(&[indices[a], indices[b]], &[0.5, 0.5]);
            let left_speed = 1.0 / (backends[indices[a]].seconds_per_shot + 1e-9);
            let right_speed = 1.0 / (backends[indices[b]].seconds_per_shot + 1e-9);
            let sum = left_speed + right_speed;
            push_seed(
                &[indices[a], indices[b]],
                &[left_speed / sum, right_speed / sum],
            );
        }
    }
    if indices.len() <= 8 {
        for a in 0..indices.len() {
            for b in a + 1..indices.len() {
                for c in b + 1..indices.len() {
                    push_seed(&[indices[a], indices[b], indices[c]], &[1.0 / 3.0; 3]);
                }
            }
        }
    }
    seeds
}

fn baseline(
    label: &str,
    allocations: &BTreeMap<String, u64>,
    solution: Option<Candidate>,
) -> AllocationBaseline {
    AllocationBaseline {
        label: label.to_string(),
        feasible: solution.is_some(),
        reason: solution
            .is_none()
            .then(|| "no feasible exact allocation under the declared constraints".to_string()),
        total_cost_microusd: solution.as_ref().map(|candidate| candidate.cost),
        makespan_seconds: solution.as_ref().map(|candidate| candidate.makespan),
        allocations: allocations.clone(),
    }
}

fn best_single(
    request: &AllocationRequest,
    backends: &[AllocationBackend],
) -> Result<(AllocationBaseline, Option<Candidate>)> {
    let solver = Solver::new(request, backends, 1_000);
    let mut best: Option<Candidate> = None;
    let mut allocations = BTreeMap::new();
    for (index, backend) in backends.iter().enumerate() {
        if solver.backend_eligible(backend).is_err() {
            continue;
        }
        let mut shots = vec![0u64; backends.len()];
        shots[index] = request.total_shots;
        if let Some(candidate) = solver.evaluate(&shots)? {
            if best
                .as_ref()
                .map(|current| candidate.objective_value < current.objective_value)
                .unwrap_or(true)
            {
                allocations = BTreeMap::from([(backend.id.clone(), request.total_shots)]);
                best = Some(candidate);
            }
        }
    }
    Ok((baseline("best_single", &allocations, best.clone()), best))
}

fn naive_equal_split(
    request: &AllocationRequest,
    backends: &[AllocationBackend],
) -> Result<AllocationBaseline> {
    if backends.is_empty() {
        return Ok(baseline("naive_equal_split", &BTreeMap::new(), None));
    }
    let share = request.total_shots / backends.len() as u64;
    let mut allocations = BTreeMap::new();
    let mut shots = Vec::with_capacity(backends.len());
    for backend in backends {
        let rounded = if share == 0 {
            0
        } else {
            share / backend.shot_granularity * backend.shot_granularity
        };
        allocations.insert(backend.id.clone(), rounded);
        shots.push(rounded);
    }
    let solver = Solver::new(request, backends, 1_000);
    let candidate = solver.evaluate(&shots)?;
    Ok(baseline("naive_equal_split", &allocations, candidate))
}

fn objective_semantics(objective: &AllocationObjective) -> Result<String> {
    Ok(match objective {
        AllocationObjective::MinCost => {
            "minimize conservative integer marginal spend; tie-break time, quality, id".to_string()
        }
        AllocationObjective::MinMakespan => {
            "legacy minimize conservative end-to-end makespan; tie-break cost, quality, id"
                .to_string()
        }
        AllocationObjective::MaxPerformance => {
            "minimize conservative end-to-end time-to-qualified-result; tie-break quality, cost, id"
                .to_string()
        }
        AllocationObjective::MaxAccuracy => {
            "minimize the maximum declared quality error among executed targets; unknown quality is ineligible"
                .to_string()
        }
        AllocationObjective::Balanced => {
            "minimize normalized weighted cost/time/quality score with versioned balanced weights"
                .to_string()
        }
        AllocationObjective::Custom { weights } => format!(
            "minimize normalized custom weighted score cost={:.6} time={:.6} quality={:.6}",
            weights.cost, weights.time, weights.quality
        ),
        AllocationObjective::MinStatistical { .. } => {
            "minimize declared variance/bias composition with fixed target weights".to_string()
        }
        AllocationObjective::MinVariance { .. } => {
            "minimize declared sampling variance composition with fixed target weights; unknown bias is reported separately"
                .to_string()
        }
    })
}

/// Solve the integer allocation. Returns a feasible incumbent or a typed
/// infeasibility/unknown-cost error; never rounds a total into feasibility.
pub fn solve_allocation(
    request: &AllocationRequest,
    backends: &[AllocationBackend],
) -> Result<AllocationSolution> {
    request.validate()?;
    if backends.is_empty() {
        return Err(
            RuntimeError::backend_unavailable("no allocation backends are configured")
                .with_detail("code", "ALL_INFEASIBLE"),
        );
    }
    let mut ids = BTreeSet::new();
    for backend in backends {
        backend.validate()?;
        if !ids.insert(backend.id.clone()) {
            return Err(RuntimeError::invalid("duplicate allocation backend id"));
        }
    }
    if let Some(weights) = request.objective.target_weights() {
        for backend in weights.keys() {
            if backends.iter().all(|candidate| &candidate.id != backend) {
                return Err(RuntimeError::invalid(format!(
                    "statistical objective names unknown backend '{backend}'"
                )));
            }
        }
    }
    let (best_single_baseline, best_single_candidate) = best_single(request, backends)?;
    let naive_baseline = naive_equal_split(request, backends)?;

    let mut units: u128 = 1;
    for backend in backends {
        units = units.saturating_mul((request.total_shots / backend.shot_granularity) as u128 + 1);
    }
    let mut solver = Solver::new(
        request,
        backends,
        if units <= EXACT_ENUMERATION_NODE_LIMIT as u128 {
            EXACT_ENUMERATION_NODE_LIMIT
        } else {
            HEURISTIC_STEP_LIMIT
        },
    );
    let mut status = OptimalityStatus::ProvenOptimal;
    let mut note = "deterministic exhaustive enumeration over integer shot units".to_string();
    if units <= EXACT_ENUMERATION_NODE_LIMIT as u128 {
        let mut shots = vec![0u64; backends.len()];
        let completed = solver.exhaustive(0, request.total_shots, &mut shots)?;
        if !completed {
            status = OptimalityStatus::NodeLimitTimeout;
            note = "exhaustive enumeration reached the node limit; feasible incumbent retained"
                .to_string();
        }
    } else {
        status = OptimalityStatus::HeuristicIncumbent;
        note = format!(
            "problem space {units} exceeds deterministic enumeration limit; bounded greedy/local search used"
        );
        if let Some(candidate) = best_single_candidate {
            solver.best = Some(candidate);
        }
        if request.allow_split {
            if let Some(seed) = solver.cardinality_seed()? {
                let improved = solver.local_improve(seed)?;
                solver.consider(&improved)?;
            }
            if let Some(seed) = solver.greedy_seed()? {
                let improved = solver.local_improve(seed)?;
                solver.consider(&improved)?;
            }
            for seed in heuristic_pair_seeds(request, backends) {
                let improved = solver.local_improve(seed)?;
                solver.consider(&improved)?;
            }
        }
    }
    let Some(candidate) = solver.best.clone() else {
        let reasons: Vec<String> = backends
            .iter()
            .map(|backend| match solver.backend_eligible(backend) {
                Ok(()) => format!("{}: no feasible exact allocation", backend.id),
                Err(code) => format!("{}: {code}", backend.id),
            })
            .collect();
        return Err(RuntimeError::backend_unavailable(
            "no feasible split/single allocation satisfies all hard integer constraints",
        )
        .with_detail("code", "ALL_INFEASIBLE")
        .with_detail("reasons", reasons.join("; ")));
    };
    if solver.nodes >= solver.node_limit && status == OptimalityStatus::ProvenOptimal {
        status = OptimalityStatus::NodeLimitTimeout;
        note = "enumeration stopped at the node limit; feasible incumbent retained".to_string();
    }
    let mut allocations = Vec::new();
    for (index, backend) in backends.iter().enumerate() {
        let shots = candidate.shots[index];
        if shots == 0 {
            continue;
        }
        let quote = backend.quote(shots)?;
        allocations.push(AllocationSlice {
            backend: backend.id.clone(),
            resource_key: if backend.resource_key.is_empty() {
                backend.id.clone()
            } else {
                backend.resource_key.clone()
            },
            shots,
            jobs: quote.jobs,
            billable_shots: quote.billable_shots,
            cost_microusd: quote.cost_microusd,
            seconds: quote.seconds,
            observed_share: shots as f64 / request.total_shots as f64,
            bias_abs: backend.bias_abs,
            uncertainty_per_shot: backend.uncertainty_per_shot,
            statistical_source: backend.statistical_source.clone(),
            evidence_class: backend.evidence_class.clone(),
        });
    }
    let total_shots: u64 = allocations.iter().map(|slice| slice.shots).sum();
    if total_shots != request.total_shots {
        return Err(RuntimeError::internal(
            "internal allocation solver produced a non-conserving result",
        ));
    }
    let total_cost: u64 = allocations
        .iter()
        .try_fold(0u64, |total, slice| total.checked_add(slice.cost_microusd))
        .ok_or_else(|| RuntimeError::invalid("allocation cost sum overflow"))?;
    let makespan = allocations
        .iter()
        .map(|slice| slice.seconds)
        .fold(0.0f64, f64::max);
    let distinct_resource_keys = allocations
        .iter()
        .map(|slice| slice.resource_key.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let elapsed_micros = u64::try_from(solver.started.elapsed().as_micros()).unwrap_or(u64::MAX);
    Ok(AllocationSolution {
        schema_version: ALLOCATION_SCHEMA_VERSION,
        objective: request.objective.clone(),
        objective_semantics: objective_semantics(&request.objective)?,
        total_shots,
        allocations,
        total_cost_microusd: total_cost,
        makespan_seconds: makespan,
        objective_value: candidate.objective_value,
        distinct_targets: distinct_resource_keys.len(),
        distinct_resource_keys,
        optimality: OptimalityDisclosure {
            status,
            nodes_explored: solver.nodes,
            node_limit: solver.node_limit,
            elapsed_micros,
            note,
        },
        best_single: best_single_baseline,
        naive_equal_split: naive_baseline,
        assumptions: vec![
            "integer shots only; totals must be exactly representable at each backend granularity"
                .to_string(),
            "activation/minimum fees are applied per provider job; capacity is max_shots_per_job * max_jobs"
                .to_string(),
            "unknown or stale cost cannot be reserved and is never treated as zero".to_string(),
            "statistical allocations use only declared bias/uncertainty evidence, not synthetic fidelity"
                .to_string(),
            "distinct-target cardinality counts physical resource keys, so engine aliases on one pool do not multiply slots"
                .to_string(),
            "quality values are declared result-specific evidence; unknown quality is never ranked as best accuracy"
                .to_string(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(
        id: &str,
        activation: u64,
        per_shot: u64,
        min: u64,
        max: u64,
        granularity: u64,
        seconds_per_shot: f64,
    ) -> AllocationBackend {
        AllocationBackend {
            id: id.to_string(),
            resource_key: id.to_string(),
            available: true,
            activation_microusd: activation,
            per_shot_microusd: per_shot,
            minimum_microusd: 0,
            shot_granularity: granularity,
            min_shots: min,
            max_shots_per_job: max,
            max_jobs: 10,
            concurrent_slots: 2,
            queue_seconds: 0.0,
            seconds_per_shot,
            bias_abs: Some(0.01),
            uncertainty_per_shot: Some(1.0),
            statistical_source: "declared test evidence".to_string(),
            price_fresh: true,
            time_known: true,
            quality_error: Some(0.01),
            quality_confidence: Some(0.95),
            quality_provenance: "declared test quality".to_string(),
            evidence_class: "synthetic_test_fixture".to_string(),
        }
    }

    fn request(objective: AllocationObjective, total: u64, allow_split: bool) -> AllocationRequest {
        AllocationRequest {
            total_shots: total,
            objective,
            allow_split,
            deadline_seconds: None,
            max_total_cost_microusd: None,
            max_jobs: None,
            min_distinct_targets: 1,
            max_distinct_targets: None,
        }
    }

    fn brute_force_objective(
        request: &AllocationRequest,
        backends: &[AllocationBackend],
    ) -> Option<f64> {
        let mut solver = Solver::new(request, backends, 10_000_000);
        let mut shots = vec![0u64; backends.len()];
        solver
            .exhaustive(0, request.total_shots, &mut shots)
            .unwrap();
        solver.best.map(|candidate| candidate.objective_value)
    }

    fn assert_feasible(solution: &AllocationSolution, request: &AllocationRequest) {
        assert_eq!(solution.total_shots, request.total_shots);
        assert_eq!(
            solution
                .allocations
                .iter()
                .map(|slice| slice.shots)
                .sum::<u64>(),
            request.total_shots
        );
        for slice in &solution.allocations {
            assert!(slice.shots > 0);
            assert!(slice.jobs >= 1);
        }
        if !request.allow_split {
            assert!(solution.allocations.len() <= 1);
        }
        if let Some(cap) = request.max_total_cost_microusd {
            assert!(solution.total_cost_microusd <= cap);
        }
        if let Some(deadline) = request.deadline_seconds {
            assert!(solution.makespan_seconds <= deadline);
        }
    }

    #[test]
    fn expensive_activation_makes_a_single_backend_better() {
        let backends = vec![
            backend("a", 0, 1, 1, 10_000, 1, 0.0001),
            backend("b", 0, 2, 1, 10_000, 1, 0.0001),
        ];
        let request = request(AllocationObjective::MinCost, 1000, true);
        let solution = solve_allocation(&request, &backends).unwrap();
        assert_eq!(solution.allocations.len(), 1);
        assert_eq!(solution.allocations[0].backend, "a");
        assert_eq!(solution.total_cost_microusd, 1000);

        let mut expensive = backends.clone();
        expensive[1].activation_microusd = 500;
        let solution = solve_allocation(&request, &expensive).unwrap();
        assert_eq!(solution.allocations.len(), 1);
        assert_eq!(solution.allocations[0].backend, "a");
    }

    #[test]
    fn tight_deadline_makes_a_split_useful() {
        let mut backends = vec![
            backend("slow-a", 0, 1, 100, 10_000, 100, 0.001),
            backend("slow-b", 0, 1, 100, 10_000, 100, 0.001),
        ];
        backends[0].concurrent_slots = 1;
        backends[1].concurrent_slots = 1;
        let mut request = request(AllocationObjective::MinMakespan, 10_000, true);
        request.deadline_seconds = Some(6.0);
        let solution = solve_allocation(&request, &backends).unwrap();
        assert_eq!(solution.allocations.len(), 2);
        assert!(solution.makespan_seconds <= 6.0);
        assert!(!solution.best_single.feasible);
        assert!(solution.best_single.makespan_seconds.is_none());
        assert!(solution.naive_equal_split.feasible);
    }

    #[test]
    fn capacity_granularity_and_deadline_are_hard_constraints() {
        let mut backends = vec![
            backend("a", 0, 1, 1000, 5000, 100, 0.001),
            backend("b", 0, 1, 1000, 5000, 100, 0.001),
        ];
        backends[0].max_jobs = 1;
        backends[1].max_jobs = 1;
        let mut request = request(AllocationObjective::MinMakespan, 9_000, true);
        request.deadline_seconds = Some(6.0);
        let solution = solve_allocation(&request, &backends).unwrap();
        assert_eq!(solution.allocations.len(), 2);
        for slice in &solution.allocations {
            assert!(slice.shots <= 5000);
            assert_eq!(slice.shots % 100, 0);
        }

        let mut impossible = request.clone();
        impossible.total_shots = 9_050;
        let error = solve_allocation(&impossible, &backends).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("ALL_INFEASIBLE")
        );
    }

    #[test]
    fn unknown_or_stale_cost_is_not_zero() {
        let mut backends = vec![backend("a", 100, 3, 1, 1000, 1, 0.001)];
        backends[0].price_fresh = false;
        let request = request(AllocationObjective::MinMakespan, 100, false);
        let error = solve_allocation(&request, &backends).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("ALL_INFEASIBLE")
        );
        assert!(error
            .details
            .get("reasons")
            .map(|reasons| reasons.contains("UNKNOWN_OR_STALE_COST"))
            .unwrap_or(false));
    }

    #[test]
    fn all_infeasible_and_single_only_are_typed() {
        let backends = vec![backend("a", 0, 1, 100, 100, 10, 0.001)];
        let request = request(AllocationObjective::MinCost, 50, true);
        let error = solve_allocation(&request, &backends).unwrap_err();
        assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("ALL_INFEASIBLE")
        );
        let mut single_only = request;
        single_only.total_shots = 100;
        single_only.allow_split = false;
        let solution = solve_allocation(&single_only, &backends).unwrap();
        assert_eq!(solution.allocations.len(), 1);
        assert_eq!(solution.naive_equal_split.allocations["a"], 100);
    }

    #[test]
    fn exhaustive_small_oracle_matches_brute_force() {
        for seed in 0..24u64 {
            let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut next = || {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                state >> 33
            };
            let total = 20 + next() % 180;
            let granularity = [1u64, 2, 5, 10][(next() % 4) as usize];
            let activation = [0u64, 10, 100][(next() % 3) as usize];
            let per_shot = 1 + next() % 4;
            let min = granularity * (1 + next() % 3);
            let max = granularity * (20 + next() % 20);
            let a = backend("a", activation, per_shot, min, max, granularity, 0.0001);
            let b = backend(
                "b",
                activation / 2,
                per_shot + next() % 3,
                min,
                max,
                granularity,
                0.0002,
            );
            let backends = vec![a, b];
            for objective in [
                AllocationObjective::MinCost,
                AllocationObjective::MinMakespan,
            ] {
                let request = request(objective, total, true);
                let expected = brute_force_objective(&request, &backends);
                let solution = solve_allocation(&request, &backends);
                match solution {
                    Ok(solution) => {
                        let expected = expected.expect("oracle must find a feasible allocation");
                        assert_feasible(&solution, &request);
                        assert_eq!(solution.optimality.status, OptimalityStatus::ProvenOptimal);
                        assert!((solution.objective_value - expected).abs() < 1e-9);
                    }
                    Err(error) => {
                        assert_eq!(
                            error.details.get("code").map(String::as_str),
                            Some("ALL_INFEASIBLE")
                        );
                        assert!(expected.is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn statistical_objective_requires_declared_bias_and_weights() {
        let backends = vec![
            backend("a", 0, 1, 1, 10_000, 1, 0.001),
            backend("b", 0, 1, 1, 10_000, 1, 0.001),
        ];
        let weights = BTreeMap::from([("a".to_string(), 0.5), ("b".to_string(), 0.5)]);
        let request = request(
            AllocationObjective::MinStatistical {
                target_weights: weights.clone(),
            },
            10_000,
            true,
        );
        let solution = solve_allocation(&request, &backends).unwrap();
        assert_eq!(solution.allocations.len(), 2);
        assert!(solution.objective_value.is_finite());

        let mut unknown = backends;
        unknown[0].bias_abs = None;
        let error = solve_allocation(&request, &unknown).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("ALL_INFEASIBLE")
        );
        let mut bad_weights = weights;
        bad_weights.insert("ghost".to_string(), 0.1);
        let mut invalid = request;
        invalid.objective = AllocationObjective::MinStatistical {
            target_weights: bad_weights,
        };
        assert!(solve_allocation(&invalid, &unknown).is_err());
    }

    #[test]
    fn large_feasible_case_has_feasible_incumbent_and_disclosure() {
        let backends = vec![
            backend("a", 1000, 1, 1000, 50_000, 1000, 0.00001),
            backend("b", 0, 3, 1000, 50_000, 1000, 0.00002),
            backend("c", 500, 2, 1000, 50_000, 1000, 0.00003),
        ];
        let request = request(AllocationObjective::MinMakespan, 100_000, true);
        let solution = solve_allocation(&request, &backends).unwrap();
        assert_feasible(&solution, &request);
        assert!(matches!(
            solution.optimality.status,
            OptimalityStatus::HeuristicIncumbent | OptimalityStatus::NodeLimitTimeout
        ));
        assert!(solution.optimality.nodes_explored > 0);
        assert!(!solution.optimality.note.is_empty());
        assert!(solution.optimality.elapsed_micros > 0);
    }
}
