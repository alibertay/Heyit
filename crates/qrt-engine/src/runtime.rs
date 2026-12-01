//! High-level runtime orchestration: bind, plan, revalidate, execute, durably
//! record lifecycle events, reconcile ambiguous submissions and return typed
//! results with truthful provenance.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use qrt_core::{
    CancelToken, Circuit, ErrorKind, ExecutionOutcome, JobId, Limits, Result, RuntimeError,
};

use crate::admission::{ProviderReconcileReport, ReconcileContext};
use crate::analyze::{analyze, Analysis};
use crate::backend::{Backend, ExecuteContext, Registry};
use crate::compiler::Compiled;
use crate::lifecycle::{JobRecord, JobState, NewJob};
use crate::planner::{ExecutionPlan, PlanProfile, Planner, PlannerCacheStats};
use crate::request::{AllocationPolicy, BackendSelection, DesiredResult, ExecutionRequest};
use crate::split::{
    execute_split, plan_whole_shot_split, target_from_capabilities, CompiledLayout,
    ParentSplitPlan, SplitExecution, SplitPlanInput,
};
use crate::store::Store;
use crate::time::{now_unix, Clock, SystemClock};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendInfo {
    pub capabilities: crate::capabilities::BackendCapabilities,
    pub available: bool,
    pub availability_reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorReport {
    pub runtime_version: String,
    pub compiler_version: String,
    pub rust_version: String,
    pub asm_kernel_enabled: bool,
    pub rng_algorithm: String,
    pub limits: Limits,
    pub store_configured: bool,
    pub store_recovered_unknown: Option<u64>,
    pub backends: Vec<BackendInfo>,
    pub optional_capabilities: Vec<crate::backend::DiscoveryEntry>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedJob {
    pub original: Circuit,
    pub bound: Circuit,
    pub compiled: Compiled,
    pub request: ExecutionRequest,
    pub plan: ExecutionPlan,
    pub plan_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunReport {
    pub job_id: Option<String>,
    pub plan: ExecutionPlan,
    pub plan_hash: String,
    pub outcome: ExecutionOutcome,
    pub recovered_from_unknown: bool,
}

pub struct QrtRuntime {
    limits: Limits,
    registry: Registry,
    planner: Planner,
    store: Option<Arc<Store>>,
    clock: Arc<dyn Clock>,
    recovered_unknown: u64,
    owner_id: String,
}

fn runtime_owner_id() -> String {
    format!(
        "qrt-{}-{}",
        std::process::id(),
        JobId::generate().as_str().trim_start_matches("job-")
    )
}

fn runtime_registry(limits: &Limits, now: u64) -> Result<Registry> {
    match crate::providers::configured_registry(limits, now, None) {
        Ok(with) => Ok(with.registry),
        Err(error)
            if error.details.get("provider_code").map(String::as_str) == Some("NOT_CONFIGURED") =>
        {
            Registry::local_v2(limits, now)
        }
        Err(error) => Err(error),
    }
}

impl QrtRuntime {
    pub fn new(limits: Limits) -> Result<Self> {
        let now = now_unix();
        let registry = runtime_registry(&limits, now)?;
        Ok(Self {
            planner: Planner::new(limits),
            limits,
            registry,
            store: None,
            clock: Arc::new(SystemClock),
            recovered_unknown: 0,
            owner_id: runtime_owner_id(),
        })
    }

    pub fn with_store(limits: Limits, path: &Path) -> Result<Self> {
        let now = now_unix();
        let registry = runtime_registry(&limits, now)?;
        let store = Arc::new(Store::open(path)?);
        let recovery = store.recover()?;
        Ok(Self {
            planner: Planner::new(limits),
            limits,
            registry,
            store: Some(store),
            clock: Arc::new(SystemClock),
            recovered_unknown: recovery.unknown_after_restart,
            owner_id: runtime_owner_id(),
        })
    }

    pub fn from_parts(
        limits: Limits,
        registry: Registry,
        store: Option<Arc<Store>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            planner: Planner::new(limits),
            limits,
            registry,
            store,
            clock,
            recovered_unknown: 0,
            owner_id: runtime_owner_id(),
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut Registry {
        &mut self.registry
    }

    pub fn store(&self) -> Option<Arc<Store>> {
        self.store.clone()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub fn set_plan_ttl_seconds(&mut self, seconds: u64) {
        self.planner.plan_ttl_seconds = seconds.max(1);
    }

    pub fn analyze(&self, circuit: &Circuit) -> Result<Analysis> {
        analyze(circuit, &self.limits)
    }

    pub fn analyze_qasm(&self, source: &str) -> Result<(Circuit, Analysis)> {
        let circuit = qrt_core::qasm::parse_qasm_with_limits(source, &self.limits)?;
        let analysis = self.analyze(&circuit)?;
        Ok((circuit, analysis))
    }

    /// Typed backend profiles with actual availability, price quote, snapshot
    /// freshness, calibration metadata and evidence class. This is planning
    /// evidence, never authorization or admission.
    pub fn backend_profiles(&self, shots: u64) -> Vec<crate::capabilities::BackendProfile> {
        self.registry.backend_profiles(shots, self.clock.now_unix())
    }

    pub fn backends(&self) -> Vec<BackendInfo> {
        self.registry
            .list()
            .iter()
            .map(|backend| {
                let availability = backend.availability();
                BackendInfo {
                    capabilities: backend.capabilities().clone(),
                    available: availability.available,
                    availability_reason: availability.reason,
                }
            })
            .collect()
    }

    pub fn doctor(&self) -> DoctorReport {
        DoctorReport {
            runtime_version: qrt_core::RUNTIME_VERSION.to_string(),
            compiler_version: crate::compiler::COMPILER_VERSION.to_string(),
            rust_version: option_env!("RUSTC_VERSION")
                .unwrap_or("unknown")
                .to_string(),
            asm_kernel_enabled: qrt_sim::asm_kernel::enabled(),
            rng_algorithm: qrt_sim::RNG_ALGORITHM.to_string(),
            limits: self.limits,
            store_configured: self.store.is_some(),
            store_recovered_unknown: Some(self.recovered_unknown),
            backends: self.backends(),
            optional_capabilities: crate::backend::discover_optional(),
            notes: vec![
                "No GPU or live provider capability is claimed without evidence.".to_string(),
                "Doctor output contains no credentials or environment dumps.".to_string(),
                "Local simulation fees are zero; electricity and equipment costs are excluded."
                    .to_string(),
            ],
        }
    }

    /// Resolve the seed, bind parameters, plan and compile without creating a job
    /// or performing any side effect. The compiled artifact comes from the same
    /// planner evaluation instead of being compiled a second time.
    pub fn prepare_job(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
    ) -> Result<PreparedJob> {
        Ok(self.prepare_job_profiled(circuit, request)?.0)
    }

    /// Prepare a job and return the planner stage profile. The profile does not
    /// alter the plan or its hash.
    pub fn prepare_job_profiled(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
    ) -> Result<(PreparedJob, PlanProfile)> {
        circuit.validate(&self.limits)?;
        request.validate(&self.limits)?;
        let bound = circuit.bind(&request.bindings)?;
        bound.validate(&self.limits)?;
        let mut request = request.clone();
        if request.seed.is_none() {
            request.seed = Some(generate_seed());
        }
        let now = self.clock.now_unix();
        let (plan, compiled, mut profile) =
            self.planner
                .plan_detailed(&self.registry, &bound, &request, now)?;
        let plan_hash_started = std::time::Instant::now();
        let plan_hash = plan.hash()?;
        profile.counters.plan_hashes = profile.counters.plan_hashes.saturating_add(1);
        let elapsed = u64::try_from(plan_hash_started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        profile.stages.assembly_and_hash_nanos = profile
            .stages
            .assembly_and_hash_nanos
            .saturating_add(elapsed);
        profile.stages.total_nanos = profile.stages.total_nanos.saturating_add(elapsed);
        Ok((
            PreparedJob {
                original: circuit.clone(),
                bound,
                compiled,
                request,
                plan,
                plan_hash,
            },
            profile,
        ))
    }

    /// Pure planning without compiling a second artifact or serializing a plan
    /// hash. No job, reservation or provider call is created.
    pub fn plan(&self, circuit: &Circuit, request: &ExecutionRequest) -> Result<ExecutionPlan> {
        circuit.validate(&self.limits)?;
        request.validate(&self.limits)?;
        let bound = circuit.bind(&request.bindings)?;
        bound.validate(&self.limits)?;
        let mut request = request.clone();
        if request.seed.is_none() {
            request.seed = Some(generate_seed());
        }
        let now = self.clock.now_unix();
        self.planner.plan(&self.registry, &bound, &request, now)
    }

    /// Build a versioned whole-shot parent/child plan. The target backend is
    /// selected by the same router used for single-backend execution, then each
    /// child receives an exact shot budget and deterministic distinct seed.
    pub fn plan_split(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        child_shots: &[u64],
    ) -> Result<ParentSplitPlan> {
        circuit.validate(&self.limits)?;
        request.validate(&self.limits)?;
        if matches!(request.policy.allocation, AllocationPolicy::Single) {
            return Err(RuntimeError::invalid(
                "split planning requires allocation split or noise_aware_split",
            ));
        }
        let bound = circuit.bind(&request.bindings)?;
        bound.validate(&self.limits)?;
        let mut request = request.clone();
        if request.seed.is_none() {
            request.seed = Some(generate_seed());
        }
        let seed = request
            .seed
            .ok_or_else(|| RuntimeError::internal("split seed was not resolved"))?;
        let probe_shots = child_shots
            .iter()
            .copied()
            .max()
            .ok_or_else(|| RuntimeError::invalid("split plan requires child shot budgets"))?;
        let mut probe = request.clone();
        probe.desired = DesiredResult::Counts { shots: probe_shots };
        probe.policy.allocation = AllocationPolicy::Single;
        let now = self.clock.now_unix();
        let (selected, compiled, _) =
            self.planner
                .plan_detailed(&self.registry, &bound, &probe, now)?;
        let caps = self
            .registry
            .get(&selected.backend)
            .map(|backend| backend.capabilities().clone())
            .ok_or_else(|| RuntimeError::internal("selected split backend disappeared"))?;
        if !caps.supports_result("counts") {
            return Err(RuntimeError::unsupported(
                "selected split target does not support counts",
            ));
        }
        let target = target_from_capabilities(&caps);
        let layout = CompiledLayout {
            compiled_hash: qrt_core::hash_circuit(&compiled.circuit),
            qubit_map: (0..bound.qubits).collect(),
            clbit_map: (0..bound.clbits).collect(),
            output_bit_order: qrt_core::BIT_ORDER.to_string(),
            measurement_basis: "z".to_string(),
        };
        let replayable = matches!(caps.kind, qrt_core::BackendKind::Simulator);
        plan_whole_shot_split(SplitPlanInput {
            circuit: &bound,
            request: &request,
            target,
            layout,
            child_shots: child_shots.to_vec(),
            seed,
            now_unix: now,
            replayable,
        })
    }

    /// Plan and execute a whole-shot split through the common runtime. Every
    /// child is an independent full-circuit job; results are pooled only after
    /// identity, mapping, seed and shot verification.
    pub fn run_split(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        child_shots: &[u64],
    ) -> Result<SplitExecution> {
        let plan = self.plan_split(circuit, request, child_shots)?;
        let bound = circuit.bind(&request.bindings)?;
        let mut base = request.clone();
        if base.seed.is_none() {
            base.seed = Some(plan.parent_seed);
        }
        execute_split(self, &bound, &plan, &base, &CancelToken::new())
    }

    /// Execute an already prepared plan after the same revalidation used by
    /// `run`. This is the in-process benchmark/embedding path; it does not create
    /// a durable job or grant any provider authorization.
    pub fn run_prepared(
        &self,
        prepared: &PreparedJob,
        cancel: CancelToken,
    ) -> Result<ExecutionOutcome> {
        self.execute_direct(prepared, cancel)
    }

    pub fn planner_cache_stats(&self) -> PlannerCacheStats {
        self.planner.cache_stats()
    }

    pub fn set_planner_cache_enabled(&self, enabled: bool) {
        self.planner.set_cache_enabled(enabled);
    }

    pub fn clear_planner_cache(&self) {
        self.planner.clear_cache();
    }

    /// Create a durable job record for a prepared plan and enqueue it. This is
    /// used by the synchronous runner and by the local worker service.
    pub fn record_job(&self, prepared: &PreparedJob) -> Result<JobId> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::storage("a durable store is not configured for this runtime")
        })?;
        let id = JobId::generate();
        let now = self.clock.now_unix();
        store.create_job(&NewJob {
            id: id.clone(),
            request_fingerprint: prepared.plan.request_fingerprint.clone(),
            input_hash: prepared.plan.input_hash.clone(),
            created_unix: now,
            reserved_cost_microusd: prepared.plan.reservation.cost_microusd,
            seed: prepared.request.seed,
        })?;
        store.transition(
            id.as_str(),
            JobState::Validated,
            now,
            "request_validated",
            None,
        )?;
        store.attach_plan(
            id.as_str(),
            &prepared.plan_hash,
            &prepared.plan.backend,
            prepared.plan.reservation.cost_microusd,
            now,
        )?;
        let _ = store.save_plan_snapshot(id.as_str(), &prepared.plan, now);
        Ok(id)
    }

    pub fn job_plan_snapshot(&self, job_id: &str) -> Result<Option<ExecutionPlan>> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .load_plan_snapshot(job_id)
    }

    /// Build a QEA record for a durable job from its lifecycle ledger, stored
    /// plan snapshot, provider attempt and budget entry. Unknown/partial fields
    /// stay explicit. Tenant identity is required for the observation contract.
    pub fn qea_job(&self, job_id: &str, tenant: &str) -> Result<crate::qea::QeaRecord> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("QEA requires the durable job ledger"))?;
        let record = store.get_job(job_id)?;
        let plan = store.load_plan_snapshot(job_id)?;
        let budget = store.provider_budget_entry(job_id)?;
        let attempt = store.load_provider_attempt_by_job(job_id)?;
        crate::qea::build_qea(crate::qea::QeaInput {
            job: &record,
            tenant,
            plan: plan.as_ref(),
            budget: budget.as_ref(),
            attempt: attempt.as_ref(),
        })
    }

    /// Build per-child QEA records for a split execution. This is an observation
    /// surface, not a second execution path.
    pub fn qea_split(
        &self,
        execution: &crate::split::SplitExecution,
        tenant: &str,
    ) -> Result<Vec<crate::qea::QeaRecord>> {
        crate::qea::build_split_child_qea(execution, tenant, self.clock.now_unix())
    }

    pub fn enqueue_job(&self, id: &JobId) -> Result<()> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::storage("a durable store is not configured for this runtime")
        })?;
        store.enqueue(id.as_str(), self.clock.now_unix())
    }

    /// Execute a job that is already Planned or Queued in the durable store.
    /// Revalidates the plan, performs bounded watchdog/cancellation polling, and
    /// commits a fenced result or a typed failure.
    pub fn execute_recorded(
        &self,
        prepared: &PreparedJob,
        job_id: &JobId,
        external_cancel: CancelToken,
    ) -> Result<RunReport> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::storage("a durable store is not configured for this runtime")
        })?;
        let record = store.get_job(job_id.as_str())?;
        if record.state.is_terminal() {
            return Err(RuntimeError::invalid(format!(
                "job is already terminal: {}",
                record.state.as_str()
            )));
        }
        if record.state == JobState::CancellationRequested {
            store.transition(
                job_id.as_str(),
                JobState::Cancelled,
                self.clock.now_unix(),
                "cancelled_before_dispatch",
                None,
            )?;
            return Err(RuntimeError::cancelled("job cancelled before dispatch"));
        }
        if record.state == JobState::Planned {
            store.enqueue(job_id.as_str(), self.clock.now_unix())?;
        }
        let attempt_id = format!(
            "att-{}",
            JobId::generate().as_str().trim_start_matches("job-")
        );
        store.begin_attempt(job_id.as_str(), &attempt_id, None, self.clock.now_unix())?;
        store.mark_running(job_id.as_str(), self.clock.now_unix())?;
        store.acquire_job_lease(
            job_id.as_str(),
            &self.owner_id,
            self.clock.now_unix().saturating_add(30),
        )?;

        let provider_data = match crate::providers::execution_data_for_request(
            &prepared.request,
            &prepared.plan.request_fingerprint,
            self.store.clone(),
            Some(job_id.as_str()),
        ) {
            Ok(data) => data,
            Err(error) => {
                let _ = store.commit_failure(
                    job_id.as_str(),
                    &attempt_id,
                    &error,
                    self.clock.now_unix(),
                );
                return Err(error);
            }
        };

        let now = self.clock.now_unix();
        if let Err(e) = self.planner.revalidate(
            &prepared.plan,
            &self.registry,
            &prepared.bound,
            &prepared.request,
            now,
        ) {
            let _ = store.commit_failure(job_id.as_str(), &attempt_id, &e, now);
            return Err(e);
        }

        let cancel = external_cancel.clone();
        let deadline = prepared
            .request
            .policy
            .max_wall_seconds
            .map(|s| now.saturating_add(s));
        let context = ExecuteContext {
            seed: prepared.request.seed.ok_or_else(|| {
                RuntimeError::internal("prepared request is missing a resolved seed")
            })?,
            attempt_id: attempt_id.clone(),
            plan_hash: prepared.plan_hash.clone(),
            started_unix: now,
            deadline_unix: deadline,
            cancel: cancel.clone(),
            clock: self.clock.clone(),
            provider: provider_data,
        };
        let backend = self.registry.get(&prepared.plan.backend).ok_or_else(|| {
            RuntimeError::backend_unavailable("planned backend is not registered")
        })?;
        let mut timed_out = false;
        let result = self.run_with_watchdog(
            &backend,
            prepared,
            &context,
            Some(job_id),
            deadline,
            &cancel,
            &mut timed_out,
        );
        if timed_out {
            let error = RuntimeError::timeout("local wall-clock deadline exceeded");
            let _ =
                store.commit_failure(job_id.as_str(), &attempt_id, &error, self.clock.now_unix());
            return Err(error);
        }
        match result {
            Ok(mut outcome) => {
                normalize_provenance(&mut outcome, prepared)?;
                match store.commit_result(
                    job_id.as_str(),
                    &attempt_id,
                    &outcome,
                    self.clock.now_unix(),
                ) {
                    Ok(_) => Ok(RunReport {
                        job_id: Some(job_id.as_str().to_string()),
                        plan: prepared.plan.clone(),
                        plan_hash: prepared.plan_hash.clone(),
                        outcome,
                        recovered_from_unknown: false,
                    }),
                    Err(e) => Err(e),
                }
            }
            Err(error) if error.kind == ErrorKind::UnknownSubmission => {
                let _ = store.commit_failure(
                    job_id.as_str(),
                    &attempt_id,
                    &error,
                    self.clock.now_unix(),
                );
                let persisted = store.load_provider_attempt(&attempt_id).ok().flatten();
                let reconcile_context = ReconcileContext {
                    store: Some(store.clone()),
                    provider_attempt: persisted,
                    budget_cap_microusd: 0,
                };
                match backend.reconcile(&attempt_id, &reconcile_context) {
                    Ok(Some(mut outcome)) => {
                        normalize_provenance(&mut outcome, prepared)?;
                        store.reconcile(
                            job_id.as_str(),
                            &attempt_id,
                            &outcome,
                            self.clock.now_unix(),
                        )?;
                        Ok(RunReport {
                            job_id: Some(job_id.as_str().to_string()),
                            plan: prepared.plan.clone(),
                            plan_hash: prepared.plan_hash.clone(),
                            outcome,
                            recovered_from_unknown: true,
                        })
                    }
                    _ => Err(error),
                }
            }
            Err(error) => {
                let _ = store.commit_failure(
                    job_id.as_str(),
                    &attempt_id,
                    &error,
                    self.clock.now_unix(),
                );
                Err(error)
            }
        }
    }

    /// Execute without creating a durable job (SDK quick path and `qrt plan`-free
    /// local runs). The plan is still revalidated before dispatch.
    pub fn execute_direct(
        &self,
        prepared: &PreparedJob,
        external_cancel: CancelToken,
    ) -> Result<ExecutionOutcome> {
        let provider_data = crate::providers::execution_data_for_request(
            &prepared.request,
            &prepared.plan.request_fingerprint,
            self.store.clone(),
            None,
        )?;
        let now = self.clock.now_unix();
        self.planner.revalidate(
            &prepared.plan,
            &self.registry,
            &prepared.bound,
            &prepared.request,
            now,
        )?;
        let deadline = prepared
            .request
            .policy
            .max_wall_seconds
            .map(|s| now.saturating_add(s));
        let context = ExecuteContext {
            seed: prepared.request.seed.ok_or_else(|| {
                RuntimeError::internal("prepared request is missing a resolved seed")
            })?,
            attempt_id: format!(
                "direct-{}",
                JobId::generate().as_str().trim_start_matches("job-")
            ),
            plan_hash: prepared.plan_hash.clone(),
            started_unix: now,
            deadline_unix: deadline,
            cancel: external_cancel.clone(),
            clock: self.clock.clone(),
            provider: provider_data,
        };
        let backend = self.registry.get(&prepared.plan.backend).ok_or_else(|| {
            RuntimeError::backend_unavailable("planned backend is not registered")
        })?;
        let mut timed_out = false;
        let result = self.run_with_watchdog(
            &backend,
            prepared,
            &context,
            None,
            deadline,
            &external_cancel,
            &mut timed_out,
        );
        if timed_out {
            return Err(RuntimeError::timeout("local wall-clock deadline exceeded"));
        }
        let mut outcome = result?;
        normalize_provenance(&mut outcome, prepared)?;
        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_with_watchdog(
        &self,
        backend: &Arc<dyn Backend>,
        prepared: &PreparedJob,
        context: &ExecuteContext,
        job_id: Option<&JobId>,
        deadline: Option<u64>,
        cancel: &CancelToken,
        timed_out: &mut bool,
    ) -> Result<ExecutionOutcome> {
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| -> Result<ExecutionOutcome> {
            let circuit = &prepared.compiled.circuit;
            let request = &prepared.request;
            let ctx = context;
            scope.spawn(move || {
                let result = backend.execute(circuit, request, ctx);
                let _ = tx.send(result);
            });
            let mut last_lease_renew = self.clock.now_unix();
            loop {
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(result) => return result,
                    Err(RecvTimeoutError::Timeout) => {
                        let now = self.clock.now_unix();
                        if let (Some(job_id), Some(store)) = (job_id, self.store.as_ref()) {
                            if now >= last_lease_renew.saturating_add(5) {
                                let _ = store.renew_job_lease(
                                    job_id.as_str(),
                                    &self.owner_id,
                                    now.saturating_add(30),
                                );
                                last_lease_renew = now;
                            }
                        }
                        if cancel.is_cancelled() {
                            continue;
                        }
                        if let Some(deadline) = deadline {
                            if now >= deadline {
                                *timed_out = true;
                                cancel.cancel();
                            }
                        }
                        if let Some(job_id) = job_id {
                            if let Some(store) = &self.store {
                                if store.cancel_requested(job_id.as_str()).unwrap_or(false) {
                                    cancel.cancel();
                                }
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(RuntimeError::internal(
                            "execution worker disappeared without a result",
                        ))
                    }
                }
            }
        })
    }

    /// Synchronous end-user run. Uses the durable store when configured and
    /// returns the job id alongside the typed outcome and plan.
    pub fn run(&self, circuit: &Circuit, request: &ExecutionRequest) -> Result<RunReport> {
        let prepared = self.prepare_job(circuit, request)?;
        if self.store.is_some() {
            let id = self.record_job(&prepared)?;
            self.enqueue_job(&id)?;
            self.execute_recorded(&prepared, &id, CancelToken::new())
        } else {
            let outcome = self.execute_direct(&prepared, CancelToken::new())?;
            Ok(RunReport {
                job_id: None,
                plan: prepared.plan.clone(),
                plan_hash: prepared.plan_hash.clone(),
                outcome,
                recovered_from_unknown: false,
            })
        }
    }

    /// Common reconciliation path for a durable job with provider evidence.
    /// Never resubmits. Late results after a terminal local timeout/cancel are
    /// recorded as operator-visible incidents without overwriting the local
    /// result; unknown submissions remain unresolved rather than failed.
    pub fn reconcile_job(&self, job_id: &str) -> Result<ProviderReconcileReport> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::storage("provider reconciliation requires the durable store")
        })?;
        let record = store.get_job(job_id)?;
        let attempt = match store.load_provider_attempt_by_job(job_id)? {
            Some(attempt) => attempt,
            None => {
                let mut report = ProviderReconcileReport::new("NOT_PROVIDER_JOB");
                report.job_id = Some(job_id.to_string());
                report.notes.push(
                    "no durable provider attempt is associated with this job; nothing was submitted"
                        .to_string(),
                );
                return Ok(report);
            }
        };
        let mut report = ProviderReconcileReport::new("UNKNOWN");
        report.job_id = Some(job_id.to_string());
        report.provider = Some(attempt.provider.clone());
        report.attempt_id = Some(attempt.attempt_id.clone());
        report.external_id = attempt.external_id.clone();
        report.budget_reserved_microusd = store
            .provider_budget_entry(job_id)?
            .filter(|entry| entry.state == "reserved" || entry.state == "uncertain")
            .map(|entry| entry.reserved_microusd);

        if record.state.is_terminal() {
            let status = crate::providers::poll_provider_attempt(&attempt)?;
            let mapped = status
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("UNKNOWN");
            report.status = format!("TERMINAL_LOCAL_{}", record.state.as_str().to_uppercase());
            report.terminal = true;
            report.usage = status.get("usage").cloned();
            if mapped == "COMPLETED" || mapped == "PARTIAL" {
                let result = crate::providers::result_provider_attempt(&attempt)?;
                let outcome = crate::providers::outcome_from_provider_result(&attempt, &result)?;
                let digest = {
                    use sha2::{Digest, Sha256};
                    let payload = serde_json::to_vec(&result)?;
                    let mut text = String::with_capacity(64);
                    for byte in Sha256::digest(&payload) {
                        text.push_str(&format!("{byte:02x}"));
                    }
                    text
                };
                store.record_late_provider_result(job_id, &digest, self.clock.now_unix())?;
                crate::providers::settle_provider_outcome(
                    store,
                    job_id,
                    &outcome,
                    self.clock.now_unix(),
                )?;
                report.late_result = true;
                report.status = "LATE_PROVIDER_RESULT_OBSERVED".to_string();
                report.notes.push(
                    "a provider result arrived after the local job was terminal; the local result was not overwritten and the late usage was reconciled"
                        .to_string(),
                );
            } else {
                report.notes.push(
                    "provider status was checked after the local job became terminal; cancellation is not proof of no execution or charge"
                        .to_string(),
                );
            }
            report.unresolved = record.state == JobState::TimedOut
                || record.state == JobState::Cancelled
                || record.state == JobState::SubmissionUnknown;
            return Ok(report);
        }

        let backend_id = format!("provider-{}", attempt.provider);
        let backend = self.registry.get(&backend_id).ok_or_else(|| {
            RuntimeError::backend_unavailable(format!(
                "provider backend '{backend_id}' is not registered in this runtime"
            ))
        })?;
        let context = ReconcileContext {
            store: Some(store.clone()),
            provider_attempt: Some(attempt.clone()),
            budget_cap_microusd: 0,
        };
        match backend.reconcile(&attempt.attempt_id, &context) {
            Ok(Some(outcome)) => {
                let at = self.clock.now_unix();
                match record.state {
                    JobState::SubmissionUnknown => {
                        store.reconcile(job_id, &attempt.attempt_id, &outcome, at)?;
                    }
                    state if !state.is_terminal() => {
                        store.commit_result(job_id, &attempt.attempt_id, &outcome, at)?;
                    }
                    _ => {}
                }
                crate::providers::settle_provider_outcome(store, job_id, &outcome, at)?;
                report.status = "RECONCILED".to_string();
                report.terminal = true;
                report.outcome = Some(outcome);
            }
            Ok(None) => {
                report.status = "UNRESOLVED".to_string();
                report.unresolved = true;
                report.notes.push(
                    "provider did not report a decodable terminal result; the attempt remains operator-visible and is never blindly resubmitted"
                        .to_string(),
                );
            }
            Err(error) => {
                let code = error
                    .details
                    .get("provider_code")
                    .map(String::as_str)
                    .unwrap_or_default();
                report.status = if code == "SUBMISSION_UNKNOWN" {
                    "SUBMISSION_UNKNOWN".to_string()
                } else {
                    "RECONCILE_FAILED".to_string()
                };
                report.unresolved = true;
                report
                    .notes
                    .push(format!("{}: {}", error.code, error.message));
            }
        }
        Ok(report)
    }

    /// Request provider cancellation for a durable attempt, then surface the
    /// local cancellation request. Cancellation is not treated as proof that no
    /// provider execution or charge occurred.
    pub fn cancel_provider_job(&self, job_id: &str) -> Result<ProviderReconcileReport> {
        let store = self.store.as_ref().ok_or_else(|| {
            RuntimeError::storage("provider cancellation requires the durable store")
        })?;
        let record = store.get_job(job_id)?;
        if record.state.is_terminal() {
            return Err(RuntimeError::invalid(format!(
                "job is already terminal: {}",
                record.state.as_str()
            )));
        }
        let attempt = store.load_provider_attempt_by_job(job_id)?.ok_or_else(|| {
            RuntimeError::storage("no durable provider attempt is associated with this job")
        })?;
        let value = crate::providers::cancel_provider_attempt(&attempt)?;
        store.record_provider_incident(
            job_id,
            "provider_cancel_requested",
            "cancellation was requested; it is not proof of no execution or charge",
            self.clock.now_unix(),
        )?;
        let _ = store.request_cancel(job_id, self.clock.now_unix());
        let mut report = ProviderReconcileReport::new(
            value
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("CANCEL_REQUESTED"),
        );
        report.job_id = Some(job_id.to_string());
        report.provider = Some(attempt.provider.clone());
        report.attempt_id = Some(attempt.attempt_id.clone());
        report.external_id = attempt.external_id.clone();
        report.usage = value.get("usage").cloned();
        report.notes.push(
            "cancellation was requested; the durable budget reservation is retained until usage is known"
                .to_string(),
        );
        Ok(report)
    }

    pub fn provider_attempt(
        &self,
        job_id: &str,
    ) -> Result<Option<crate::admission::ProviderAttemptRecord>> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .load_provider_attempt_by_job(job_id)
    }

    pub fn provider_incidents(
        &self,
        job_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::store::ProviderIncident>> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .provider_incidents(job_id, limit)
    }

    pub fn list_jobs(&self, limit: usize) -> Result<Vec<crate::store::JobSummary>> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .list_jobs(limit)
    }

    pub fn get_job(&self, id: &str) -> Result<JobRecord> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .get_job(id)
    }

    pub fn cancel_job(&self, id: &str) -> Result<JobState> {
        self.store
            .as_ref()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?
            .request_cancel(id, self.clock.now_unix())
    }
}

