//! Backend trait, capability checks, local adapters, fault-injectable mock
//! backend and registry. Provider-specific details never cross this boundary.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use qrt_core::{
    BackendKind, CancelToken, Circuit, ExecutionMode, ExecutionOutcome, ExecutionResult, Limits,
    Op, Provenance, Result, RuntimeError, TerminationReason,
};
use qrt_sim::{
    adaptive_expectation_statevector, exact_expectation, fixed_shot_expectation, sample_stabilizer,
    sample_statevector, state_vector_result, AdaptiveConfig, KernelMode, Rng,
};

use crate::admission::{ProviderExecutionData, ReconcileContext};
use crate::capabilities::{BackendCapabilities, BackendProfile, CAPABILITY_SCHEMA_VERSION};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{
    BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionRequest,
};
use crate::time::{unix_to_rfc3339, Clock, SystemClock};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendAvailability {
    pub available: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendAvailabilitySnapshot {
    pub id: String,
    pub available: bool,
    pub reason: String,
    pub cache_signature: Option<String>,
}

impl BackendAvailability {
    pub fn available() -> Self {
        Self {
            available: true,
            reason: "available".to_string(),
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            reason: reason.into(),
        }
    }
}

pub struct ExecuteContext {
    pub seed: u64,
    pub attempt_id: String,
    pub plan_hash: String,
    pub started_unix: u64,
    pub deadline_unix: Option<u64>,
    pub cancel: CancelToken,
    pub clock: Arc<dyn Clock>,
    /// Present only when the request explicitly references a validated provider
    /// admission and the common runtime resolved its durable execution data.
    /// Local backends ignore it; the provider adapter refuses to execute
    /// without it.
    pub provider: Option<ProviderExecutionData>,
}

impl ExecuteContext {
    pub fn new(seed: u64, attempt_id: impl Into<String>, plan_hash: impl Into<String>) -> Self {
        Self {
            seed,
            attempt_id: attempt_id.into(),
            plan_hash: plan_hash.into(),
            started_unix: crate::time::now_unix(),
            deadline_unix: None,
            cancel: CancelToken::new(),
            clock: Arc::new(SystemClock),
            provider: None,
        }
    }
}

pub trait Backend: Send + Sync {
    fn capabilities(&self) -> &BackendCapabilities;

    fn availability(&self) -> BackendAvailability {
        BackendAvailability::available()
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()>;

    fn estimate(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
        model: &CostModel,
    ) -> Result<ResourceEstimate>;

    fn execute(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome>;

    /// Optional idempotent lookup for an ambiguous submission. Local backends
    /// return `None`; a mock can expose a stored result by attempt id. Provider
    /// adapters use the persisted, secret-free attempt context and return a
    /// result only when durable provider evidence allows it.
    fn reconcile(
        &self,
        _attempt_id: &str,
        _context: &ReconcileContext,
    ) -> Result<Option<ExecutionOutcome>> {
        Ok(None)
    }

    /// Optional semantic state that affects support/admission beyond the
    /// immutable capability snapshot (for example cached GPU device facts).
    /// Plan caching treats a changed signature as a cache miss.
    fn cache_signature(&self) -> Option<String> {
        None
    }

    /// Explicit discovered/offline snapshot path for provider backends. Never
    /// used by pure planning; graph children forward it to the SDK compile path.
    fn provider_snapshot_path(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// Shared capability/policy validation used by every backend adapter.
pub fn check_support(
    caps: &BackendCapabilities,
    circuit: &Circuit,
    request: &ExecutionRequest,
    limits: &Limits,
) -> Result<()> {
    caps.validate()?;
    circuit.validate(limits)?;
    request.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before planning or execution",
        ));
    }
    let allowlist = &request.policy.backend_allowlist;
    if matches!(caps.kind, BackendKind::Mock) && !allowlist.iter().any(|id| id == &caps.id) {
        return Err(RuntimeError::unsupported(
            "mock backend requires an explicit backend allowlist entry",
        ));
    }
    match request.policy.mode {
        ExecutionModePolicy::Simulation => {
            if !matches!(caps.kind, BackendKind::Simulator | BackendKind::Mock) {
                return Err(RuntimeError::unsupported(
                    "simulation mode requires a simulator backend",
                ));
            }
        }
        ExecutionModePolicy::Hardware => {
            if !matches!(caps.kind, BackendKind::Hardware) {
                return Err(RuntimeError::unsupported(
                    "hardware mode cannot use a simulator backend",
                ));
            }
        }
        ExecutionModePolicy::Either => {}
    }
    if circuit.qubits > caps.max_qubits {
        return Err(RuntimeError::budget(format!(
            "{} qubits exceed backend limit {}",
            circuit.qubits, caps.max_qubits
        )));
    }
    if request.reserved_shots() > caps.max_shots {
        return Err(RuntimeError::budget(format!(
            "requested shots {} exceed backend limit {}",
            request.reserved_shots(),
            caps.max_shots
        )));
    }
    if request.reserved_shots() > request.policy.shot_budget(limits) {
        return Err(RuntimeError::budget(
            "requested shots exceed the policy shot budget",
        ));
    }
    if !caps.supports_result(request.desired.kind()) {
        return Err(RuntimeError::unsupported(format!(
            "backend does not support {} results",
            request.desired.kind()
        )));
    }
    for instruction in &circuit.instructions {
        check_op_supported(caps, &instruction.op)?;
        match instruction.op {
            Op::Reset { .. } if !caps.supports_reset => {
                return Err(RuntimeError::unsupported("backend does not support reset"))
            }
            Op::If { .. } if !caps.supports_conditionals => {
                return Err(RuntimeError::unsupported(
                    "backend does not support classical conditionals",
                ))
            }
            _ => {}
        }
    }
    if circuit.has_measurements()
        && qrt_sim::terminal_measurement_map(circuit).is_none()
        && !caps.supports_mid_circuit
    {
        return Err(RuntimeError::unsupported(
            "backend does not support mid-circuit measurement",
        ));
    }
    match &request.desired {
        DesiredResult::Counts { .. } => {
            if circuit.clbits == 0 || !circuit.has_measurements() {
                return Err(RuntimeError::invalid(
                    "counts require explicit measurement operations (or an explicit measure_all)",
                ));
            }
        }
        DesiredResult::Expectation { observable, .. } => {
            if observable.num_qubits != circuit.qubits {
                return Err(RuntimeError::invalid(
                    "observable width does not match circuit width",
                ));
            }
            for instruction in &circuit.instructions {
                match instruction.op {
                    Op::Gate { .. } | Op::Barrier { .. } => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "expectation requests require a unitary preparation circuit without measurement, reset or classical control",
                        ))
                    }
                }
            }
            if matches!(request.policy.mode, ExecutionModePolicy::Hardware) {
                return Err(RuntimeError::unsupported(
                    "expectation estimation is not supported by the v1 local contract on hardware",
                ));
            }
        }
        DesiredResult::StateVector => {
            for instruction in &circuit.instructions {
                match instruction.op {
                    Op::Gate { .. } | Op::Barrier { .. } => {}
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

fn check_op_supported(caps: &BackendCapabilities, op: &Op) -> Result<()> {
    match op {
        Op::Gate { gate, .. } => {
            if !caps.supports_gate(*gate) {
                return Err(RuntimeError::unsupported(format!(
                    "gate {} is not supported by backend {}",
                    gate.name(),
                    caps.id
                )));
            }
        }
        Op::If { then, .. } => check_op_supported(caps, then)?,
        _ => {}
    }
    Ok(())
}

fn require_simulator_caps(caps: &BackendCapabilities) -> Result<()> {
    caps.validate()?;
    if !caps.supports_result("counts") {
        return Err(RuntimeError::internal(
            "simulator without counts capability",
        ));
    }
    Ok(())
}

pub struct LocalStateVectorBackend {
    caps: BackendCapabilities,
    limits: Limits,
    kernel: KernelMode,
}

impl LocalStateVectorBackend {
    pub fn new(limits: Limits, snapshot_unix: u64) -> Result<Self> {
        let assembly = qrt_sim::asm_kernel::enabled();
        let caps = BackendCapabilities::local_statevector(snapshot_unix, &limits, assembly);
        caps.validate()?;
        require_simulator_caps(&caps)?;
        Ok(Self {
            caps,
            limits,
            kernel: if assembly {
                KernelMode::Optimized
            } else {
                KernelMode::Reference
            },
        })
    }

    pub fn kernel(&self) -> KernelMode {
        self.kernel
    }
}

impl Backend for LocalStateVectorBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()> {
        check_support(&self.caps, circuit, request, limits)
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
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome> {
        self.supports(circuit, request, &self.limits)?;
        if context.cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled before start"));
        }
        if let Some(deadline) = context.deadline_unix {
            if context.clock.now_unix() >= deadline {
                return Err(RuntimeError::timeout("execution deadline already expired"));
            }
        }
        let mut notes = vec![
            format!("method={}", self.caps.methods[0].as_str()),
            format!("kernel={}", self.kernel.as_str()),
        ];
        let (result, completed_shots, termination) = match &request.desired {
            DesiredResult::Counts { shots } => {
                let counts = sample_statevector(
                    circuit,
                    *shots,
                    context.seed,
                    self.kernel,
                    &self.limits,
                    &context.cancel,
                )?;
                (
                    ExecutionResult::Counts { counts },
                    *shots,
                    TerminationReason::Completed,
                )
            }
            DesiredResult::Expectation {
                observable,
                estimation,
            } => match estimation {
                EstimationMode::Exact => {
                    let value = exact_expectation(
                        circuit,
                        observable,
                        self.kernel,
                        &self.limits,
                        &context.cancel,
                    )?;
                    notes.push("exact state-vector expectation".to_string());
                    (
                        ExecutionResult::Expectation {
                            expectation: qrt_core::Expectation::exact(
                                value,
                                observable.terms.len(),
                            )?,
                        },
                        0,
                        TerminationReason::Completed,
                    )
                }
                EstimationMode::FixedShot { shots, confidence } => {
                    let mut expectation = fixed_shot_expectation(
                        circuit,
                        observable,
                        *shots,
                        *confidence,
                        context.seed,
                        self.kernel,
                        &self.limits,
                        &context.cancel,
                    )?;
                    if !expectation.exact {
                        expectation.stop_reason = Some("fixed_n".to_string());
                    }
                    let completed = if expectation.exact { 0 } else { *shots };
                    (
                        ExecutionResult::Expectation { expectation },
                        completed,
                        TerminationReason::Completed,
                    )
                }
                EstimationMode::Adaptive {
                    epsilon,
                    confidence,
                    max_shots,
                    min_shots,
                    max_looks,
                } => {
                    let controller_config =
                        crate::adaptive_controller::controller_config_from_options(
                            *epsilon,
                            *confidence,
                            *max_shots,
                            *min_shots,
                            *max_looks,
                            &request.backend_options,
                        )?;
                    if let Some(mut controller_config) = controller_config {
                        controller_config.validate(observable.terms.len())?;
                        controller_config.max_shots =
                            controller_config.max_shots.min(self.limits.max_shots);
                        let reservation = (*max_shots).min(self.limits.max_shots);
                        let report = crate::adaptive_controller::run_controlled(
                            &mut crate::adaptive::StatevectorTermSource::new(
                                circuit,
                                observable,
                                context.seed,
                                self.kernel,
                                &self.limits,
                                &context.cancel,
                            ),
                            &observable
                                .terms
                                .iter()
                                .map(|term| term.coefficient)
                                .collect::<Vec<_>>(),
                            &controller_config,
                            Some(context.seed),
                            reservation,
                            &context.cancel,
                        )?;
                        notes.push(format!(
                            "adaptive_controller attainment={:?} stop_reason={} target_met={} claims_confidence={} pilot={} production={} total={} batches={} bias={:?} drift_events={} overhead_ms={:.6}",
                            report.attainment,
                            report.stop_reason,
                            report.target_met,
                            report.claims_confidence,
                            report.pilot_shots,
                            report.production_shots,
                            report.total_shots,
                            report.batches.len(),
                            report.systematic_bias.status,
                            report.drift.events,
                            report.overhead.measured_seconds * 1000.0
                        ));
                        let completed = report.total_shots;
                        let expectation = report.to_expectation(observable.terms.len())?;
                        let termination = if report.target_met {
                            TerminationReason::Completed
                        } else {
                            TerminationReason::Partial
                        };
                        (
                            ExecutionResult::Expectation { expectation },
                            completed,
                            termination,
                        )
                    } else if let Some(engine_config) = crate::adaptive::config_from_options(
                        *epsilon,
                        *confidence,
                        *max_shots,
                        *min_shots,
                        *max_looks,
                        &request.backend_options,
                    )? {
                        let report = crate::adaptive::estimate_pauli_statevector(
                            circuit,
                            observable,
                            &engine_config,
                            context.seed,
                            self.kernel,
                            &self.limits,
                            &context.cancel,
                        )?;
                        notes.push(format!(
                            "adaptive_engine stop_rule={} allocation={} stop_reason={} target_met={} pilot={} inference={} total={} looks={}",
                            report.stop_rule.as_str(),
                            report.allocation.as_str(),
                            report.stop_reason,
                            report.target_met,
                            report.pilot_shots,
                            report.samples,
                            report.total_shots,
                            report.looks.len()
                        ));
                        let completed = report.total_shots;
                        let expectation = report.to_expectation(observable.terms.len())?;
                        let termination = if report.target_met {
                            TerminationReason::Completed
                        } else {
                            TerminationReason::Partial
                        };
                        (
                            ExecutionResult::Expectation { expectation },
                            completed,
                            termination,
                        )
                    } else {
                        let report = adaptive_expectation_statevector(
                            circuit,
                            observable,
                            &AdaptiveConfig {
                                epsilon: *epsilon,
                                confidence: *confidence,
                                max_shots: *max_shots,
                                min_shots: *min_shots,
                                max_looks: *max_looks,
                            },
                            context.seed,
                            self.kernel,
                            &self.limits,
                            &context.cancel,
                        )?;
                        notes.push(format!(
                            "adaptive stop_reason={}; target_met={}; looks={}",
                            report.stop_reason,
                            report.target_met,
                            report.looks.len()
                        ));
                        let completed = if report.expectation.exact {
                            0
                        } else {
                            report.expectation.effective_shots
                        };
                        let mut expectation = report.expectation;
                        if !expectation.exact {
                            expectation.stop_reason = Some(report.stop_reason.clone());
                        }
                        let termination = if report.target_met {
                            TerminationReason::Completed
                        } else {
                            TerminationReason::Partial
                        };
                        (
                            ExecutionResult::Expectation { expectation },
                            completed,
                            termination,
                        )
                    }
                }
            },
            DesiredResult::StateVector => {
                let sv = state_vector_result(circuit, self.kernel, &self.limits, &context.cancel)?;
                notes.push("local-only state vector; not a QPU state".to_string());
                (
                    ExecutionResult::StateVector { state_vector: sv },
                    0,
                    TerminationReason::Completed,
                )
            }
        };
        let outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            result,
            completed_shots,
            termination,
            notes,
        )?;
        outcome.validate()?;
        Ok(outcome)
    }
}

pub struct LocalStabilizerBackend {
    caps: BackendCapabilities,
    limits: Limits,
}

impl LocalStabilizerBackend {
    pub fn new(limits: Limits, snapshot_unix: u64) -> Result<Self> {
        let caps = BackendCapabilities::local_stabilizer(snapshot_unix, &limits);
        caps.validate()?;
        Ok(Self { caps, limits })
    }
}

impl Backend for LocalStabilizerBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()> {
        check_support(&self.caps, circuit, request, limits)?;
        crate::analyze::require_clifford(circuit)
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
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome> {
        self.supports(circuit, request, &self.limits)?;
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            _ => {
                return Err(RuntimeError::unsupported(
                    "stabilizer backend only returns counts in v1",
                ))
            }
        };
        let counts =
            sample_stabilizer(circuit, shots, context.seed, &self.limits, &context.cancel)?;
        let notes = vec![
            "method=stabilizer".to_string(),
            "certified Clifford subset; non-Clifford gates fail closed".to_string(),
        ];
        let outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            ExecutionResult::Counts { counts },
            shots,
            TerminationReason::Completed,
            notes,
        )?;
        outcome.validate()?;
        Ok(outcome)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MockFaults {
    pub lost_acknowledgement: bool,
    pub timeout: bool,
    pub delay_millis: u64,
    pub bit_flip_probability: f64,
}

pub struct MockBackend {
    caps: BackendCapabilities,
    limits: Limits,
    faults: MockFaults,
    kernel: KernelMode,
    stored_results: Mutex<BTreeMap<String, ExecutionOutcome>>,
}

impl MockBackend {
    pub fn new(caps: BackendCapabilities, limits: Limits, faults: MockFaults) -> Result<Self> {
        if !matches!(caps.kind, BackendKind::Mock) {
            return Err(RuntimeError::invalid(
                "MockBackend requires mock capabilities",
            ));
        }
        caps.validate()?;
        if !(0.0..=0.5).contains(&faults.bit_flip_probability) {
            return Err(RuntimeError::invalid(
                "mock bit-flip probability must be in [0, 0.5]",
            ));
        }
        Ok(Self {
            caps,
            limits,
            faults,
            kernel: if qrt_sim::asm_kernel::enabled() {
                KernelMode::Optimized
            } else {
                KernelMode::Reference
            },
            stored_results: Mutex::new(BTreeMap::new()),
        })
    }
}

impl Backend for MockBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()> {
        check_support(&self.caps, circuit, request, limits)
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
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome> {
        self.supports(circuit, request, &self.limits)?;
        if self.faults.delay_millis > 0 {
            let step = Duration::from_millis(10);
            let mut waited = 0u64;
            while waited < self.faults.delay_millis {
                if context.cancel.is_cancelled() {
                    return Err(RuntimeError::cancelled("mock execution cancelled"));
                }
                if let Some(deadline) = context.deadline_unix {
                    if context.clock.now_unix() >= deadline {
                        return Err(RuntimeError::timeout("mock execution timed out"));
                    }
                }
                std::thread::sleep(step);
                waited += 10;
            }
        }
        if self.faults.timeout {
            return Err(RuntimeError::timeout("mock timeout fault injected"));
        }
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            _ => {
                return Err(RuntimeError::unsupported(
                    "mock backend only supports counts in v1",
                ))
            }
        };
        let mut counts = sample_statevector(
            circuit,
            shots,
            context.seed,
            self.kernel,
            &self.limits,
            &context.cancel,
        )?;
        let mut notes = vec![
            "MOCK result: not a hardware experiment and not a real charge".to_string(),
            "method=mock-statevector".to_string(),
        ];
        if self.faults.bit_flip_probability > 0.0 {
            let mut rng = Rng::from_seed(context.seed ^ 0xA5A5_5A5A_1234_5678);
            let mut noisy: BTreeMap<String, u64> = BTreeMap::new();
            for (bits, count) in &counts.counts {
                for _ in 0..*count {
                    let mut chars: Vec<char> = bits.chars().collect();
                    for ch in &mut chars {
                        if rng.next_f64() < self.faults.bit_flip_probability {
                            *ch = if *ch == '0' { '1' } else { '0' };
                        }
                    }
                    let key: String = chars.into_iter().collect();
                    *noisy.entry(key).or_insert(0) += 1;
                }
            }
            counts = qrt_core::Counts::new(counts.num_bits, counts.shots, noisy)?;
            notes.push("mock bit-flip noise injection; not calibrated".to_string());
        }
        let outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            ExecutionResult::Counts { counts },
            shots,
            TerminationReason::Completed,
            notes,
        )?;
        outcome.validate()?;
        if self.faults.lost_acknowledgement {
            self.stored_results
                .lock()
                .map_err(|_| RuntimeError::internal("mock result store poisoned"))?
                .insert(context.attempt_id.clone(), outcome.clone());
            return Err(RuntimeError::unknown_submission(
                "mock lost acknowledgement: job outcome is unknown, do not blindly resubmit",
            )
            .with_detail("attempt_id", context.attempt_id.clone()));
        }
        Ok(outcome)
    }

    fn reconcile(
        &self,
        attempt_id: &str,
        _context: &ReconcileContext,
    ) -> Result<Option<ExecutionOutcome>> {
        Ok(self
            .stored_results
            .lock()
            .map_err(|_| RuntimeError::internal("mock result store poisoned"))?
            .get(attempt_id)
            .cloned())
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_outcome(
    caps: &BackendCapabilities,
    circuit: &Circuit,
    request: &ExecutionRequest,
    context: &ExecuteContext,
    result: ExecutionResult,
    completed_shots: u64,
    termination: TerminationReason,
    notes: Vec<String>,
) -> Result<ExecutionOutcome> {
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
    let now = context.clock.now_unix();
    let requested_backend = match &request.backend {
        BackendSelection::Auto => "auto".to_string(),
        BackendSelection::Id { id } => id.clone(),
    };
    let mut provenance = Provenance::new(
        qrt_core::hash_circuit(circuit),
        caps.id.clone(),
        caps.kind,
        mode,
        unix_to_rfc3339(context.started_unix),
        unix_to_rfc3339(now),
        completed_shots,
    );
    provenance.requested_backend = requested_backend;
    provenance.compiler_version = Some(crate::compiler::COMPILER_VERSION.to_string());
    provenance.seed = Some(context.seed);
    provenance.requested_shots = if request.reserved_shots() > 0 {
        Some(request.reserved_shots())
    } else {
        None
    };
    provenance.termination = termination;
    provenance.plan_hash = Some(context.plan_hash.clone());
    provenance.capability_snapshot_utc = Some(unix_to_rfc3339(caps.snapshot_unix));
    provenance.estimated_cost_microusd = caps.estimated_cost(request.reserved_shots()).map(|c| c.0);
    provenance.actual_cost_microusd =
        if matches!(caps.kind, BackendKind::Mock | BackendKind::Simulator) {
            Some(0)
        } else {
            None
        };
    provenance.cost_source = Some(if matches!(caps.kind, BackendKind::Mock) {
        "mock_price_not_a_real_charge".to_string()
    } else {
        "local_provider_fee_zero_excludes_electricity_and_equipment".to_string()
    });
    provenance.notes = notes;
    let outcome = ExecutionOutcome { result, provenance };
    outcome.validate()?;
    Ok(outcome)
}

pub struct Registry {
    backends: Vec<Arc<dyn Backend>>,
    capabilities_fingerprint: String,
}

impl Registry {
    pub fn new(backends: Vec<Arc<dyn Backend>>) -> Result<Self> {
        let mut ids = std::collections::BTreeSet::new();
        for backend in &backends {
            let caps = backend.capabilities();
            caps.validate()?;
            if !ids.insert(caps.id.clone()) {
                return Err(RuntimeError::invalid(format!(
                    "duplicate backend id '{}'",
                    caps.id
                )));
            }
        }
        let mut registry = Self {
            backends,
            capabilities_fingerprint: String::new(),
        };
        registry
            .backends
            .sort_by(|a, b| a.capabilities().id.cmp(&b.capabilities().id));
        registry.capabilities_fingerprint = registry.compute_capabilities_fingerprint()?;
        Ok(registry)
    }

    /// Stable device key for a registered backend id. The key deliberately
    /// excludes method/engine so two methods on one physical device share it.
    pub fn device_key(&self, backend_id: &str) -> Option<crate::device_registry::DeviceKey> {
        self.get(backend_id).map(|backend| {
            crate::device_registry::DeviceKey::from_capabilities(backend.capabilities())
        })
    }

    /// Group registered engines by physical device key.
    pub fn devices(
        &self,
    ) -> std::collections::BTreeMap<crate::device_registry::DeviceKey, Vec<String>> {
        let mut devices = std::collections::BTreeMap::new();
        for backend in &self.backends {
            let caps = backend.capabilities();
            let key = crate::device_registry::DeviceKey::from_capabilities(caps);
            devices
                .entry(key)
                .or_insert_with(Vec::new)
                .push(caps.id.clone());
        }
        for engines in devices.values_mut() {
            engines.sort();
        }
        devices
    }

    /// Resolve an engine id or a device alias to the unique registered engine.
    /// Ambiguous aliases across physical devices are refused.
    pub fn resolve_device(&self, alias: &str) -> Result<Arc<dyn Backend>> {
        if let Some(backend) = self.get(alias) {
            return Ok(backend);
        }
        let matching = self
            .backends
            .iter()
            .filter(|backend| {
                let caps = backend.capabilities();
                caps.device_id.as_deref() == Some(alias)
                    || caps.id == alias
                    || format!(
                        "{}|{}",
                        caps.vendor.clone().unwrap_or_else(|| "local".to_string()),
                        caps.device_id.clone().unwrap_or_else(|| caps.id.clone())
                    ) == alias
            })
            .cloned()
            .collect::<Vec<_>>();
        match matching.len() {
            0 => Err(
                RuntimeError::backend_unavailable(format!("unknown device alias '{alias}'"))
                    .with_detail("code", "UNKNOWN_DEVICE_ALIAS"),
            ),
            1 => Ok(matching.into_iter().next().expect("one match")),
            _ => Err(RuntimeError::backend_unavailable(format!(
                "device alias '{alias}' is ambiguous across {} engines",
                matching.len()
            ))
            .with_detail("code", "AMBIGUOUS_DEVICE_ALIAS")),
        }
    }

    fn compute_capabilities_fingerprint(&self) -> Result<String> {
        let snapshots: Vec<&BackendCapabilities> = self
            .backends
            .iter()
            .map(|backend| backend.capabilities())
            .collect();
        Ok(qrt_core::hash_bytes(&serde_json::to_vec(&snapshots)?))
    }

    /// Stable semantic fingerprint of all registered capability snapshots.
    /// Covers targets, methods, gates, topology, prices, queues, snapshot
    /// timestamps/TTLs, calibration epochs and resource limits. A refreshed
    /// snapshot or newly registered backend changes this value.
    pub fn capabilities_fingerprint(&self) -> &str {
        &self.capabilities_fingerprint
    }

    /// Current availability (including worker/process presence) and backend
    /// specific mutable admission state. Plan caching must miss when this
    /// changes; availability is deliberately not treated as immutable.
    pub fn availability_signature(&self) -> String {
        Self::availability_fingerprint(&self.availability_snapshots())
    }

    pub fn availability_snapshots(&self) -> Vec<BackendAvailabilitySnapshot> {
        self.backends
            .iter()
            .map(|backend| {
                let availability = backend.availability();
                BackendAvailabilitySnapshot {
                    id: backend.capabilities().id.clone(),
                    available: availability.available,
                    reason: availability.reason,
                    cache_signature: backend.cache_signature(),
                }
            })
            .collect()
    }

    pub fn availability_fingerprint(snapshots: &[BackendAvailabilitySnapshot]) -> String {
        qrt_core::hash_bytes(&serde_json::to_vec(snapshots).unwrap_or_default())
    }

    pub fn backends(&self) -> &[Arc<dyn Backend>] {
        &self.backends
    }

    pub fn local(limits: &Limits, snapshot_unix: u64) -> Result<Self> {
        let backends: Vec<Arc<dyn Backend>> = vec![
            Arc::new(LocalStateVectorBackend::new(*limits, snapshot_unix)?),
            Arc::new(LocalStabilizerBackend::new(*limits, snapshot_unix)?),
        ];
        Self::new(backends)
    }

    /// Local simulator registry including explicitly selectable advanced methods
    /// (Qiskit Aer noise/MPS and, when available, the CUDA state-vector bridge).
    /// Auto planning may list but will not silently select these without opt-in.
    pub fn local_v2(limits: &Limits, snapshot_unix: u64) -> Result<Self> {
        let mut registry = Self::local(limits, snapshot_unix)?;
        for backend in crate::advanced::advanced_backends(limits, snapshot_unix)? {
            registry.register(backend)?;
        }
        Ok(registry)
    }

    pub fn register(&mut self, backend: Arc<dyn Backend>) -> Result<()> {
        backend.capabilities().validate()?;
        if self
            .backends
            .iter()
            .any(|b| b.capabilities().id == backend.capabilities().id)
        {
            return Err(RuntimeError::invalid("duplicate backend id"));
        }
        self.backends.push(backend);
        self.backends
            .sort_by(|a, b| a.capabilities().id.cmp(&b.capabilities().id));
        self.capabilities_fingerprint = self.compute_capabilities_fingerprint()?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Backend>> {
        self.backends
            .iter()
            .find(|b| b.capabilities().id == id)
            .cloned()
    }

    pub fn list(&self) -> Vec<Arc<dyn Backend>> {
        self.backends.clone()
    }

    pub fn capability_snapshots(&self) -> Vec<BackendCapabilities> {
        self.backends
            .iter()
            .map(|b| b.capabilities().clone())
            .collect()
    }

    /// Typed profiles for every registered backend. Prices are checked integer
    /// arithmetic for `shots`; unknown or stale values stay explicit. These are
    /// observations for planning and are never authorization or admission.
    pub fn backend_profiles(&self, shots: u64, now_unix: u64) -> Vec<BackendProfile> {
        self.backends
            .iter()
            .map(|backend| {
                let caps = backend.capabilities();
                let availability = backend.availability();
                BackendProfile {
                    schema_version: CAPABILITY_SCHEMA_VERSION,
                    capabilities: caps.clone(),
                    available: availability.available,
                    availability_reason: availability.reason,
                    stale: caps.is_stale(now_unix),
                    snapshot_age_seconds: now_unix.saturating_sub(caps.snapshot_unix),
                    snapshot_expires_unix: caps
                        .snapshot_unix
                        .saturating_add(caps.snapshot_ttl_seconds),
                    snapshot_source: caps.snapshot_source.clone(),
                    evidence_class: caps.evidence_class,
                    location: caps.region.clone(),
                    concurrency: caps.concurrency.clone(),
                    calibration: caps.calibration.clone(),
                    calibration_stale: caps.calibration.is_stale(now_unix),
                    max_memory_bytes: caps.max_memory_bytes,
                    price: caps.price_quote(shots),
                    price_fresh: caps.price_is_fresh(now_unix),
                    observed_unix: now_unix,
                    cache_signature: backend.cache_signature(),
                }
            })
            .collect()
    }

    pub fn backend_profile(&self, id: &str, shots: u64, now_unix: u64) -> Option<BackendProfile> {
        self.backend_profiles(shots, now_unix)
            .into_iter()
            .find(|profile| profile.capabilities.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryEntry {
    pub id: String,
    pub kind: String,
    pub available: bool,
    pub detail: String,
}

/// Optional capability discovery that never reads credential values, never
/// executes a shell command and never enables external spending.
pub fn discover_optional() -> Vec<DiscoveryEntry> {
    let mut entries = Vec::new();
    let cuda_present = cuda_library_present();
    entries.push(DiscoveryEntry {
        id: "gpu-custatevec".to_string(),
        kind: "gpu".to_string(),
        available: false,
        detail: if cuda_present {
            "CUDA driver library detected, but no cuStateVec adapter is built in this environment; GPU execution is BLOCKED_EXTERNAL/NOT_VERIFIED".to_string()
        } else {
            "No CUDA/cuQuantum SDK or driver detected; GPU execution is BLOCKED_EXTERNAL".to_string()
        },
    });
    entries.push(DiscoveryEntry {
        id: "ibm-quantum".to_string(),
        kind: "provider".to_string(),
        available: false,
        detail: "IBM Quantum adapter is not implemented in this offline build and no live authorization was provided; BLOCKED_EXTERNAL".to_string(),
    });
    entries.push(DiscoveryEntry {
        id: "aws-braket".to_string(),
        kind: "provider".to_string(),
        available: false,
        detail: "AWS Braket adapter is not implemented in this offline build and no live authorization was provided; BLOCKED_EXTERNAL".to_string(),
    });
    entries
}

fn cuda_library_present() -> bool {
    if let Some(path) = std::env::var_os("CUDA_PATH") {
        if !path.is_empty() {
            return true;
        }
    }
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
        root.join("System32").join("nvcuda.dll").exists()
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::path::Path::new("/usr/lib/x86_64-linux-gnu/libcuda.so.1").exists()
            || std::path::Path::new("/usr/local/cuda").exists()
    }
}

/// Test helper: verify basic backend conformance without weakening semantics.
#[cfg(test)]
fn assert_conformance(backend: &dyn Backend, circuit: &Circuit, mut request: ExecutionRequest) {
    let caps = backend.capabilities();
    caps.validate().unwrap();
    request.policy.backend_allowlist.push(caps.id.clone());
    backend
        .supports(circuit, &request, &Limits::default())
        .unwrap();
    let model = CostModel::default();
    let est = backend
        .estimate(circuit, &request, &Limits::default(), &model)
        .unwrap();
    assert!(est.estimated_cpu_seconds >= 0.0);
    let now = crate::time::now_unix();
    let ctx = ExecuteContext {
        seed: 7,
        attempt_id: "attempt-1".to_string(),
        plan_hash: "plan-1".to_string(),
        started_unix: now,
        deadline_unix: None,
        cancel: CancelToken::new(),
        clock: Arc::new(SystemClock),
        provider: None,
    };
    let outcome = backend.execute(circuit, &request, &ctx).unwrap();
    outcome.validate().unwrap();
    assert_eq!(outcome.provenance.selected_backend, caps.id);
    assert_eq!(outcome.provenance.seed, Some(7));
    assert_eq!(outcome.provenance.plan_hash.as_deref(), Some("plan-1"));
    if let ExecutionResult::Counts { counts } = &outcome.result {
        assert_eq!(counts.shots, outcome.provenance.completed_shots);
        assert!(counts
            .counts
            .keys()
            .all(|s| s.chars().all(|c| c == '0' || c == '1')));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::BackendCapabilities;
    use crate::request::{DesiredResult, ExecutionRequest};
    use qrt_core::{ErrorKind, PauliSum};

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(qrt_core::Gate::H, &[0]).unwrap();
        c.add_gate(qrt_core::Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    #[test]
    fn local_backends_conform() {
        let limits = Limits::default();
        let now = crate::time::now_unix();
        let request = ExecutionRequest::new(DesiredResult::Counts { shots: 50 });
        assert_conformance(
            &LocalStateVectorBackend::new(limits, now).unwrap(),
            &bell(),
            request.clone(),
        );
        assert_conformance(
            &LocalStabilizerBackend::new(limits, now).unwrap(),
            &bell(),
            request,
        );
    }

    #[test]
    fn mock_conformance_is_explicitly_labelled() {
        let limits = Limits::small_for_tests();
        let now = crate::time::now_unix();
        let caps = BackendCapabilities::mock(now, 1, 0.0, 8, 10_000);
        let backend = MockBackend::new(caps, limits, MockFaults::default()).unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 30 });
        request
            .policy
            .backend_allowlist
            .push("mock-simulator".to_string());
        assert_conformance(&backend, &bell(), request);
    }

    #[test]
    fn hardware_mode_never_routes_to_simulator() {
        let limits = Limits::default();
        let backend = LocalStateVectorBackend::new(limits, crate::time::now_unix()).unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request.policy.mode = ExecutionModePolicy::Hardware;
        let err = backend.supports(&bell(), &request, &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn adaptive_engine_backend_options_are_explicit_and_typed() {
        let limits = Limits::default();
        let backend = LocalStateVectorBackend::new(limits, crate::time::now_unix()).unwrap();
        let mut circuit = Circuit::new(1, 0);
        circuit.add_gate(qrt_core::Gate::H, &[0]).unwrap();
        let observable = PauliSum::parse("Z", 1, None).unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Expectation {
            observable,
            estimation: EstimationMode::Adaptive {
                epsilon: 0.2,
                confidence: 0.95,
                max_shots: 4096,
                min_shots: 64,
                max_looks: 8,
            },
        });
        request
            .policy
            .backend_allowlist
            .push("local-statevector".to_string());
        request.backend_options.insert(
            "adaptive_estimator".to_string(),
            "variance_anytime".to_string(),
        );
        request
            .backend_options
            .insert("adaptive_pilot_shots".to_string(), "8".to_string());
        let context = ExecuteContext::new(2026, "adaptive-option", "plan");
        let outcome = backend.execute(&circuit, &request, &context).unwrap();
        match &outcome.result {
            ExecutionResult::Expectation { expectation } => {
                assert!(expectation.method.contains("mixture"));
                assert!(expectation.effective_shots > 0);
                assert_eq!(
                    expectation.effective_shots,
                    outcome.provenance.completed_shots
                );
            }
            _ => panic!("expected an expectation result"),
        }

        let mut bad = request;
        bad.backend_options
            .insert("adaptive_estimator".to_string(), "not-a-method".to_string());
        let err = backend
            .execute(&circuit, &bad, &ExecuteContext::new(1, "bad", "plan"))
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn expectation_requires_unitary_circuit() {
        let limits = Limits::default();
        let backend = LocalStateVectorBackend::new(limits, crate::time::now_unix()).unwrap();
        let observable = PauliSum::parse("ZZ", 2, None).unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Expectation {
            observable,
            estimation: EstimationMode::Exact,
        });
        request
            .policy
            .backend_allowlist
            .push("local-statevector".to_string());
        let err = backend.supports(&bell(), &request, &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn lost_acknowledgement_stores_result_for_reconciliation() {
        let limits = Limits::small_for_tests();
        let caps = BackendCapabilities::mock(crate::time::now_unix(), 0, 0.0, 8, 1000);
        let backend = MockBackend::new(
            caps,
            limits,
            MockFaults {
                lost_acknowledgement: true,
                ..MockFaults::default()
            },
        )
        .unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request
            .policy
            .backend_allowlist
            .push("mock-simulator".to_string());
        let ctx = ExecuteContext::new(1, "attempt-lost", "plan");
        let err = backend.execute(&bell(), &request, &ctx).unwrap_err();
        assert_eq!(err.kind, ErrorKind::UnknownSubmission);
        let context = ReconcileContext::empty();
        let recovered = backend
            .reconcile("attempt-lost", &context)
            .unwrap()
            .unwrap();
        recovered.validate().unwrap();
        assert!(backend.reconcile("other", &context).unwrap().is_none());
    }

    #[test]
    fn registry_is_sorted_and_unique() {
        let limits = Limits::default();
        let registry = Registry::local(&limits, crate::time::now_unix()).unwrap();
        let ids: Vec<String> = registry
            .capability_snapshots()
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(ids, vec!["local-stabilizer", "local-statevector"]);
        let caps = BackendCapabilities::mock(crate::time::now_unix(), 0, 0.0, 4, 100);
        let mut registry2 = Registry::local(&limits, crate::time::now_unix()).unwrap();
        registry2
            .register(Arc::new(
                MockBackend::new(caps, limits, MockFaults::default()).unwrap(),
            ))
            .unwrap();
        assert_eq!(registry2.list().len(), 3);
    }

    #[test]
    fn optional_discovery_never_claims_unverified_capabilities() {
        for entry in discover_optional() {
            assert!(!entry.available);
            assert!(!entry.detail.is_empty());
        }
    }

    #[test]
    fn mock_requires_explicit_allowlist() {
        let limits = Limits::small_for_tests();
        let caps = BackendCapabilities::mock(crate::time::now_unix(), 0, 0.0, 8, 1000);
        let backend = MockBackend::new(caps, limits, MockFaults::default()).unwrap();
        let request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let err = backend.supports(&bell(), &request, &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn stale_capabilities_are_detected() {
        let mut caps = BackendCapabilities::mock(1, 0, 0.0, 8, 1000);
        caps.snapshot_ttl_seconds = 1;
        assert!(caps.is_stale(crate::time::now_unix()));
    }

    #[test]
    fn backend_profiles_keep_unknown_price_and_staleness_explicit() {
        let limits = Limits::small_for_tests();
        let mut caps = BackendCapabilities::mock_with_id("mock-profile", 100, 7, 0.25, 8, 1000);
        caps.cost.per_shot_microusd = None;
        caps.snapshot_ttl_seconds = 10;
        caps.evidence_class = crate::capabilities::EvidenceClass::OfflineFixture;
        caps.region = Some("fixture-region".to_string());
        let registry = Registry::new(vec![Arc::new(
            MockBackend::new(caps, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        let profile = registry.backend_profile("mock-profile", 100, 105).unwrap();
        assert!(profile.available);
        assert!(!profile.stale);
        assert!(profile.price.is_none());
        assert_eq!(profile.price_fresh, Some(true));
        assert_eq!(profile.location.as_deref(), Some("fixture-region"));
        assert_eq!(
            profile.evidence_class,
            crate::capabilities::EvidenceClass::OfflineFixture
        );
        assert!(profile.snapshot_expires_unix >= profile.observed_unix);
        let stale = registry.backend_profile("mock-profile", 100, 200).unwrap();
        assert!(stale.stale);
        assert!(registry.backend_profile("missing", 100, 105).is_none());
    }
}
