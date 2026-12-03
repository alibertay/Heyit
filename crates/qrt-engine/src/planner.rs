//! Deterministic baseline planner with hard-constraint filtering first and
//! transparent heuristic scoring second. Planning is pure: it never submits a
//! job, reserves provider money or mutates a ledger.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use qrt_core::{
    hash_bytes, hash_circuit, BackendKind, Circuit, ErrorKind, ExecutionMode, Limits, MicroUsd,
    Result, RuntimeError,
};

use crate::backend::{BackendAvailabilitySnapshot, Registry};
use crate::capabilities::{BackendCapabilities, BackendMethod, CandidateFeatures, EvidenceClass};
use crate::compiler::{optimize, Compiled, COMPILER_VERSION};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{
    AllocationPolicy, ExecutionRequest, ExecutionScope, ObjectiveWeights, PlanObjective,
};
use crate::time::unix_to_rfc3339;

pub const PLAN_SCHEMA_VERSION: u32 = 2;
pub const PLANNER_CACHE_SCHEMA_VERSION: u32 = 1;
pub const SMART_ROUTER_VERSION: &str = "smart-router/1";
pub const SUPPORTED_PLAN_SCHEMA_VERSIONS: [u32; 2] = [1, 2];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CandidateQuality {
    pub exact: bool,
    pub expected_abs_error: Option<f64>,
    pub upper_abs_error: Option<f64>,
    pub confidence: Option<f64>,
    #[serde(default)]
    pub numerical_error: Option<f64>,
    #[serde(default)]
    pub hard_bound: bool,
    #[serde(default)]
    pub evidence_provenance: String,
    pub evidence_class: EvidenceClass,
    pub evidence_source: String,
    pub notes: Vec<String>,
}

impl CandidateQuality {
    pub fn known_upper(&self) -> Option<f64> {
        self.upper_abs_error.filter(|value| value.is_finite())
    }

    pub fn known_confidence(&self) -> Option<f64> {
        self.confidence
            .filter(|value| value.is_finite() && *value > 0.0 && *value < 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvaluation {
    pub backend: String,
    pub eligible: bool,
    pub method: Option<BackendMethod>,
    pub estimated_total_seconds: Option<f64>,
    pub estimated_cost_microusd: Option<u64>,
    pub rejection_reason: Option<String>,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub resource_fit: bool,
    #[serde(default)]
    pub quality: Option<CandidateQuality>,
    #[serde(default)]
    pub selection_score: Option<f64>,
    #[serde(default)]
    pub frontier: bool,
    #[serde(default)]
    pub dominated_by: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanReservation {
    pub memory_bytes: u64,
    pub wall_millis: u64,
    pub cost_microusd: u64,
    pub shots: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    pub schema_version: u32,
    pub input_hash: String,
    pub compiled_hash: String,
    pub request_fingerprint: String,
    pub backend: String,
    pub method: BackendMethod,
    pub mode: ExecutionMode,
    pub result_kind: String,
    pub seed: Option<u64>,
    pub compilation_steps: Vec<String>,
    pub resource: ResourceEstimate,
    pub reservation: PlanReservation,
    pub decision_reason: String,
    pub alternatives: Vec<CandidateEvaluation>,
    pub created_unix: u64,
    pub expires_unix: u64,
    pub snapshot_unix: u64,
    pub strategy: String,
    pub runtime_version: String,
    #[serde(default)]
    pub router_version: String,
    #[serde(default)]
    pub policy_schema_version: u32,
    #[serde(default)]
    pub policy_hash: String,
    #[serde(default)]
    pub objective: PlanObjective,
    #[serde(default)]
    pub allocation: AllocationPolicy,
    #[serde(default)]
    pub scope: ExecutionScope,
    #[serde(default)]
    pub manual_selection: bool,
    #[serde(default)]
    pub normalized_weights: Option<ObjectiveWeights>,
    #[serde(default)]
    pub baseline_backend: Option<String>,
    #[serde(default)]
    pub baseline_reason: Option<String>,
    #[serde(default)]
    pub frontier: Vec<String>,
    #[serde(default)]
    pub decision_trace: Vec<String>,
}

impl ExecutionPlan {
    pub fn hash(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        Ok(hash_bytes(&bytes))
    }

    pub fn is_expired(&self, now_unix: u64) -> bool {
        now_unix > self.expires_unix
    }

    pub fn mode_is_mock(&self) -> bool {
        matches!(self.mode, ExecutionMode::Mock)
    }

    pub fn estimated_total_seconds(&self) -> Option<f64> {
        self.resource
            .estimated_queue_seconds
            .map(|q| q + self.resource.estimated_cpu_seconds)
    }
}

/// Bounded deterministic planner cache. Only analyzed/compiled artifacts and
/// candidate evaluations are stored. Authorization, spend reservations, tenant
/// quotas and final admission never enter this cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCacheConfig {
    pub enabled: bool,
    pub max_entries: usize,
    pub max_bytes: usize,
    pub ttl_seconds: u64,
    /// Short freshness bound for backend availability probes. Capability
    /// snapshots are immutable; process/file availability is re-probed after
    /// this interval or when the registry changes. Execution revalidates the
    /// selected backend before dispatch even inside this window.
    pub availability_ttl_seconds: u64,
}

impl Default for PlannerCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: 128,
            max_bytes: 8 * 1024 * 1024,
            ttl_seconds: 300,
            availability_ttl_seconds: 1,
        }
    }
}