fn normalize_provenance(outcome: &mut ExecutionOutcome, prepared: &PreparedJob) -> Result<()> {
    outcome.provenance.input_hash = prepared.plan.input_hash.clone();
    outcome.provenance.compiled_hash = Some(prepared.plan.compiled_hash.clone());
    outcome.provenance.plan_hash = Some(prepared.plan_hash.clone());
    outcome.provenance.seed = prepared.request.seed;
    outcome.provenance.validate()?;
    outcome.validate()?;
    Ok(())
}

fn generate_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    mix64(nanos ^ mix64(std::process::id() as u64) ^ mix64(n))
}

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A convenience wrapper for callers that want to detect whether a request would
/// select a mock backend before invoking execution.
pub fn requested_mock(request: &ExecutionRequest) -> bool {
    match &request.backend {
        BackendSelection::Id { id } => id.contains("mock"),
        BackendSelection::Auto => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{MockBackend, MockFaults};
    use crate::capabilities::BackendCapabilities;
    use crate::request::{DesiredResult, EstimationMode, ExecutionRequest};
    use qrt_core::{Gate, PauliSum};
    use std::collections::BTreeMap;

    fn bell_counts() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    fn counts_request(shots: u64) -> ExecutionRequest {
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots });
        req.seed = Some(123);
        req
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qrt-runtime-{tag}-{}-{}",
            std::process::id(),
            JobId::generate()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("jobs.sqlite")
    }

    #[test]
    fn direct_run_produces_valid_counts_and_provenance() {
        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let report = runtime.run(&bell_counts(), &counts_request(500)).unwrap();
        assert!(report.job_id.is_none());
        report.outcome.validate().unwrap();
        assert_eq!(
            report.outcome.provenance.selected_backend,
            "local-statevector"
        );
        assert_eq!(report.outcome.provenance.seed, Some(123));
        assert_eq!(
            report.outcome.provenance.plan_hash,
            Some(report.plan_hash.clone())
        );
        match &report.outcome.result {
            qrt_core::ExecutionResult::Counts { counts } => {
                assert!(counts.counts.keys().all(|k| k == "00" || k == "11"));
            }
            _ => panic!("expected counts"),
        }
    }

    #[test]
    fn plan_is_read_only_and_has_no_job_side_effect() {
        let path = temp_path("plan");
        let runtime = QrtRuntime::with_store(Limits::default(), &path).unwrap();
        let plan = runtime.plan(&bell_counts(), &counts_request(10)).unwrap();
        assert_eq!(plan.request_fingerprint.len(), 64);
        assert_eq!(runtime.list_jobs(10).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn recorded_run_persists_result() {
        let path = temp_path("run");
        let runtime = QrtRuntime::with_store(Limits::default(), &path).unwrap();
        let report = runtime.run(&bell_counts(), &counts_request(50)).unwrap();
        let job_id = report.job_id.clone().unwrap();
        let record = runtime.get_job(&job_id).unwrap();
        assert_eq!(record.state, JobState::Succeeded);
        assert!(record.result.is_some());
        assert!(record.events.iter().any(|e| e.reason == "result_committed"));
        assert_eq!(record.plan_hash.as_deref(), Some(report.plan_hash.as_str()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn exact_expectation_path() {
        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("ZZ", 2, None).unwrap(),
            estimation: EstimationMode::Exact,
        });
        let report = runtime.run(&c, &req).unwrap();
        match &report.outcome.result {
            qrt_core::ExecutionResult::Expectation { expectation } => {
                assert!(expectation.exact);
                assert!((expectation.value - 1.0).abs() < 1e-12);
            }
            _ => panic!("expected expectation"),
        }
    }

    #[test]
    fn adaptive_expectation_path_and_reservation() {
        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("Z", 1, None).unwrap(),
            estimation: EstimationMode::Adaptive {
                epsilon: 0.15,
                confidence: 0.9,
                max_shots: 4096,
                min_shots: 64,
                max_looks: 8,
            },
        });
        let report = runtime.run(&c, &req).unwrap();
        match &report.outcome.result {
            qrt_core::ExecutionResult::Expectation { expectation } => {
                assert!(!expectation.exact);
                assert!(expectation.interval.is_some());
                assert!(expectation.effective_shots <= 4096);
            }
            _ => panic!("expected expectation"),
        }
    }

    fn mock_registry(limits: &Limits, faults: MockFaults) -> Registry {
        let caps =
            BackendCapabilities::mock_with_id("mock-simulator", now_unix(), 1, 0.0, 8, 10_000);
        Registry::new(vec![Arc::new(
            MockBackend::new(caps, *limits, faults).unwrap(),
        )])
        .unwrap()
    }

    #[test]
    fn lost_acknowledgement_is_reconciled_not_retried() {
        let path = temp_path("ack");
        let limits = Limits::small_for_tests();
        let store = Arc::new(Store::open(&path).unwrap());
        let runtime = QrtRuntime::from_parts(
            limits,
            mock_registry(
                &limits,
                MockFaults {
                    lost_acknowledgement: true,
                    ..MockFaults::default()
                },
            ),
            Some(store),
            Arc::new(SystemClock),
        );
        let mut req = counts_request(20);
        req.policy.backend_allowlist = vec!["mock-simulator".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        let report = runtime.run(&bell_counts(), &req).unwrap();
        let job_id = report.job_id.unwrap();
        assert!(report.recovered_from_unknown);
        let record = runtime.get_job(&job_id).unwrap();
        assert_eq!(record.state, JobState::Reconciled);
        assert!(record.result.is_some());
        assert_eq!(
            record
                .events
                .iter()
                .filter(|e| e.reason == "result_reconciled")
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn deadline_is_enforced_and_job_marked_timed_out() {
        let path = temp_path("timeout");
        let limits = Limits::small_for_tests();
        let store = Arc::new(Store::open(&path).unwrap());
        let runtime = QrtRuntime::from_parts(
            limits,
            mock_registry(
                &limits,
                MockFaults {
                    delay_millis: 1_500,
                    ..MockFaults::default()
                },
            ),
            Some(store),
            Arc::new(SystemClock),
        );
        let mut req = counts_request(5);
        req.policy.backend_allowlist = vec!["mock-simulator".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        req.policy.max_wall_seconds = Some(1);
        let err = runtime.run(&bell_counts(), &req).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Timeout);
        let jobs = runtime.list_jobs(10).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].state, "timed_out");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bindings_are_applied_and_extra_bindings_rejected() {
        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let mut c = Circuit::new(1, 1);
        c.declare_parameter("theta").unwrap();
        c.add_rotation(Gate::Ry, 0, qrt_core::Expr::param("theta").unwrap())
            .unwrap();
        c.measure(0, 0).unwrap();
        let mut req = counts_request(10);
        req.bindings = BTreeMap::new();
        req.bindings.insert("theta".to_string(), 0.5);
        assert!(runtime.run(&c, &req).is_ok());
        req.bindings.insert("other".to_string(), 1.0);
        assert!(runtime.run(&c, &req).is_err());
    }
}