impl PlannerCacheConfig {
    pub fn validate(&self) -> Result<()> {
        if self.max_entries == 0 || self.max_entries > 100_000 {
            return Err(RuntimeError::invalid(
                "planner cache max_entries is outside a safe range",
            ));
        }
        if self.max_bytes == 0 || self.max_bytes > 1_073_741_824 {
            return Err(RuntimeError::invalid(
                "planner cache max_bytes is outside a safe range",
            ));
        }
        if self.ttl_seconds == 0 || self.ttl_seconds > 86_400 * 30 {
            return Err(RuntimeError::invalid(
                "planner cache ttl_seconds is outside a safe range",
            ));
        }
        if self.availability_ttl_seconds > 300 {
            return Err(RuntimeError::invalid(
                "planner availability cache ttl is outside a safe range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCacheStats {
    pub enabled: bool,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub expired_entries: u64,
    pub tamper_rejections: u64,
    pub entries: usize,
    pub bytes: usize,
    pub max_entries: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStageProfile {
    pub validate_nanos: u64,
    pub compile_nanos: u64,
    pub registry_probe_nanos: u64,
    pub cache_lookup_nanos: u64,
    pub candidate_evaluation_nanos: u64,
    pub selection_nanos: u64,
    pub assembly_and_hash_nanos: u64,
    pub total_nanos: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCounters {
    pub compilations: u64,
    pub circuit_hashes: u64,
    pub request_fingerprints: u64,
    pub plan_hashes: u64,
    pub availability_probes: u64,
    pub availability_cache_reuses: u64,
    pub backend_support_checks: u64,
    pub backend_estimates: u64,
    pub candidate_backends: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub alternatives: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanProfile {
    pub schema_version: u32,
    pub cache_hit: bool,
    pub cache_key: String,
    pub counters: PlanCounters,
    pub stages: PlanStageProfile,
    pub cache: PlannerCacheStats,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionContext {
    objective: PlanObjective,
    allocation: AllocationPolicy,
    scope: ExecutionScope,
    manual_selection: bool,
    policy_hash: String,
    normalized_weights: Option<ObjectiveWeights>,
    baseline_backend: Option<String>,
    baseline_reason: Option<String>,
    frontier: Vec<String>,
    decision_trace: Vec<String>,
    decision_reason: String,
    alternatives: Vec<CandidateEvaluation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedPlanCore {
    input_hash: String,
    compiled: Compiled,
    compiled_hash: String,
    selected_backend: String,
    selected_estimate: ResourceEstimate,
    selection: SelectionContext,
    snapshot_unix: u64,
    expires_unix: u64,
    integrity: String,
}

impl CachedPlanCore {
    fn compute_integrity(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.integrity.clear();
        Ok(hash_bytes(&serde_json::to_vec(&copy)?))
    }

    fn seal(mut self) -> Result<Self> {
        self.integrity = self.compute_integrity()?;
        Ok(self)
    }

    fn verify(&self) -> bool {
        self.compute_integrity()
            .map(|value| value == self.integrity)
            .unwrap_or(false)
    }

    fn size_bytes(&self) -> usize {
        serde_json::to_vec(self)
            .map(|bytes| bytes.len())
            .unwrap_or(usize::MAX)
    }
}

#[derive(Debug, Default)]
struct AvailabilityCache {
    fingerprint: String,
    captured_unix: u64,
    snapshots: Vec<BackendAvailabilitySnapshot>,
}

#[derive(Debug)]
struct PlanCache {
    config: PlannerCacheConfig,
    entries: BTreeMap<String, CachedPlanCore>,
    order: VecDeque<String>,
    bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
    expired_entries: u64,
    tamper_rejections: u64,
}

impl PlanCache {
    fn new(config: PlannerCacheConfig) -> Self {
        Self {
            config,
            entries: BTreeMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            expired_entries: 0,
            tamper_rejections: 0,
        }
    }

    fn lookup(&mut self, key: &str, now_unix: u64) -> Option<CachedPlanCore> {
        if !self.config.enabled {
            return None;
        }
        let outcome = match self.entries.get(key) {
            None => {
                self.misses = self.misses.saturating_add(1);
                None
            }
            Some(core) if now_unix > core.expires_unix => {
                let core = self.remove(key);
                self.expired_entries = self.expired_entries.saturating_add(1);
                self.misses = self.misses.saturating_add(1);
                let _ = core;
                None
            }
            Some(core) if !core.verify() => {
                let _ = self.remove(key);
                self.tamper_rejections = self.tamper_rejections.saturating_add(1);
                self.misses = self.misses.saturating_add(1);
                None
            }
            Some(core) => {
                let cached = core.clone();
                self.touch(key);
                self.hits = self.hits.saturating_add(1);
                Some(cached)
            }
        };
        outcome
    }

    fn insert(&mut self, key: String, core: CachedPlanCore) {
        if !self.config.enabled {
            return;
        }
        let size = core.size_bytes();
        if size > self.config.max_bytes {
            self.evictions = self.evictions.saturating_add(1);
            return;
        }
        if let Some(previous) = self.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous);
        }
        self.bytes = self.bytes.saturating_add(size);
        self.entries.insert(key.clone(), core);
        self.order.push_back(key);
        while self.entries.len() > self.config.max_entries || self.bytes > self.config.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if self.remove(&oldest).is_some() {
                self.evictions = self.evictions.saturating_add(1);
            }
        }
    }

    fn remove(&mut self, key: &str) -> Option<usize> {
        let core = self.entries.remove(key)?;
        let size = core.size_bytes();
        self.bytes = self.bytes.saturating_sub(size);
        self.order.retain(|candidate| candidate != key);
        Some(size)
    }

    fn touch(&mut self, key: &str) {
        self.order.retain(|candidate| candidate != key);
        self.order.push_back(key.to_string());
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }

    fn stats(&self) -> PlannerCacheStats {
        PlannerCacheStats {
            enabled: self.config.enabled,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            expired_entries: self.expired_entries,
            tamper_rejections: self.tamper_rejections,
            entries: self.entries.len(),
            bytes: self.bytes,
            max_entries: self.config.max_entries,
            max_bytes: self.config.max_bytes,
        }
    }
}

pub struct Planner {
    pub model: CostModel,
    pub limits: Limits,
    pub plan_ttl_seconds: u64,
    cache: Mutex<PlanCache>,
    availability: Mutex<AvailabilityCache>,
}

impl std::fmt::Debug for Planner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Planner")
            .field("model", &self.model)
            .field("limits", &self.limits)
            .field("plan_ttl_seconds", &self.plan_ttl_seconds)
            .field(
                "cache",
                &self
                    .cache
                    .lock()
                    .map(|cache| cache.stats())
                    .unwrap_or_default(),
            )
            .finish()
    }
}

impl Clone for Planner {
    fn clone(&self) -> Self {
        let config = self
            .cache
            .lock()
            .map(|cache| cache.config.clone())
            .unwrap_or_default();
        Self {
            model: self.model.clone(),
            limits: self.limits,
            plan_ttl_seconds: self.plan_ttl_seconds,
            cache: Mutex::new(PlanCache::new(config)),
            availability: Mutex::new(AvailabilityCache::default()),
        }
    }
}

impl Planner {
    pub fn new(limits: Limits) -> Self {
        Self::with_cache_config(limits, PlannerCacheConfig::default())
            .expect("default planner cache configuration is valid")
    }

    pub fn with_cache_config(limits: Limits, config: PlannerCacheConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            model: CostModel::default(),
            limits,
            plan_ttl_seconds: 300,
            cache: Mutex::new(PlanCache::new(config)),
            availability: Mutex::new(AvailabilityCache::default()),
        })
    }

    pub fn cache_stats(&self) -> PlannerCacheStats {
        self.cache
            .lock()
            .map(|cache| cache.stats())
            .unwrap_or_default()
    }

    pub fn set_cache_enabled(&self, enabled: bool) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.config.enabled = enabled;
        }
    }

    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
        if let Ok(mut availability) = self.availability.lock() {
            *availability = AvailabilityCache::default();
        }
    }

    pub fn plan(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<ExecutionPlan> {
        Ok(self
            .plan_inner(registry, circuit, request, now_unix, false)?
            .0)
    }

    /// Plan with explicit stage timing and work counters. The profile is
    /// evidence-oriented; it never changes the plan or its hash.
    pub fn plan_profiled(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<(ExecutionPlan, PlanProfile)> {
        let (plan, _, profile) = self.plan_inner(registry, circuit, request, now_unix, true)?;
        Ok((plan, profile.unwrap_or_default()))
    }

    /// Plan and return the deterministic compiled artifact so callers do not
    /// compile the same circuit a second time.
    pub fn plan_with_compiled(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<(ExecutionPlan, Compiled)> {
        let (plan, compiled, _) = self.plan_inner(registry, circuit, request, now_unix, false)?;
        Ok((plan, compiled))
    }

    pub fn plan_detailed(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<(ExecutionPlan, Compiled, PlanProfile)> {
        let (plan, compiled, profile) =
            self.plan_inner(registry, circuit, request, now_unix, true)?;
        Ok((plan, compiled, profile.unwrap_or_default()))
    }

    fn plan_inner(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
        profiling: bool,
    ) -> Result<(ExecutionPlan, Compiled, Option<PlanProfile>)> {
        let total_start = profiling.then(Instant::now);
        let cache_enabled = self
            .cache
            .lock()
            .map(|cache| cache.config.enabled)
            .unwrap_or(false);
        let mut profile = profiling.then(|| PlanProfile {
            schema_version: PLANNER_CACHE_SCHEMA_VERSION,
            ..PlanProfile::default()
        });
        macro_rules! mark_stage {
            ($field:ident, $start:expr) => {
                if let (Some(start), Some(plan_profile)) = ($start, profile.as_mut()) {
                    plan_profile.stages.$field = plan_profile
                        .stages
                        .$field
                        .saturating_add(elapsed_nanos(start));
                }
            };
        }
        macro_rules! count {
            ($field:ident, $amount:expr) => {
                if let Some(plan_profile) = profile.as_mut() {
                    plan_profile.counters.$field =
                        plan_profile.counters.$field.saturating_add($amount);
                }
            };
        }

        let stage = profiling.then(Instant::now);
        circuit.validate(&self.limits)?;
        request.validate(&self.limits)?;
        if !circuit.is_fully_bound() {
            return Err(RuntimeError::invalid(
                "request must be bound before planning",
            ));
        }
        validate_result_semantics(circuit, request)?;
        if !request.policy.allocation.is_single() {
            return Err(RuntimeError::unsupported(format!(
                "allocation '{}' is typed but not executable by the HR17 single-backend router",
                request.policy.allocation.as_str()
            ))
            .with_detail("allocation", request.policy.allocation.as_str()));
        }
        if request.reserved_shots() > request.policy.shot_budget(&self.limits) {
            return Err(RuntimeError::budget(
                "requested shots exceed the policy shot budget",
            ));
        }
        if profiling {
            mark_stage!(validate_nanos, stage);
        }

        let stage = profiling.then(Instant::now);
        let input_hash = hash_circuit(circuit);
        count!(circuit_hashes, 1);
        let request_fingerprint = request.fingerprint()?;
        count!(request_fingerprints, 1);
        let (availability, availability_reused) =
            self.availability_snapshots_cached(registry, now_unix);
        if availability_reused {
            count!(availability_cache_reuses, 1);
        } else {
            count!(availability_probes, availability.len() as u64);
        }
        let (cache_key, cached) = if cache_enabled {
            let limits_fingerprint = hash_bytes(&serde_json::to_vec(&self.limits)?);
            let model_fingerprint = self.model.fingerprint();
            let cache_key = self.plan_cache_key(
                registry,
                &input_hash,
                &request_fingerprint,
                &limits_fingerprint,
                &model_fingerprint,
                &availability,
            );
            if profiling {
                mark_stage!(registry_probe_nanos, stage);
            }
            let stage = profiling.then(Instant::now);
            let cached = self
                .cache
                .lock()
                .map_err(|_| RuntimeError::internal("planner cache lock poisoned"))?
                .lookup(&cache_key, now_unix);
            if profiling {
                mark_stage!(cache_lookup_nanos, stage);
            }
            (cache_key, cached)
        } else {
            if profiling {
                mark_stage!(registry_probe_nanos, stage);
            }
            (String::new(), None)
        };

        if let Some(core) = cached {
            if core.input_hash != input_hash {
                return Err(RuntimeError::internal(
                    "planner cache entry does not match the input circuit",
                ));
            }
            let backend = registry.get(&core.selected_backend).ok_or_else(|| {
                RuntimeError::backend_unavailable(
                    "cached plan selected a backend that is no longer registered",
                )
            })?;
            let caps = backend.capabilities();
            if caps.snapshot_unix != core.snapshot_unix {
                return Err(RuntimeError::backend_unavailable(
                    "capability snapshot changed since the cached plan was evaluated",
                ));
            }
            if caps.is_stale(now_unix) {
                return Err(RuntimeError::backend_unavailable(format!(
                    "capability snapshot for {} is stale",
                    caps.id
                )));
            }
            self.check_estimate(caps, &core.selected_estimate, request)?;
            let stage = profiling.then(Instant::now);
            let plan = self.build_plan(
                registry,
                request,
                now_unix,
                request_fingerprint.clone(),
                core.input_hash.clone(),
                core.compiled_hash.clone(),
                core.compiled.steps.clone(),
                &core.selected_backend,
                &core.selected_estimate,
                core.snapshot_unix,
                &core.selection,
            )?;
            if profiling {
                mark_stage!(assembly_and_hash_nanos, stage);
            }
            if let Some(plan_profile) = profile.as_mut() {
                plan_profile.cache_hit = true;
                plan_profile.cache_key = cache_key.clone();
                plan_profile.counters.cache_hits = 1;
                plan_profile.counters.alternatives = core.selection.alternatives.len();
                plan_profile.stages.total_nanos =
                    total_start.map(elapsed_nanos).unwrap_or_default();
                plan_profile.cache = self.cache_stats();
            }
            return Ok((plan, core.compiled, profile));
        }

        let stage = profiling.then(Instant::now);
        let base_compiled = optimize(circuit, &self.limits)?;
        count!(compilations, 1);
        if profiling {
            mark_stage!(compile_nanos, stage);
        }

        let stage = profiling.then(Instant::now);
        let (selected, selection) = self.evaluate_and_select(
            registry,
            &base_compiled.circuit,
            request,
            now_unix,
            &availability,
        )?;
        if profiling {
            mark_stage!(candidate_evaluation_nanos, stage);
            mark_stage!(selection_nanos, stage);
        }
        let selected_backend_caps = registry
            .get(&selected.0)
            .map(|backend| backend.capabilities().clone())
            .ok_or_else(|| {
                RuntimeError::internal("selected backend disappeared from the registry")
            })?;
        let stage = profiling.then(Instant::now);
        let target_lowered = crate::compiler::compile_for_target(
            &base_compiled.circuit,
            selected_backend_caps.connectivity,
            &self.limits,
        )?;
        let compiled = Compiled {
            circuit: target_lowered.circuit,
            steps: target_lowered.steps,
        };
        let compiled_hash = hash_circuit(&compiled.circuit);
        count!(circuit_hashes, 1);
        if profiling {
            mark_stage!(compile_nanos, stage);
        }
        let expiry = if cache_enabled {
            self.plan_cache_expiry(registry, now_unix)
        } else {
            0
        };

        let stage = profiling.then(Instant::now);
        let plan = self.build_plan(
            registry,
            request,
            now_unix,
            request_fingerprint.clone(),
            input_hash.clone(),
            compiled_hash.clone(),
            compiled.steps.clone(),
            &selected.0,
            &selected.1,
            selected_backend_caps.snapshot_unix,
            &selection,
        )?;
        if profiling {
            mark_stage!(assembly_and_hash_nanos, stage);
        }

        if cache_enabled && expiry > now_unix {
            let core = CachedPlanCore {
                input_hash,
                compiled: compiled.clone(),
                compiled_hash,
                selected_backend: selected.0,
                selected_estimate: selected.1,
                selection,
                snapshot_unix: selected_backend_caps.snapshot_unix,
                expires_unix: expiry,
                integrity: String::new(),
            }
            .seal()?;
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(cache_key.clone(), core);
            }
        }
        if let Some(plan_profile) = profile.as_mut() {
            plan_profile.cache_hit = false;
            plan_profile.cache_key = cache_key;
            plan_profile.counters.cache_misses = u64::from(cache_enabled);
            plan_profile.counters.alternatives = plan.alternatives.len();
            plan_profile.stages.total_nanos = total_start.map(elapsed_nanos).unwrap_or_default();
            plan_profile.cache = self.cache_stats();
        }
        Ok((plan, compiled, profile))
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_and_select(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
        availability: &[BackendAvailabilitySnapshot],
    ) -> Result<((String, ResourceEstimate), SelectionContext)> {
        let forced = request.backend.id().map(str::to_string);
        let allowlist = &request.policy.backend_allowlist;
        let analysis = crate::analyze::analyze(circuit, &self.limits)?;
        let mut alternatives = Vec::new();
        let mut candidates: Vec<(String, ResourceEstimate, CandidateQuality, usize)> = Vec::new();
        for (backend, availability) in registry.backends().iter().zip(availability.iter()) {
            let caps = backend.capabilities();
            let id = caps.id.clone();

            let owned_availability = availability.clone();
            let mut rejection: Option<RuntimeError> = None;
            if !owned_availability.available {
                rejection = Some(RuntimeError::backend_unavailable(format!(
                    "backend unavailable: {}",
                    owned_availability.reason
                )));
            } else if caps.is_stale(now_unix) {
                rejection = Some(RuntimeError::backend_unavailable(format!(
                    "capability snapshot for {} is stale",
                    caps.id
                )));
            } else if !allowlist.is_empty() && !allowlist.iter().any(|allowed| allowed == &id) {
                rejection = Some(RuntimeError::unsupported(
                    "backend is not in the request allowlist",
                ));
            } else if let Err(error) = scope_filter(caps, request.policy.scope) {
                rejection = Some(error);
            }
            let mut estimate = None;
            if rejection.is_none() {
                let candidate_circuit = match crate::compiler::compile_for_target(
                    circuit,
                    caps.connectivity,
                    &self.limits,
                ) {
                    Ok(lowered) => lowered.circuit,
                    Err(error) => {
                        rejection = Some(error);
                        circuit.clone()
                    }
                };
                match backend.supports(&candidate_circuit, request, &self.limits) {
                    Ok(()) => match backend.estimate(
                        &candidate_circuit,
                        request,
                        &self.limits,
                        &self.model,
                    ) {
                        Ok(est) => {
                            if let Err(reason) = self.check_estimate(caps, &est, request) {
                                rejection = Some(reason);
                            } else {
                                estimate = Some(est);
                            }
                        }
                        Err(e) => rejection = Some(e),
                    },
                    Err(e) => rejection = Some(e),
                }
            }
            let quality = quality_for(caps, &analysis);
            if rejection.is_none() {
                if let Err(error) = quality_hard_filter(&quality, &request.policy) {
                    rejection = Some(error);
                }
            }
            if rejection.is_none() {
                if let Some(est) = &estimate {
                    if let Some(reason) = objective_metric_rejection(
                        &request.policy,
                        est,
                        &quality,
                        forced.as_deref() == Some(id.as_str()),
                    ) {
                        rejection = Some(reason);
                    }
                }
            }
            match estimate {
                Some(est) if rejection.is_none() => {
                    let total = est
                        .estimated_queue_seconds
                        .map(|q| q + est.estimated_cpu_seconds);
                    let memory = est.state_bytes.or(est.tableau_bytes).unwrap_or(0);
                    let index = alternatives.len();
                    alternatives.push(CandidateEvaluation {
                        backend: id.clone(),
                        eligible: true,
                        method: Some(est.method),
                        estimated_total_seconds: total,
                        estimated_cost_microusd: est.estimated_cost_microusd,
                        rejection_reason: None,
                        scope: candidate_scope(caps),
                        memory_bytes: Some(memory),
                        resource_fit: true,
                        quality: Some(quality.clone()),
                        selection_score: None,
                        frontier: false,
                        dominated_by: None,
                        notes: candidate_notes(caps, &quality),
                    });
                    candidates.push((id, est, quality, index));
                }
                _ => {
                    let reason = rejection
                        .as_ref()
                        .map(|e| e.message.clone())
                        .unwrap_or_else(|| "not eligible".to_string());
                    alternatives.push(CandidateEvaluation {
                        backend: id.clone(),
                        eligible: false,
                        method: None,
                        estimated_total_seconds: None,
                        estimated_cost_microusd: None,
                        rejection_reason: Some(reason),
                        scope: candidate_scope(caps),
                        memory_bytes: None,
                        resource_fit: false,
                        quality: Some(quality),
                        selection_score: None,
                        frontier: false,
                        dominated_by: None,
                        notes: Vec::new(),
                    });
                }
            }
        }
        if candidates.is_empty() {
            let detail = alternatives
                .iter()
                .filter(|c| !c.eligible)
                .map(|c| {
                    format!(
                        "{}: {}",
                        c.backend,
                        c.rejection_reason.as_deref().unwrap_or("ineligible")
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Err(RuntimeError::backend_unavailable(format!(
                "no eligible backend for this request ({detail})"
            ))
            .with_detail("rejected", detail)
            .with_detail("objective", request.policy.objective.as_str())
            .with_detail("scope", request.policy.scope.as_str()));
        }
        let weights = request.policy.normalized_weights()?;
        let policy_hash = hash_bytes(
            serde_json::to_string(&serde_json::json!({
                "schema": request.policy.schema_version,
                "objective": request.policy.objective,
                "custom_weights": request.policy.custom_weights,
                "allocation": request.policy.allocation,
                "scope": request.policy.scope,
                "max_abs_error": request.policy.max_abs_error,
                "min_quality_confidence": request.policy.min_quality_confidence,
            }))?
            .as_bytes(),
        );
        let ranges = ScoreRanges::from(&candidates);
        let points = pareto_points(&candidates);
        let frontier_points = crate::adaptive_planner::pareto_frontier(&points);
        let frontier_ids: Vec<String> = frontier_points
            .iter()
            .map(|point| point.candidate.clone())
            .collect();
        let selection_pool: Vec<&(String, ResourceEstimate, CandidateQuality, usize)> =
            if forced.is_some() {
                candidates.iter().collect()
            } else {
                candidates
                    .iter()
                    .filter(|(id, _, _, _)| frontier_ids.iter().any(|frontier| frontier == id))
                    .collect()
            };
        let selected_id = match forced.as_deref() {
            Some(id) => id.to_string(),
            None => {
                let best =
                    select_policy_candidate(&selection_pool, &request.policy, &weights, &ranges)?;
                best.0.clone()
            }
        };
        let selected = candidates
            .iter()
            .find(|(id, _, _, _)| id == &selected_id)
            .ok_or_else(|| {
                let rejection = alternatives
                    .iter()
                    .find(|candidate| candidate.backend == selected_id && !candidate.eligible)
                    .and_then(|candidate| candidate.rejection_reason.as_deref());
                match rejection {
                    Some(reason) => {
                        let message =
                            format!("selected backend '{selected_id}' is not eligible: {reason}");
                        if reason.to_ascii_lowercase().contains("clifford")
                            || reason.to_ascii_lowercase().contains("unsupported")
                            || reason.to_ascii_lowercase().contains("not supported")
                        {
                            RuntimeError::unsupported(message)
                                .with_detail("code", "MANUAL_BACKEND_INELIGIBLE")
                        } else {
                            RuntimeError::backend_unavailable(message)
                                .with_detail("code", "MANUAL_BACKEND_INELIGIBLE")
                        }
                    }
                    None => RuntimeError::backend_unavailable(format!(
                        "selected backend '{selected_id}' has no usable estimate"
                    )),
                }
            })?;
        let mut baseline_backend = None;
        let mut baseline_reason = None;
        for (id, estimate, quality, _) in &candidates {
            let total = estimate
                .estimated_queue_seconds
                .map(|queue| queue + estimate.estimated_cpu_seconds);
            let Some(total) = total else { continue };
            let replace = match &baseline_backend {
                None => true,
                Some(current) => {
                    let current_est = candidates
                        .iter()
                        .find(|(candidate, _, _, _)| candidate == current)
                        .map(|(_, estimate, _, _)| estimate);
                    match current_est {
                        Some(current_est) => {
                            let current_total = current_est
                                .estimated_queue_seconds
                                .map(|queue| queue + current_est.estimated_cpu_seconds)
                                .unwrap_or(f64::INFINITY);
                            total < current_total
                                || (total == current_total
                                    && estimate.estimated_cost_microusd.unwrap_or(u64::MAX)
                                        < current_est.estimated_cost_microusd.unwrap_or(u64::MAX))
                        }
                        None => true,
                    }
                }
            };
            if replace {
                baseline_backend = Some(id.clone());
                baseline_reason = Some(format!(
                    "baseline min-time single-backend heuristic (total {:.6}s, cost {:?}, quality {:?})",
                    total,
                    estimate.estimated_cost_microusd,
                    quality.upper_abs_error
                ));
            }
        }
        for (id, estimate, quality, index) in &candidates {
            let score = policy_score(estimate, quality, &weights, &ranges);
            alternatives[*index].selection_score = score;
            let point = pareto_point(id, estimate, quality);
            let dominated_by =
                candidates
                    .iter()
                    .find_map(|(other_id, other_est, other_quality, _)| {
                        if other_id == id {
                            return None;
                        }
                        let other_point = pareto_point(other_id, other_est, other_quality);
                        crate::adaptive_planner::dominates(&other_point, &point)
                            .then(|| other_id.clone())
                    });
            alternatives[*index].frontier = frontier_ids.iter().any(|frontier| frontier == id);
            alternatives[*index].dominated_by = dominated_by;
        }
        let mut frontier = frontier_ids.clone();
        frontier.sort();
        let manual = forced.is_some();
        let decision_reason = format!(
            "{} router selected '{}' (method {}) under objective '{}', allocation '{}', scope '{}'; {} eligible candidate(s), {} on the Pareto frontier, baseline comparison '{}'; hard constraints applied before ranking",
            if manual {
                "manual"
            } else {
                SMART_ROUTER_VERSION
            },
            selected.0,
            selected.1.method.as_str(),
            request.policy.objective.as_str(),
            request.policy.allocation.as_str(),
            request.policy.scope.as_str(),
            candidates.len(),
            frontier.len(),
            baseline_backend.as_deref().unwrap_or("none")
        );
        let mut decision_trace = vec![
            format!(
                "policy schema {} objective={} allocation={} scope={} manual={}",
                request.policy.schema_version,
                request.policy.objective.as_str(),
                request.policy.allocation.as_str(),
                request.policy.scope.as_str(),
                manual
            ),
            format!(
                "normalized weights cost={:.6} time={:.6} quality={:.6}",
                weights.cost, weights.time, weights.quality
            ),
            "hard filters applied before Pareto ranking: availability, allowlist, scope, capability support, budget/deadline, required quality bound".to_string(),
            format!(
                "eligible={} rejected={} frontier={:?} baseline={}",
                candidates.len(),
                alternatives.iter().filter(|candidate| !candidate.eligible).count(),
                frontier,
                baseline_backend.as_deref().unwrap_or("none")
            ),
        ];
        if let Some(baseline) = &baseline_backend {
            let candidate = alternatives
                .iter()
                .find(|candidate| &candidate.backend == baseline);
            if let Some(candidate) = candidate {
                decision_trace.push(format!(
                    "baseline single-backend candidate '{}' total={:?}s cost={:?} quality_unknown={}",
                    baseline,
                    candidate.estimated_total_seconds,
                    candidate.estimated_cost_microusd,
                    candidate
                        .quality
                        .as_ref()
                        .and_then(|quality| quality.upper_abs_error)
                        .is_none()
                ));
            }
        }
        if manual {
            decision_trace.push(format!(
                "manual backend override '{}' did not bypass hard constraints",
                selected.0
            ));
        }
        selection_trace(
            &request.policy,
            &candidates,
            &selected.0,
            &mut decision_trace,
        );
        let selection = SelectionContext {
            objective: request.policy.objective,
            allocation: request.policy.allocation,
            scope: request.policy.scope,
            manual_selection: manual,
            policy_hash,
            normalized_weights: Some(weights),
            baseline_backend,
            baseline_reason,
            frontier,
            decision_trace,
            decision_reason,
            alternatives,
        };
        Ok(((selected.0.clone(), selected.1.clone()), selection))
    }
    fn availability_snapshots_cached(
        &self,
        registry: &Registry,
        now_unix: u64,
    ) -> (Vec<BackendAvailabilitySnapshot>, bool) {
        let enabled = self
            .cache
            .lock()
            .map(|cache| cache.config.enabled && cache.config.availability_ttl_seconds > 0)
            .unwrap_or(false);
        if enabled {
            let ttl = self
                .cache
                .lock()
                .map(|cache| cache.config.availability_ttl_seconds)
                .unwrap_or(0);
            if let Ok(cache) = self.availability.lock() {
                if cache.fingerprint == registry.capabilities_fingerprint()
                    && now_unix >= cache.captured_unix
                    && now_unix.saturating_sub(cache.captured_unix) <= ttl
                {
                    return (cache.snapshots.clone(), true);
                }
            }
        }
        let snapshots = registry.availability_snapshots();
        if enabled {
            if let Ok(mut cache) = self.availability.lock() {
                cache.fingerprint = registry.capabilities_fingerprint().to_string();
                cache.captured_unix = now_unix;
                cache.snapshots = snapshots.clone();
            }
        }
        (snapshots, false)
    }

    fn plan_cache_key(
        &self,
        registry: &Registry,
        input_hash: &str,
        request_fingerprint: &str,
        limits_fingerprint: &str,
        model_fingerprint: &str,
        availability: &[BackendAvailabilitySnapshot],
    ) -> String {
        let availability_signature = Registry::availability_fingerprint(availability);
        hash_bytes(
            serde_json::json!({
                "schema": PLANNER_CACHE_SCHEMA_VERSION,
                "input_hash": input_hash,
                "request_fingerprint": request_fingerprint,
                "registry_capabilities": registry.capabilities_fingerprint(),
                "registry_availability": availability_signature,
                "compiler": COMPILER_VERSION,
                "limits": limits_fingerprint,
                "cost_model": model_fingerprint,
            })
            .to_string()
            .as_bytes(),
        )
    }

    fn plan_cache_expiry(&self, registry: &Registry, now_unix: u64) -> u64 {
        let ttl = self
            .cache
            .lock()
            .map(|cache| cache.config.ttl_seconds)
            .unwrap_or(0);
        let mut expiry = now_unix.saturating_add(ttl);
        for backend in registry.backends() {
            let caps = backend.capabilities();
            expiry = expiry.min(caps.snapshot_unix.saturating_add(caps.snapshot_ttl_seconds));
        }
        expiry
    }

    fn check_estimate(
        &self,
        caps: &BackendCapabilities,
        est: &ResourceEstimate,
        request: &ExecutionRequest,
    ) -> Result<()> {
        if est.state_bytes.is_none() && est.tableau_bytes.is_none() {
            return Err(RuntimeError::budget(
                "backend did not produce a memory estimate",
            ));
        }
        if !est.estimated_cpu_seconds.is_finite() || est.estimated_cpu_seconds < 0.0 {
            return Err(RuntimeError::internal("invalid CPU estimate"));
        }
        let required_memory = est.state_bytes.or(est.tableau_bytes).unwrap_or(0);
        let budget = request.policy.memory_budget(&self.limits);
        if required_memory > budget {
            return Err(RuntimeError::budget(format!(
                "estimated memory {} bytes exceeds policy budget {}",
                required_memory, budget
            )));
        }
        if let Some(cap) = request.policy.max_provider_cost_microusd {
            match est.estimated_cost_microusd {
                Some(cost) if cost <= cap => {}
                Some(cost) => {
                    return Err(RuntimeError::budget(format!(
                        "estimated provider cost {cost} micro-USD exceeds cap {cap}"
                    )))
                }
                None => {
                    return Err(RuntimeError::budget(
                        "provider cost is unknown; a hard budget cannot be guaranteed",
                    ))
                }
            }
        }
        if matches!(caps.kind, BackendKind::Hardware) && est.estimated_cost_microusd.is_none() {
            return Err(RuntimeError::budget(
                "hardware backend has unknown cost; refusing to plan external spend",
            ));
        }
        if let Some(deadline) = request.policy.max_wall_seconds {
            match est.estimated_queue_seconds {
                Some(queue) => {
                    let total = queue + est.estimated_cpu_seconds;
                    if total > deadline as f64 {
                        return Err(RuntimeError::timeout(format!(
                            "estimated wall time {:.3}s exceeds deadline {deadline}s",
                            total
                        )));
                    }
                }
                None => {
                    return Err(RuntimeError::timeout(
                        "queue time is unknown; cannot guarantee the wall deadline",
                    ))
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_plan(
        &self,
        registry: &Registry,
        request: &ExecutionRequest,
        now_unix: u64,
        request_fingerprint: String,
        input_hash: String,
        compiled_hash: String,
        compilation_steps: Vec<String>,
        selected_backend: &str,
        selected_estimate: &ResourceEstimate,
        snapshot_unix: u64,
        selection: &SelectionContext,
    ) -> Result<ExecutionPlan> {
        let backend = registry.get(selected_backend).ok_or_else(|| {
            RuntimeError::internal("selected backend disappeared from the registry")
        })?;
        let caps = backend.capabilities();
        let memory_bytes = selected_estimate
            .state_bytes
            .or(selected_estimate.tableau_bytes)
            .unwrap_or(0);
        let wall_millis = ((selected_estimate.estimated_cpu_seconds
            + selected_estimate.estimated_queue_seconds.unwrap_or(0.0))
            * 1000.0)
            .ceil()
            .max(1.0) as u64;
        let cost_microusd = selected_estimate.estimated_cost_microusd.unwrap_or(0);
        let mode = match caps.kind {
            BackendKind::Simulator => {
                if caps.methods.iter().any(|m| m.as_str() == "aer-noise") {
                    ExecutionMode::NoisySimulation
                } else if caps.methods.iter().any(|m| m.as_str() == "aer-mps") {
                    ExecutionMode::ApproximateSimulation
                } else {
                    ExecutionMode::IdealSimulation
                }
            }
            BackendKind::Mock => ExecutionMode::Mock,
            BackendKind::Hardware => ExecutionMode::Hardware,
        };
        let strategy = if selection.manual_selection {
            "manual-backend-override".to_string()
        } else {
            format!("{SMART_ROUTER_VERSION}/{}", selection.objective.as_str())
        };
        Ok(ExecutionPlan {
            schema_version: PLAN_SCHEMA_VERSION,
            input_hash,
            compiled_hash,
            request_fingerprint,
            backend: caps.id.clone(),
            method: selected_estimate.method,
            mode,
            result_kind: request.desired.kind().to_string(),
            seed: request.seed,
            compilation_steps,
            resource: selected_estimate.clone(),
            reservation: PlanReservation {
                memory_bytes,
                wall_millis,
                cost_microusd,
                shots: selected_estimate.shots_reserved,
            },
            decision_reason: selection.decision_reason.clone(),
            alternatives: selection.alternatives.clone(),
            created_unix: now_unix,
            expires_unix: now_unix.saturating_add(self.plan_ttl_seconds),
            snapshot_unix,
            strategy,
            runtime_version: qrt_core::RUNTIME_VERSION.to_string(),
            router_version: SMART_ROUTER_VERSION.to_string(),
            policy_schema_version: request.policy.schema_version,
            policy_hash: selection.policy_hash.clone(),
            objective: selection.objective,
            allocation: selection.allocation,
            scope: selection.scope,
            manual_selection: selection.manual_selection,
            normalized_weights: selection.normalized_weights.clone(),
            baseline_backend: selection.baseline_backend.clone(),
            baseline_reason: selection.baseline_reason.clone(),
            frontier: selection.frontier.clone(),
            decision_trace: selection.decision_trace.clone(),
        })
    }

    /// Revalidate an executable plan against the current registry and request.
    /// Expired plans, changed circuits/requests, changed snapshots and newly
    /// violated hard constraints are rejected before dispatch.
    pub fn revalidate(
        &self,
        plan: &ExecutionPlan,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<()> {
        if !SUPPORTED_PLAN_SCHEMA_VERSIONS.contains(&plan.schema_version) {
            return Err(RuntimeError::unsupported("unsupported plan schema version"));
        }
        if !request.policy.allocation.is_single() {
            return Err(RuntimeError::unsupported(format!(
                "allocation '{}' is not executable by the single-backend router",
                request.policy.allocation.as_str()
            ))
            .with_detail("allocation", request.policy.allocation.as_str()));
        }
        if plan.is_expired(now_unix) {
            return Err(RuntimeError::timeout(format!(
                "execution plan expired at {}",
                unix_to_rfc3339(plan.expires_unix)
            )));
        }
        let input_hash = hash_circuit(circuit);
        if input_hash != plan.input_hash {
            return Err(RuntimeError::invalid(
                "plan input hash does not match the supplied circuit",
            ));
        }
        let request_fingerprint = request.fingerprint()?;
        if request_fingerprint != plan.request_fingerprint {
            return Err(RuntimeError::invalid(
                "plan request fingerprint does not match the supplied request",
            ));
        }
        if request.seed != plan.seed {
            return Err(RuntimeError::invalid(
                "plan seed does not match the supplied request",
            ));
        }
        let cache_enabled = self
            .cache
            .lock()
            .map(|cache| cache.config.enabled)
            .unwrap_or(false);
        let (availability, cached) = if cache_enabled {
            let limits_fingerprint = hash_bytes(&serde_json::to_vec(&self.limits)?);
            let model_fingerprint = self.model.fingerprint();
            let (availability, _) = self.availability_snapshots_cached(registry, now_unix);
            let cache_key = self.plan_cache_key(
                registry,
                &input_hash,
                &request_fingerprint,
                &limits_fingerprint,
                &model_fingerprint,
                &availability,
            );
            let cached = self
                .cache
                .lock()
                .map_err(|_| RuntimeError::internal("planner cache lock poisoned"))?
                .lookup(&cache_key, now_unix);
            (availability, cached)
        } else {
            (registry.availability_snapshots(), None)
        };
        let backend = registry.get(&plan.backend).ok_or_else(|| {
            RuntimeError::backend_unavailable("planned backend is no longer registered")
        })?;
        let availability_entry = availability
            .iter()
            .find(|entry| entry.id == plan.backend)
            .map(|entry| (entry.available, entry.reason.clone()));
        if let Some((false, reason)) = availability_entry {
            return Err(RuntimeError::backend_unavailable(format!(
                "planned backend unavailable: {reason}"
            )));
        }
        let caps = backend.capabilities();
        if caps.snapshot_unix != plan.snapshot_unix {
            return Err(RuntimeError::backend_unavailable(
                "capability snapshot changed since planning; replan required",
            ));
        }
        if caps.is_stale(now_unix) {
            return Err(RuntimeError::backend_unavailable(
                "capability snapshot is stale; refresh metadata before execution",
            ));
        }
        if caps.id != plan.backend || !caps.methods.contains(&plan.method) {
            return Err(RuntimeError::backend_unavailable(
                "planned backend method is no longer available",
            ));
        }
        scope_filter(caps, request.policy.scope)?;
        if !caps.supports_result(&plan.result_kind) {
            return Err(RuntimeError::unsupported(
                "planned result kind is no longer supported",
            ));
        }
        if let Some(core) = cached.filter(|core| core.selected_backend == plan.backend) {
            if core.compiled_hash != plan.compiled_hash {
                return Err(RuntimeError::invalid(
                    "plan compiled hash does not match deterministic compilation",
                ));
            }
            self.check_estimate(caps, &core.selected_estimate, request)?;
            let required_memory = core
                .selected_estimate
                .state_bytes
                .or(core.selected_estimate.tableau_bytes)
                .unwrap_or(0);
            if required_memory > plan.reservation.memory_bytes {
                return Err(RuntimeError::budget(
                    "plan reservation no longer covers the updated memory estimate; replan required",
                ));
            }
            return Ok(());
        }
        let compiled =
            crate::compiler::compile_for_target(circuit, caps.connectivity, &self.limits)?;
        if hash_circuit(&compiled.circuit) != plan.compiled_hash {
            return Err(RuntimeError::invalid(
                "plan compiled hash does not match deterministic candidate-specific compilation",
            ));
        }
        backend.supports(&compiled.circuit, request, &self.limits)?;
        let estimate = backend.estimate(&compiled.circuit, request, &self.limits, &self.model)?;
        self.check_estimate(caps, &estimate, request)?;
        let required_memory = estimate.state_bytes.or(estimate.tableau_bytes).unwrap_or(0);
        if required_memory > plan.reservation.memory_bytes {
            return Err(RuntimeError::budget(
                "plan reservation no longer covers the updated memory estimate; replan required",
            ));
        }
        Ok(())
    }

    /// Estimate provider spend for display. Unknown remains unknown; this is not
    /// a charge and never triggers external work.
    pub fn estimated_cost(
        &self,
        registry: &Registry,
        backend_id: &str,
        shots: u64,
    ) -> Result<Option<MicroUsd>> {
        let backend = registry.get(backend_id).ok_or_else(|| {
            RuntimeError::backend_unavailable(format!("backend '{backend_id}' is not registered"))
        })?;
        Ok(backend.capabilities().estimated_cost(shots))
    }

    pub fn error_kind_for_no_backend(err: &RuntimeError) -> ErrorKind {
        err.kind
    }
}

fn elapsed_nanos(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn scope_filter(caps: &BackendCapabilities, scope: ExecutionScope) -> Result<()> {
    match scope {
        ExecutionScope::Any => Ok(()),
        ExecutionScope::LocalOnly => {
            if matches!(caps.kind, BackendKind::Hardware) || caps.id.starts_with("provider-") {
                Err(RuntimeError::unsupported(format!(
                    "scope local_only excludes backend '{}'",
                    caps.id
                )))
            } else {
                Ok(())
            }
        }
        ExecutionScope::QpuOnly => {
            if matches!(caps.kind, BackendKind::Hardware) {
                Ok(())
            } else {
                Err(RuntimeError::unsupported(format!(
                    "scope qpu_only excludes non-hardware backend '{}'",
                    caps.id
                )))
            }
        }
    }
}

fn candidate_scope(caps: &BackendCapabilities) -> String {
    if caps.id.starts_with("provider-") {
        "provider".to_string()
    } else {
        match caps.kind {
            BackendKind::Simulator => "local".to_string(),
            BackendKind::Hardware => "qpu".to_string(),
            BackendKind::Mock => "mock".to_string(),
        }
    }
}

fn quality_for(
    caps: &BackendCapabilities,
    analysis: &crate::analyze::Analysis,
) -> CandidateQuality {
    let features: CandidateFeatures = caps.candidate_features(analysis);
    CandidateQuality {
        exact: features.exact,
        expected_abs_error: features.expected_abs_error,
        upper_abs_error: features.upper_abs_error,
        confidence: features.quality_confidence,
        numerical_error: features.numerical_error,
        hard_bound: features.hard_bound,
        evidence_provenance: features.evidence_provenance,
        evidence_class: features.evidence_class,
        evidence_source: features.evidence_source,
        notes: features.notes,
    }
}

fn candidate_notes(caps: &BackendCapabilities, quality: &CandidateQuality) -> Vec<String> {
    let mut notes = Vec::new();
    if quality.known_upper().is_none() {
        notes.push("quality is unknown and is never treated as perfect accuracy".to_string());
    }
    if let Some(memory) = caps.max_memory_bytes {
        notes.push(format!("advertised memory cap {memory} bytes"));
    }
    notes
}

fn quality_hard_filter(
    quality: &CandidateQuality,
    policy: &crate::request::ExecutionPolicy,
) -> Result<()> {
    if let Some(bound) = policy.max_abs_error {
        match quality.known_upper() {
            Some(error) if error <= bound => {}
            Some(error) => {
                return Err(RuntimeError::backend_unavailable(format!(
                    "accuracy bound {error:.6} exceeds required {bound:.6}"
                )))
            }
            None => {
                return Err(RuntimeError::backend_unavailable(
                    "required accuracy bound is unknown; refusing to assume perfect quality",
                ))
            }
        }
    }
    if let Some(required) = policy.min_quality_confidence {
        match quality.known_confidence() {
            Some(confidence) if confidence >= required => {}
            Some(confidence) => {
                return Err(RuntimeError::backend_unavailable(format!(
                    "quality confidence {confidence:.6} is below required {required:.6}"
                )))
            }
            None => {
                return Err(RuntimeError::backend_unavailable(
                    "required quality confidence is unknown; refusing to assume it is met",
                ))
            }
        }
    }
    Ok(())
}

fn objective_metric_rejection(
    policy: &crate::request::ExecutionPolicy,
    estimate: &ResourceEstimate,
    quality: &CandidateQuality,
    forced: bool,
) -> Option<RuntimeError> {
    let total = estimate
        .estimated_queue_seconds
        .map(|queue| queue + estimate.estimated_cpu_seconds);
    let weights = policy.normalized_weights().ok()?;
    match policy.objective {
        PlanObjective::MaxPerformance | PlanObjective::MinTime => {
            if total.is_none() && !forced {
                Some(RuntimeError::backend_unavailable(
                    "total qualified-result time is unknown; cannot rank max-performance",
                ))
            } else {
                None
            }
        }
        PlanObjective::MinCost => {
            if estimate.estimated_cost_microusd.is_none() {
                Some(RuntimeError::backend_unavailable(
                    "total billable cost is unknown; cannot rank min-cost",
                ))
            } else {
                None
            }
        }
        PlanObjective::MaxAccuracy => {
            if quality.known_upper().is_none() || quality.known_confidence().is_none() {
                Some(RuntimeError::backend_unavailable(
                    "accuracy bound/confidence is unknown; max-accuracy refuses unknown quality",
                ))
            } else {
                None
            }
        }
        PlanObjective::Balanced => {
            if estimate.estimated_cost_microusd.is_none() {
                Some(RuntimeError::backend_unavailable(
                    "billable cost is unknown; balanced policy will not treat it as zero",
                ))
            } else if total.is_none() && !forced {
                Some(RuntimeError::backend_unavailable(
                    "total qualified-result time is unknown; balanced policy will not treat it as zero",
                ))
            } else {
                None
            }
        }
        PlanObjective::Custom => {
            if weights.cost > 0.0 && estimate.estimated_cost_microusd.is_none() {
                Some(RuntimeError::backend_unavailable(
                    "cost has positive custom weight but is unknown",
                ))
            } else if weights.time > 0.0 && total.is_none() && !forced {
                Some(RuntimeError::backend_unavailable(
                    "time has positive custom weight but is unknown",
                ))
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ScoreRanges {
    min_cost: Option<u64>,
    max_cost: Option<u64>,
    min_time: Option<f64>,
    max_time: Option<f64>,
    min_error: Option<f64>,
    max_error: Option<f64>,
}

impl ScoreRanges {
    fn from(candidates: &[(String, ResourceEstimate, CandidateQuality, usize)]) -> Self {
        let costs: Vec<u64> = candidates
            .iter()
            .filter_map(|(_, estimate, _, _)| estimate.estimated_cost_microusd)
            .collect();
        let times: Vec<f64> = candidates
            .iter()
            .filter_map(|(_, estimate, _, _)| {
                estimate
                    .estimated_queue_seconds
                    .map(|queue| queue + estimate.estimated_cpu_seconds)
            })
            .filter(|value| value.is_finite())
            .collect();
        let errors: Vec<f64> = candidates
            .iter()
            .filter_map(|(_, _, quality, _)| quality.known_upper())
            .collect();
        Self {
            min_cost: costs.iter().copied().min(),
            max_cost: costs.iter().copied().max(),
            min_time: times.iter().copied().reduce(f64::min),
            max_time: times.iter().copied().reduce(f64::max),
            min_error: errors.iter().copied().reduce(f64::min),
            max_error: errors.iter().copied().reduce(f64::max),
        }
    }

    fn normalize(value: Option<f64>, min: Option<f64>, max: Option<f64>) -> f64 {
        match (value, min, max) {
            (Some(value), Some(min), Some(max)) if value.is_finite() => {
                if max > min {
                    ((value - min) / (max - min)).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            _ => 1.0,
        }
    }

    fn normalize_time(&self, value: Option<f64>) -> f64 {
        Self::normalize(value, self.min_time, self.max_time)
    }

    fn normalize_cost(&self, value: Option<u64>) -> f64 {
        Self::normalize(
            value.map(|value| value as f64),
            self.min_cost.map(|value| value as f64),
            self.max_cost.map(|value| value as f64),
        )
    }

    fn normalize_error(&self, value: Option<f64>) -> f64 {
        Self::normalize(value, self.min_error, self.max_error)
    }
}

fn policy_score(
    estimate: &ResourceEstimate,
    quality: &CandidateQuality,
    weights: &ObjectiveWeights,
    ranges: &ScoreRanges,
) -> Option<f64> {
    let total = estimate
        .estimated_queue_seconds
        .map(|queue| queue + estimate.estimated_cpu_seconds);
    let cost_component = if weights.cost > 0.0 {
        ranges.normalize_cost(estimate.estimated_cost_microusd)
    } else {
        0.0
    };
    let time_component = if weights.time > 0.0 {
        ranges.normalize_time(total)
    } else {
        0.0
    };
    let quality_component = if weights.quality > 0.0 {
        ranges.normalize_error(quality.known_upper())
    } else {
        0.0
    };
    let score = weights.cost * cost_component
        + weights.time * time_component
        + weights.quality * quality_component;
    score.is_finite().then_some(score)
}

fn pareto_point(
    id: &str,
    estimate: &ResourceEstimate,
    quality: &CandidateQuality,
) -> crate::adaptive_planner::ParetoPoint {
    let upper = quality.known_upper().unwrap_or(f64::INFINITY);
    let expected = quality
        .expected_abs_error
        .filter(|value| value.is_finite())
        .unwrap_or(upper);
    let latency = estimate
        .estimated_queue_seconds
        .map(|queue| queue + estimate.estimated_cpu_seconds)
        .unwrap_or(f64::INFINITY);
    crate::adaptive_planner::ParetoPoint {
        candidate: id.to_string(),
        backend: id.to_string(),
        method: estimate.method.as_str().to_string(),
        upper_abs_error: upper,
        expected_abs_error: expected,
        confidence: quality.known_confidence().unwrap_or(0.0),
        cost_microusd: estimate.estimated_cost_microusd.unwrap_or(u64::MAX),
        latency_seconds: latency,
        memory_bytes: estimate.state_bytes.or(estimate.tableau_bytes).unwrap_or(0),
        approximate: matches!(
            estimate.method,
            BackendMethod::AerMps | BackendMethod::AerNoise
        ),
        accuracy_source: match quality.evidence_class {
            EvidenceClass::MeasuredLocal => crate::adaptive_planner::EvidenceSource::MeasuredLocal,
            EvidenceClass::OfflineFixture | EvidenceClass::ConfiguredLive => {
                crate::adaptive_planner::EvidenceSource::ProviderSynthetic
            }
            EvidenceClass::SyntheticReplay => {
                crate::adaptive_planner::EvidenceSource::SyntheticReplay
            }
            EvidenceClass::ProviderReplay => {
                crate::adaptive_planner::EvidenceSource::ProviderReplay
            }
            EvidenceClass::Unknown => crate::adaptive_planner::EvidenceSource::CalibratedModel,
        },
    }
}

fn pareto_points(
    candidates: &[(String, ResourceEstimate, CandidateQuality, usize)],
) -> Vec<crate::adaptive_planner::ParetoPoint> {
    candidates
        .iter()
        .map(|(id, estimate, quality, _)| pareto_point(id, estimate, quality))
        .collect()
}

fn candidate_order(
    a: &(String, ResourceEstimate, CandidateQuality, usize),
    b: &(String, ResourceEstimate, CandidateQuality, usize),
    policy: &crate::request::ExecutionPolicy,
    weights: &ObjectiveWeights,
    ranges: &ScoreRanges,
) -> std::cmp::Ordering {
    let cost = a.1.estimated_cost_microusd.unwrap_or(u64::MAX);
    let other_cost = b.1.estimated_cost_microusd.unwrap_or(u64::MAX);
    let time =
        a.1.estimated_queue_seconds
            .map(|queue| queue + a.1.estimated_cpu_seconds)
            .unwrap_or(f64::INFINITY);
    let other_time =
        b.1.estimated_queue_seconds
            .map(|queue| queue + b.1.estimated_cpu_seconds)
            .unwrap_or(f64::INFINITY);
    let error = a.2.known_upper().unwrap_or(f64::INFINITY);
    let other_error = b.2.known_upper().unwrap_or(f64::INFINITY);
    let base = match policy.objective {
        PlanObjective::MaxAccuracy => error
            .partial_cmp(&other_error)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.2.expected_abs_error
                    .unwrap_or(f64::INFINITY)
                    .partial_cmp(&b.2.expected_abs_error.unwrap_or(f64::INFINITY))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                b.2.known_confidence()
                    .unwrap_or(0.0)
                    .partial_cmp(&a.2.known_confidence().unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
        PlanObjective::MinCost => cost.cmp(&other_cost),
        PlanObjective::MaxPerformance | PlanObjective::MinTime => time
            .partial_cmp(&other_time)
            .unwrap_or(std::cmp::Ordering::Equal),
        PlanObjective::Balanced | PlanObjective::Custom => {
            let score = policy_score(&a.1, &a.2, weights, ranges).unwrap_or(f64::INFINITY);
            let other_score = policy_score(&b.1, &b.2, weights, ranges).unwrap_or(f64::INFINITY);
            score
                .partial_cmp(&other_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        }
    };
    base.then_with(|| cost.cmp(&other_cost))
        .then_with(|| {
            time.partial_cmp(&other_time)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .then_with(|| {
            error
                .partial_cmp(&other_error)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .then_with(|| a.0.cmp(&b.0))
}

fn select_policy_candidate<'a>(
    pool: &[&'a (String, ResourceEstimate, CandidateQuality, usize)],
    policy: &crate::request::ExecutionPolicy,
    weights: &ObjectiveWeights,
    ranges: &ScoreRanges,
) -> Result<&'a (String, ResourceEstimate, CandidateQuality, usize)> {
    pool.iter()
        .copied()
        .min_by(|a, b| candidate_order(a, b, policy, weights, ranges))
        .ok_or_else(|| {
            RuntimeError::backend_unavailable(
                "no Pareto-eligible candidate for the requested policy",
            )
        })
}

fn selection_trace(
    policy: &crate::request::ExecutionPolicy,
    candidates: &[(String, ResourceEstimate, CandidateQuality, usize)],
    selected: &str,
    trace: &mut Vec<String>,
) {
    if let Some((_, estimate, quality, _)) = candidates.iter().find(|(id, _, _, _)| id == selected)
    {
        trace.push(format!(
            "selected '{}' method={} total={:?}s cost={:?} upper_error={:?} confidence={:?} approx={}",
            selected,
            estimate.method.as_str(),
            estimate
                .estimated_queue_seconds
                .map(|queue| queue + estimate.estimated_cpu_seconds),
            estimate.estimated_cost_microusd,
            quality.known_upper(),
            quality.known_confidence(),
            matches!(
                estimate.method,
                BackendMethod::AerMps | BackendMethod::AerNoise
            )
        ));
        if policy.objective == PlanObjective::MaxAccuracy && quality.known_upper().is_none() {
            trace.push("max-accuracy selection with unknown quality was not allowed".to_string());
        }
        if quality.known_upper().is_none() {
            trace.push(
                "quality evidence is unknown for the selected candidate; no accuracy claim is made"
                    .to_string(),
            );
        }
    }
}

/// Validate result semantics before backend enumeration so invalid requests get
/// the correct typed error instead of being disguised as "no eligible backend".
fn validate_result_semantics(circuit: &Circuit, request: &ExecutionRequest) -> Result<()> {
    use crate::request::{DesiredResult, EstimationMode};
    match &request.desired {
        DesiredResult::Counts { .. } => {
            if circuit.clbits == 0 || !circuit.has_measurements() {
                return Err(RuntimeError::invalid(
                    "counts require explicit measurement operations (or an explicit measure_all)",
                ));
            }
        }
        DesiredResult::Expectation {
            observable,
            estimation,
        } => {
            if observable.num_qubits != circuit.qubits {
                return Err(RuntimeError::invalid(
                    "observable width does not match circuit width",
                ));
            }
            for instruction in &circuit.instructions {
                match instruction.op {
                    qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "expectation requests require a unitary preparation circuit without measurement, reset or classical control",
                        ))
                    }
                }
            }
            if let EstimationMode::FixedShot { shots, confidence } = estimation {
                if *shots == 0 || !(*confidence > 0.0 && *confidence < 1.0) {
                    return Err(RuntimeError::invalid(
                        "fixed-shot confidence and shot count are invalid",
                    ));
                }
            }
        }
        DesiredResult::StateVector => {
            for instruction in &circuit.instructions {
                match instruction.op {
                    qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "state-vector requests require a unitary-only circuit",
                        ))
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, MockBackend, MockFaults, Registry};
    use crate::capabilities::BackendCapabilities;
    use crate::request::{
        BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionRequest,
        PlanObjective,
    };
    use qrt_core::{Gate, PauliSum};
    use std::sync::Arc;

    fn now() -> u64 {
        1_700_000_000
    }

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    fn counts_request(shots: u64) -> ExecutionRequest {
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots });
        req.seed = Some(42);
        req
    }

    fn local_registry() -> Registry {
        Registry::local(&Limits::default(), now()).unwrap()
    }

    #[test]
    fn planner_selects_an_eligible_local_backend_and_explains() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let plan = planner
            .plan(&registry, &bell(), &counts_request(100), now())
            .unwrap();
        assert_eq!(plan.result_kind, "counts");
        assert_eq!(plan.seed, Some(42));
        assert!(!plan.is_expired(now()));
        assert!(plan.alternatives.len() >= 2);
        assert!(plan
            .alternatives
            .iter()
            .any(|c| c.eligible && c.backend == plan.backend));
        assert!(plan.decision_reason.contains(&plan.backend));
        assert_eq!(plan.hash().unwrap().len(), 64);
        let again = planner
            .plan(&registry, &bell(), &counts_request(100), now())
            .unwrap();
        assert_eq!(plan.hash().unwrap(), again.hash().unwrap());
    }

    #[test]
    fn forced_backend_is_honored_and_unknown_backends_fail() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(50);
        req.backend = BackendSelection::Id {
            id: "local-stabilizer".to_string(),
        };
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "local-stabilizer");
        assert_eq!(plan.method, crate::capabilities::BackendMethod::Stabilizer);
        let mut missing = counts_request(50);
        missing.backend = BackendSelection::Id {
            id: "does-not-exist".to_string(),
        };
        let err = planner
            .plan(&registry, &bell(), &missing, now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn hardware_mode_never_uses_a_simulator() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(10);
        req.policy.mode = ExecutionModePolicy::Hardware;
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn allowlist_is_a_hard_constraint() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(10);
        req.policy.backend_allowlist = vec!["not-registered".to_string()];
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn stale_capabilities_are_never_selected() {
        let old = now() - 100_000;
        let limits = Limits::default();
        let backend = crate::backend::LocalStateVectorBackend::new(limits, old).unwrap();
        let registry = Registry::new(vec![Arc::new(backend)]).unwrap();
        let planner = Planner::new(limits);
        let err = planner
            .plan(&registry, &bell(), &counts_request(10), now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn memory_budget_rejects_infeasible_circuits() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut c = Circuit::new(12, 12);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_rotation(Gate::Rz, 0, qrt_core::Expr::constant(0.1).unwrap())
            .unwrap();
        c.measure_all().unwrap();
        let mut req = counts_request(10);
        req.policy.max_memory_bytes = Some(1024);
        let err = planner.plan(&registry, &c, &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    fn mock_backend(
        limits: &Limits,
        id: &str,
        per_shot: u64,
        queue: f64,
        cost_known: bool,
    ) -> Arc<dyn Backend> {
        let mut caps = BackendCapabilities::mock_with_id(id, now(), per_shot, queue, 8, 1000);
        if !cost_known {
            caps.cost.per_shot_microusd = None;
        }
        Arc::new(MockBackend::new(caps, *limits, MockFaults::default()).unwrap())
    }

    #[test]
    fn min_cost_prefers_the_cheaper_mock_and_unknown_cost_fails_closed() {
        let limits = Limits::small_for_tests();
        let registry = Registry::new(vec![
            mock_backend(&limits, "mock-a", 10, 0.01, true),
            mock_backend(&limits, "mock-b", 1, 0.02, true),
        ])
        .unwrap();
        let planner = Planner::new(limits);
        let mut req = counts_request(100);
        req.policy.backend_allowlist = vec!["mock-a".to_string(), "mock-b".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        req.policy.objective = PlanObjective::MinCost;
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "mock-b");
        assert!(plan.mode_is_mock());

        let registry_unknown =
            Registry::new(vec![mock_backend(&limits, "mock-a", 10, 0.01, false)]).unwrap();
        let mut req_unknown = counts_request(100);
        req_unknown.policy.backend_allowlist = vec!["mock-a".to_string()];
        req_unknown.policy.max_provider_cost_microusd = Some(1_000_000);
        req_unknown.policy.objective = PlanObjective::MinCost;
        let err = planner
            .plan(&registry_unknown, &bell(), &req_unknown, now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn unknown_queue_rejects_time_objective_but_forced_backend_reports_unknown() {
        let limits = Limits::small_for_tests();
        let mut caps = BackendCapabilities::mock_with_id("mock-x", now(), 0, 0.0, 8, 1000);
        caps.queue.known = false;
        caps.queue.estimate_seconds = None;
        let registry = Registry::new(vec![Arc::new(
            MockBackend::new(caps, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        let planner = Planner::new(limits);
        let mut req = counts_request(10);
        req.policy.backend_allowlist = vec!["mock-x".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
        req.policy.objective = PlanObjective::MinCost;
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "mock-x");
        assert!(plan.resource.estimated_queue_seconds.is_none());
    }

    #[test]
    fn revalidation_detects_expiry_seed_and_changed_circuits() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let req = counts_request(10);
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        planner
            .revalidate(&plan, &registry, &bell(), &req, now() + 1)
            .unwrap();
        assert!(planner
            .revalidate(&plan, &registry, &bell(), &req, now() + 1000)
            .is_err());
        let mut changed = req.clone();
        changed.seed = Some(43);
        let err = planner
            .revalidate(&plan, &registry, &bell(), &changed, now() + 1)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
        let mut other = bell();
        other.add_gate(Gate::X, &[0]).unwrap();
        assert!(planner
            .revalidate(&plan, &registry, &other, &req, now() + 1)
            .is_err());
    }

    fn cache_config(max_entries: usize, ttl_seconds: u64) -> PlannerCacheConfig {
        PlannerCacheConfig {
            enabled: true,
            max_entries,
            max_bytes: 8 * 1024 * 1024,
            ttl_seconds,
            availability_ttl_seconds: 0,
        }
    }

    #[test]
    fn cache_hit_preserves_plan_hash_and_explanation() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let request = counts_request(100);
        let first = planner.plan(&registry, &bell(), &request, now()).unwrap();
        let second = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.hash().unwrap(), second.hash().unwrap());
        assert_eq!(first.decision_reason, second.decision_reason);
        assert_eq!(first.alternatives, second.alternatives);
        let stats = planner.cache_stats();
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
        assert!(stats.entries >= 1);
    }

    #[test]
    fn cache_misses_on_request_target_and_shots() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut request = counts_request(100);
        let first = planner.plan(&registry, &bell(), &request, now()).unwrap();
        request.seed = Some(43);
        let second = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_ne!(first.request_fingerprint, second.request_fingerprint);
        request.backend = BackendSelection::Id {
            id: "local-stabilizer".to_string(),
        };
        let third = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_eq!(third.backend, "local-stabilizer");
        let stats = planner.cache_stats();
        assert_eq!(stats.misses, 3);
        assert_eq!(stats.hits, 0);
    }

    #[test]
    fn cache_eviction_is_bounded_by_entries() {
        let registry = local_registry();
        let planner = Planner::with_cache_config(Limits::default(), cache_config(1, 300)).unwrap();
        let mut request = counts_request(100);
        planner.plan(&registry, &bell(), &request, now()).unwrap();
        request.desired = DesiredResult::Counts { shots: 101 };
        planner.plan(&registry, &bell(), &request, now()).unwrap();
        let stats = planner.cache_stats();
        assert_eq!(stats.entries, 1);
        assert!(stats.evictions >= 1);
        assert_eq!(stats.misses, 2);
    }

    #[test]
    fn cache_expiry_recomputes_instead_of_serving_an_old_entry() {
        let registry = local_registry();
        let planner = Planner::with_cache_config(Limits::default(), cache_config(8, 1)).unwrap();
        let request = counts_request(100);
        let first = planner.plan(&registry, &bell(), &request, now()).unwrap();
        let second = planner
            .plan(&registry, &bell(), &request, now() + 2)
            .unwrap();
        assert_eq!(first.input_hash, second.input_hash);
        let stats = planner.cache_stats();
        assert_eq!(stats.expired_entries, 1);
        assert_eq!(stats.misses, 2);
    }

    #[test]
    fn tampered_cache_entry_is_rejected_and_recomputed() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let request = counts_request(100);
        let first = planner.plan(&registry, &bell(), &request, now()).unwrap();
        {
            let mut cache = planner.cache.lock().unwrap();
            let key = cache.entries.keys().next().cloned().unwrap();
            cache.entries.get_mut(&key).unwrap().selected_backend = "tampered".to_string();
        }
        let second = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_eq!(first, second);
        let stats = planner.cache_stats();
        assert_eq!(stats.tamper_rejections, 1);
        assert_eq!(stats.hits, 0);
        assert_eq!(stats.misses, 2);
    }

    #[test]
    fn stale_capability_is_never_served_from_cache() {
        let limits = Limits::small_for_tests();
        let mut caps = BackendCapabilities::mock_with_id("mock-stale", now(), 1, 0.0, 8, 1000);
        caps.snapshot_ttl_seconds = 10;
        let registry = Registry::new(vec![Arc::new(
            MockBackend::new(caps, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        let planner = Planner::new(limits);
        let mut request = counts_request(10);
        request.policy.backend_allowlist = vec!["mock-stale".to_string()];
        request.policy.max_provider_cost_microusd = Some(1_000_000);
        planner.plan(&registry, &bell(), &request, now()).unwrap();
        let error = planner
            .plan(&registry, &bell(), &request, now() + 20)
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
        assert!(error.message.contains("stale"));
    }

    #[test]
    fn concurrent_requests_share_a_consistent_cache() {
        let registry = Arc::new(local_registry());
        let planner = Arc::new(Planner::new(Limits::default()));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let registry = registry.clone();
            let planner = planner.clone();
            handles.push(std::thread::spawn(move || {
                let request = counts_request(100);
                planner
                    .plan(&registry, &bell(), &request, now())
                    .unwrap()
                    .hash()
                    .unwrap()
            }));
        }
        let hashes: Vec<String> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert!(hashes.iter().all(|hash| hash == &hashes[0]));
        assert_eq!(hashes[0].len(), 64);
        let stats = planner.cache_stats();
        assert_eq!(stats.hits + stats.misses, 8);
        assert_eq!(stats.entries, 1);
    }

    #[test]
    fn tenant_policy_allowlists_do_not_cross_reuse() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut tenant_a = counts_request(100);
        tenant_a.policy.backend_allowlist = vec!["local-statevector".to_string()];
        let mut tenant_b = counts_request(100);
        tenant_b.policy.backend_allowlist = vec!["local-stabilizer".to_string()];
        let plan_a = planner.plan(&registry, &bell(), &tenant_a, now()).unwrap();
        let plan_b = planner.plan(&registry, &bell(), &tenant_b, now()).unwrap();
        assert_eq!(plan_a.backend, "local-statevector");
        assert_eq!(plan_b.backend, "local-stabilizer");
        let again_a = planner.plan(&registry, &bell(), &tenant_a, now()).unwrap();
        assert_eq!(plan_a, again_a);
        let stats = planner.cache_stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.misses, 2);
        assert_eq!(stats.hits, 1);
    }

    #[test]
    fn failed_budget_plans_are_not_cached_as_authorization() {
        let limits = Limits::small_for_tests();
        let registry =
            Registry::new(vec![mock_backend(&limits, "mock-price", 10, 0.01, true)]).unwrap();
        let planner = Planner::new(limits);
        let mut request = counts_request(100);
        request.policy.backend_allowlist = vec!["mock-price".to_string()];
        request.policy.max_provider_cost_microusd = Some(1);
        request.policy.objective = PlanObjective::MinCost;
        let error = planner
            .plan(&registry, &bell(), &request, now())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
        assert_eq!(planner.cache_stats().entries, 0);
        request.policy.max_provider_cost_microusd = Some(1_000_000);
        let plan = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_eq!(plan.backend, "mock-price");
        let stats = planner.cache_stats();
        assert_eq!(stats.misses, 2);
        assert_eq!(stats.entries, 1);
    }

    #[test]
    fn topology_and_snapshot_changes_change_the_registry_fingerprint() {
        let limits = Limits::small_for_tests();
        let mut full = BackendCapabilities::mock_with_id("mock-top", now(), 1, 0.0, 8, 1000);
        full.connectivity = crate::capabilities::Connectivity::Full;
        let mut line = full.clone();
        line.connectivity = crate::capabilities::Connectivity::Line;
        let registry_full = Registry::new(vec![Arc::new(
            MockBackend::new(full, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        let registry_line = Registry::new(vec![Arc::new(
            MockBackend::new(line, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        assert_ne!(
            registry_full.capabilities_fingerprint(),
            registry_line.capabilities_fingerprint()
        );
        let mut refreshed = registry_full.capability_snapshots();
        refreshed[0].snapshot_unix += 1;
        let changed = Registry::new(vec![Arc::new(
            MockBackend::new(refreshed.remove(0), limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        assert_ne!(
            registry_full.capabilities_fingerprint(),
            changed.capabilities_fingerprint()
        );
    }

    #[test]
    fn adaptive_expectation_plan_reserves_max_shots() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("Z", 1, None).unwrap(),
            estimation: EstimationMode::Adaptive {
                epsilon: 0.05,
                confidence: 0.95,
                max_shots: 5000,
                min_shots: 100,
                max_looks: 8,
            },
        });
        let plan = planner.plan(&registry, &c, &req, now()).unwrap();
        assert_eq!(plan.reservation.shots, 5000);
        assert_eq!(plan.backend, "local-statevector");
        assert_eq!(plan.resource.estimated_cost_microusd, Some(0));
    }

    fn policy_registry(limits: &Limits) -> Registry {
        Registry::new(vec![
            mock_backend(limits, "mock-fast", 10, 0.01, true),
            mock_backend(limits, "mock-cheap", 1, 0.02, true),
        ])
        .unwrap()
    }

    fn policy_request(objective: PlanObjective) -> ExecutionRequest {
        let mut request = counts_request(100);
        request.policy.objective = objective;
        request.policy.backend_allowlist = vec!["mock-fast".to_string(), "mock-cheap".to_string()];
        request.policy.max_provider_cost_microusd = Some(1_000_000);
        request
    }

    #[test]
    fn objectives_change_the_deterministic_choice_on_frozen_fixtures() {
        let limits = Limits::small_for_tests();
        let registry = policy_registry(&limits);
        let planner = Planner::new(limits);
        let performance = planner
            .plan(
                &registry,
                &bell(),
                &policy_request(PlanObjective::MaxPerformance),
                now(),
            )
            .unwrap();
        assert_eq!(performance.backend, "mock-fast");
        let cost = planner
            .plan(
                &registry,
                &bell(),
                &policy_request(PlanObjective::MinCost),
                now(),
            )
            .unwrap();
        assert_eq!(cost.backend, "mock-cheap");
        let balanced = planner
            .plan(
                &registry,
                &bell(),
                &policy_request(PlanObjective::Balanced),
                now(),
            )
            .unwrap();
        assert!(balanced.frontier.contains(&"mock-cheap".to_string()));
        assert!(balanced.frontier.contains(&"mock-fast".to_string()));
        assert_eq!(balanced.baseline_backend.as_deref(), Some("mock-fast"));
        assert!((balanced.normalized_weights.as_ref().unwrap().sum() - 1.0).abs() < 1e-12);
        let repeat = planner
            .plan(
                &registry,
                &bell(),
                &policy_request(PlanObjective::Balanced),
                now(),
            )
            .unwrap();
        assert_eq!(balanced.hash().unwrap(), repeat.hash().unwrap());
        assert_eq!(balanced.decision_trace, repeat.decision_trace);
        for candidate in balanced
            .alternatives
            .iter()
            .filter(|candidate| candidate.eligible)
        {
            assert!(candidate.frontier == (candidate.dominated_by.is_none()));
        }
        assert!(balanced
            .alternatives
            .iter()
            .find(|candidate| candidate.backend == balanced.backend)
            .map(|candidate| candidate.frontier || balanced.manual_selection)
            .unwrap_or(false));
    }

    #[test]
    fn custom_weights_are_normalized_and_validated() {
        let limits = Limits::small_for_tests();
        let registry = policy_registry(&limits);
        let planner = Planner::new(limits);
        let mut request = policy_request(PlanObjective::Custom);
        request.policy.custom_weights = Some(ObjectiveWeights::new(0.0, 0.0, 1.0).unwrap());
        let plan = planner.plan(&registry, &bell(), &request, now()).unwrap();
        assert_eq!(
            plan.normalized_weights.as_ref().unwrap(),
            &ObjectiveWeights {
                cost: 0.0,
                time: 0.0,
                quality: 1.0
            }
        );
        request.policy.custom_weights = Some(ObjectiveWeights {
            cost: f64::NAN,
            time: 1.0,
            quality: 0.0,
        });
        assert!(planner.plan(&registry, &bell(), &request, now()).is_err());
        assert!(ObjectiveWeights::new(0.0, 0.0, 0.0).is_err());
    }

    #[test]
    fn max_accuracy_refuses_unknown_quality_and_prefers_known_bounds() {
        let limits = Limits::small_for_tests();
        let registry = policy_registry(&limits);
        let planner = Planner::new(limits);
        let request = policy_request(PlanObjective::MaxAccuracy);
        let error = planner
            .plan(&registry, &bell(), &request, now())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
        assert!(error.message.contains("accuracy"));
        let local = local_registry();
        let mut local_request = policy_request(PlanObjective::MaxAccuracy);
        local_request.policy.backend_allowlist.clear();
        let plan = planner
            .plan(&local, &bell(), &local_request, now())
            .unwrap();
        assert!(plan.backend.starts_with("local-"));
        assert!(plan
            .alternatives
            .iter()
            .find(|candidate| candidate.backend == plan.backend)
            .and_then(|candidate| candidate.quality.as_ref())
            .and_then(|quality| quality.known_upper())
            .is_some());
    }

    #[test]
    fn allocation_policies_are_typed_and_only_single_is_executable() {
        let limits = Limits::small_for_tests();
        let registry = policy_registry(&limits);
        let planner = Planner::new(limits);
        let mut request = policy_request(PlanObjective::MinCost);
        request.policy.allocation = AllocationPolicy::Split;
        let error = planner
            .plan(&registry, &bell(), &request, now())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.message.contains("allocation"));
    }

    struct TestHardwareBackend {
        caps: crate::capabilities::BackendCapabilities,
    }

    impl Backend for TestHardwareBackend {
        fn capabilities(&self) -> &crate::capabilities::BackendCapabilities {
            &self.caps
        }
        fn supports(
            &self,
            circuit: &Circuit,
            request: &ExecutionRequest,
            limits: &Limits,
        ) -> Result<()> {
            crate::backend::check_support(&self.caps, circuit, request, limits)
        }
        fn estimate(
            &self,
            circuit: &Circuit,
            request: &ExecutionRequest,
            limits: &Limits,
            model: &CostModel,
        ) -> Result<ResourceEstimate> {
            model.estimate(circuit, request, &self.caps, limits)
        }
        fn execute(
            &self,
            _circuit: &Circuit,
            _request: &ExecutionRequest,
            _context: &crate::backend::ExecuteContext,
        ) -> Result<qrt_core::ExecutionOutcome> {
            Err(RuntimeError::unsupported(
                "test hardware backend is planning-only",
            ))
        }
    }

    fn hardware_registry(limits: &Limits) -> Registry {
        let mut caps = crate::capabilities::BackendCapabilities::mock_with_id(
            "provider-fixture",
            now(),
            10,
            0.01,
            8,
            1000,
        );
        caps.kind = BackendKind::Hardware;
        caps.live = true;
        caps.vendor = Some("fixture".to_string());
        caps.evidence_class = crate::capabilities::EvidenceClass::OfflineFixture;
        caps.cost.per_shot_microusd = Some(10);
        caps.validate().unwrap();
        let mut registry = Registry::local(limits, now()).unwrap();
        registry
            .register(Arc::new(TestHardwareBackend { caps }))
            .unwrap();
        registry
    }

    #[test]
    fn scope_is_a_hard_filter_and_manual_override_cannot_bypass_it() {
        let limits = Limits::small_for_tests();
        let registry = hardware_registry(&limits);
        let planner = Planner::new(limits);
        let mut qpu = counts_request(10);
        qpu.policy.mode = ExecutionModePolicy::Hardware;
        qpu.policy.scope = ExecutionScope::QpuOnly;
        qpu.policy.objective = PlanObjective::MinCost;
        qpu.policy.max_provider_cost_microusd = Some(1_000_000);
        let plan = planner.plan(&registry, &bell(), &qpu, now()).unwrap();
        assert_eq!(plan.backend, "provider-fixture");
        assert_eq!(plan.scope, ExecutionScope::QpuOnly);
        let mut forced_local = qpu.clone();
        forced_local.backend = BackendSelection::Id {
            id: "local-statevector".to_string(),
        };
        let error = planner
            .plan(&registry, &bell(), &forced_local, now())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
        let mut local = counts_request(10);
        local.policy.mode = ExecutionModePolicy::Either;
        local.policy.scope = ExecutionScope::LocalOnly;
        local.policy.objective = PlanObjective::MinCost;
        local.policy.max_provider_cost_microusd = Some(1_000_000);
        let plan = planner.plan(&registry, &bell(), &local, now()).unwrap();
        assert!(plan.backend.starts_with("local-"));
        assert!(plan
            .alternatives
            .iter()
            .any(|candidate| candidate.backend == "provider-fixture" && !candidate.eligible));
        let mut no_qpu = qpu.clone();
        no_qpu.policy.mode = ExecutionModePolicy::Hardware;
        no_qpu.policy.backend_allowlist = Vec::new();
        let empty = Registry::local(&limits, now()).unwrap();
        let error = planner.plan(&empty, &bell(), &no_qpu, now()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
    }

    fn oracle_estimate(cost: u64, time: f64) -> ResourceEstimate {
        ResourceEstimate {
            model_version: "oracle".to_string(),
            method: BackendMethod::MockStateVector,
            qubits: 2,
            state_bytes: Some(1024),
            tableau_bytes: None,
            shots_reserved: 10,
            estimated_queue_seconds: Some(0.0),
            estimated_cpu_seconds: time,
            estimated_cost_microusd: Some(cost),
            uncertainty: "hand-computed test fixture".to_string(),
        }
    }

    fn oracle_quality(error: f64) -> CandidateQuality {
        CandidateQuality {
            exact: error == 0.0,
            expected_abs_error: Some(error),
            upper_abs_error: Some(error),
            confidence: Some(0.99),
            numerical_error: Some(error),
            hard_bound: false,
            evidence_provenance: "hand-computed test oracle".to_string(),
            evidence_class: EvidenceClass::SyntheticReplay,
            evidence_source: "oracle".to_string(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn small_exhaustive_policy_oracle_matches_hand_computed_and_finds_no_dominated_selection() {
        let candidates: Vec<(String, ResourceEstimate, CandidateQuality, usize)> = vec![
            (
                "a".to_string(),
                oracle_estimate(0, 1.0),
                oracle_quality(0.10),
                0,
            ),
            (
                "b".to_string(),
                oracle_estimate(10, 0.1),
                oracle_quality(0.05),
                1,
            ),
            (
                "c".to_string(),
                oracle_estimate(5, 0.5),
                oracle_quality(0.01),
                2,
            ),
        ];
        let ranges = ScoreRanges::from(&candidates);
        let hand = [
            (PlanObjective::MinCost, "a"),
            (PlanObjective::MaxPerformance, "b"),
            (PlanObjective::MaxAccuracy, "c"),
        ];
        for (objective, expected) in hand {
            let policy = crate::request::ExecutionPolicy {
                objective,
                ..crate::request::ExecutionPolicy::default()
            };
            let weights = policy.normalized_weights().unwrap();
            let pool: Vec<&(String, ResourceEstimate, CandidateQuality, usize)> =
                candidates.iter().collect();
            let selected = select_policy_candidate(&pool, &policy, &weights, &ranges).unwrap();
            assert_eq!(
                selected.0, expected,
                "hand-computed objective {objective:?}"
            );
        }
        let custom = crate::request::ExecutionPolicy {
            objective: PlanObjective::Custom,
            custom_weights: Some(ObjectiveWeights::new(1.0, 1.0, 0.0).unwrap()),
            ..crate::request::ExecutionPolicy::default()
        };
        let weights = custom.normalized_weights().unwrap();
        let pool: Vec<&(String, ResourceEstimate, CandidateQuality, usize)> =
            candidates.iter().collect();
        let selected = select_policy_candidate(&pool, &custom, &weights, &ranges).unwrap();
        assert_eq!(selected.0, "c");
        let points = pareto_points(&candidates);
        let frontier = crate::adaptive_planner::pareto_frontier(&points);
        let frontier_ids: Vec<&str> = frontier
            .iter()
            .map(|point| point.candidate.as_str())
            .collect();
        assert!(frontier_ids.contains(&"a"));
        assert!(frontier_ids.contains(&"b"));
        assert!(frontier_ids.contains(&"c"));
        let mut combinations = 0usize;
        for cost in [0.0, 1.0, 2.0] {
            for time in [0.0, 1.0, 2.0] {
                for quality in [0.0, 1.0, 2.0] {
                    if cost == 0.0 && time == 0.0 && quality == 0.0 {
                        continue;
                    }
                    combinations += 1;
                    let policy = crate::request::ExecutionPolicy {
                        objective: PlanObjective::Custom,
                        custom_weights: Some(ObjectiveWeights::new(cost, time, quality).unwrap()),
                        ..crate::request::ExecutionPolicy::default()
                    };
                    let weights = policy.normalized_weights().unwrap();
                    let selected =
                        select_policy_candidate(&pool, &policy, &weights, &ranges).unwrap();
                    let selected_point = pareto_point(&selected.0, &selected.1, &selected.2);
                    assert!(
                        !candidates.iter().any(|(id, estimate, quality, _)| {
                            let other = pareto_point(id, estimate, quality);
                            other.candidate != selected_point.candidate
                                && crate::adaptive_planner::dominates(&other, &selected_point)
                        }),
                        "custom weights {cost}/{time}/{quality} selected dominated candidate {}",
                        selected.0
                    );
                    if cost > 0.0 && time > 0.0 && quality > 0.0 {
                        assert!(frontier_ids.contains(&selected.0.as_str()));
                    }
                }
            }
        }
        assert_eq!(combinations, 26);
    }
    #[test]
    fn legacy_plan_schema_deserializes_with_defaults() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let plan = planner
            .plan(&registry, &bell(), &counts_request(10), now())
            .unwrap();
        let mut value = serde_json::to_value(&plan).unwrap();
        value["schema_version"] = serde_json::json!(1);
        for key in [
            "router_version",
            "policy_schema_version",
            "policy_hash",
            "objective",
            "allocation",
            "scope",
            "manual_selection",
            "normalized_weights",
            "baseline_backend",
            "baseline_reason",
            "frontier",
            "decision_trace",
        ] {
            value.as_object_mut().unwrap().remove(key);
        }
        for candidate in value["alternatives"].as_array_mut().unwrap() {
            for key in [
                "scope",
                "memory_bytes",
                "resource_fit",
                "quality",
                "selection_score",
                "frontier",
                "dominated_by",
                "notes",
            ] {
                candidate.as_object_mut().unwrap().remove(key);
            }
        }
        let legacy: ExecutionPlan = serde_json::from_value(value).unwrap();
        planner
            .revalidate(&legacy, &registry, &bell(), &counts_request(10), now())
            .unwrap();
    }
}
