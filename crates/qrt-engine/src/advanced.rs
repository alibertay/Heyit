//! Optional advanced simulator backends implemented through a pinned Qiskit Aer
//! Python bridge. They are never selected silently: explicit backend selection
//! and approximation opt-in are required. No provider credentials or network.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use qrt_core::{
    BackendKind, Circuit, Counts, ExecutionOutcome, ExecutionResult, Expectation, Gate, Limits, Op,
    Result, RuntimeError, StateVectorResult, TerminationReason,
};
use serde_json::{json, Value};

use crate::backend::{build_outcome, check_support, Backend, ExecuteContext};
use crate::capabilities::{
    all_gates, BackendCapabilities, BackendMethod, CalibrationDescriptor, ConcurrencyDescriptor,
    Connectivity, CostDescriptor, EvidenceClass, QueueDescriptor, ResultCapability,
};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{BackendSelection, DesiredResult, ExecutionRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvancedKind {
    Noise,
    Mps,
    StateVector,
    Cudaq,
}

fn tools_python() -> Option<PathBuf> {
    for name in ["QRT_ADVANCED_PYTHON", "QRT_TOOLS_PYTHON"] {
        if let Some(value) = std::env::var_os(name) {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    let candidate = if cfg!(windows) {
        Path::new(".venv-tools").join("Scripts").join("python.exe")
    } else {
        Path::new(".venv-tools").join("bin").join("python")
    };
    if candidate.exists() {
        return Some(candidate);
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidate = if cfg!(windows) {
        manifest_root
            .join(".venv-tools")
            .join("Scripts")
            .join("python.exe")
    } else {
        manifest_root.join(".venv-tools").join("bin").join("python")
    };
    candidate.exists().then_some(candidate)
}

fn worker_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_ADVANCED_WORKER") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    [
        PathBuf::from("python/qrt_advanced/advanced_worker.py"),
        PathBuf::from("../python/qrt_advanced/advanced_worker.py"),
        PathBuf::from("../../python/qrt_advanced/advanced_worker.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

fn cudaq_worker_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_CUDAQ_WORKER") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    [
        PathBuf::from("python/qrt_advanced/cudaq_worker.py"),
        PathBuf::from("../python/qrt_advanced/cudaq_worker.py"),
        PathBuf::from("../../python/qrt_advanced/cudaq_worker.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

fn cudaq_configured() -> bool {
    if cfg!(windows) {
        let distro = std::env::var("QRT_CUDAQ_WSL_DISTRO").unwrap_or_default();
        let python = std::env::var("QRT_CUDAQ_WSL_PYTHON").unwrap_or_default();
        !distro.trim().is_empty()
            && python.trim().starts_with('/')
            && tools_python().is_some()
            && cudaq_worker_script().is_some()
    } else {
        tools_python().is_some() && cudaq_worker_script().is_some()
    }
}

fn run_cudaq_bridge(payload: &Value) -> Result<Value> {
    let python = tools_python()
        .ok_or_else(|| RuntimeError::backend_unavailable("CUDA-Q bridge Python is missing"))?;
    let script = cudaq_worker_script()
        .ok_or_else(|| RuntimeError::backend_unavailable("CUDA-Q bridge script is missing"))?;
    let mut child = Command::new(&python)
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            RuntimeError::backend_unavailable(format!("failed to start CUDA-Q bridge: {error}"))
        })?;
    child
        .stdin
        .as_mut()
        .ok_or_else(|| RuntimeError::internal("CUDA-Q bridge stdin unavailable"))?
        .write_all(payload.to_string().as_bytes())
        .map_err(|error| RuntimeError::io(format!("failed to send CUDA-Q job: {error}")))?;
    let output = child
        .wait_with_output()
        .map_err(|error| RuntimeError::io(format!("CUDA-Q bridge failed: {error}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let document: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        RuntimeError::backend_unavailable(format!(
            "CUDA-Q bridge returned malformed output: {}",
            stderr.trim().chars().take(500).collect::<String>()
        ))
    })?;
    if output.status.code() != Some(0) || document.get("ok").and_then(Value::as_bool) != Some(true)
    {
        let message = document
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("CUDA-Q bridge failed");
        return Err(RuntimeError::backend_unavailable(message.to_string()));
    }
    Ok(document)
}

fn cudaq_availability() -> crate::backend::BackendAvailability {
    static CACHE: OnceLock<crate::backend::BackendAvailability> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            if cudaq_configured() {
                crate::backend::BackendAvailability {
                    available: true,
                    reason: "configured CUDA-Q bridge; explicit execution verifies the target and import".to_string(),
                }
            } else {
                crate::backend::BackendAvailability::unavailable(
                    "CUDA-Q bridge is not configured; install cudaq in an isolated WSL2/Linux Python 3.11-3.12 venv and set QRT_CUDAQ_WSL_DISTRO plus QRT_CUDAQ_WSL_PYTHON (or QRT_CUDAQ_PYTHON on Linux)",
                )
            }
        })
        .clone()
}

fn cudaq_target(request: &ExecutionRequest) -> Result<&str> {
    let target = request
        .backend_options
        .get("cudaq_target")
        .map(String::as_str)
        .unwrap_or("qpp-cpu");
    if !matches!(target, "qpp-cpu" | "nvidia") {
        return Err(RuntimeError::invalid(format!(
            "unknown CUDA-Q target '{target}'; expected qpp-cpu or nvidia"
        )));
    }
    Ok(target)
}

fn cudaq_program(circuit: &Circuit) -> Result<Vec<Value>> {
    let mut operations = Vec::new();
    for instruction in &circuit.instructions {
        match &instruction.op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                if matches!(gate, Gate::Cp) {
                    return Err(RuntimeError::unsupported(
                        "CUDA-Q PyKernel does not support the cp gate in the pinned bridge",
                    ));
                }
                let mut values = Vec::with_capacity(params.len());
                for expr in params {
                    let value = expr.as_const().ok_or_else(|| {
                        RuntimeError::invalid("circuit must be bound before execution")
                    })?;
                    values.push(Value::from(value));
                }
                operations.push(json!({
                    "gate": gate.name(),
                    "targets": targets,
                    "params": values,
                }));
            }
            Op::Barrier { .. } => {}
            Op::Measure { .. } => {}
            Op::Reset { .. } | Op::If { .. } => {
                return Err(RuntimeError::unsupported(
                    "CUDA-Q counts bridge supports terminal measurements only",
                ))
            }
        }
    }
    Ok(operations)
}

pub struct AdvancedBackend {
    caps: BackendCapabilities,
    limits: Limits,
    kind: AdvancedKind,
}

impl AdvancedBackend {
    pub fn new(kind: AdvancedKind, limits: Limits, snapshot_unix: u64) -> Self {
        let (id, method, max_qubits, results) = match kind {
            AdvancedKind::Noise => (
                "local-aer-noise",
                BackendMethod::AerNoise,
                20usize,
                vec![ResultCapability::Counts],
            ),
            AdvancedKind::Mps => (
                "local-aer-mps",
                BackendMethod::AerMps,
                24usize,
                vec![ResultCapability::Counts],
            ),
            AdvancedKind::StateVector => (
                "local-aer-statevector",
                BackendMethod::AerStateVector,
                20usize,
                vec![
                    ResultCapability::Counts,
                    ResultCapability::Expectation,
                    ResultCapability::StateVector,
                ],
            ),
            AdvancedKind::Cudaq => (
                "local-cudaq",
                BackendMethod::CudaqStateVector,
                28usize,
                vec![ResultCapability::Counts],
            ),
        };
        let (vendor, gates, snapshot_source, device_id) = match kind {
            AdvancedKind::Cudaq => (
                "nvidia-cudaq",
                cudaq_gates(),
                "cudaq_local_bridge",
                format!("python:cudaq-{id}"),
            ),
            _ => (
                "qiskit-aer",
                all_gates(),
                "qiskit_aer_local_bridge",
                format!("python:qiskit-aer-{id}"),
            ),
        };
        let caps = BackendCapabilities {
            schema_version: crate::capabilities::CAPABILITY_SCHEMA_VERSION,
            id: id.to_string(),
            vendor: Some(vendor.to_string()),
            kind: BackendKind::Simulator,
            methods: vec![method],
            results,
            gates,
            connectivity: Connectivity::Full,
            max_qubits: max_qubits.min(limits.max_qubits),
            max_shots: limits.max_shots,
            supports_mid_circuit: false,
            supports_reset: false,
            supports_conditionals: false,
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
                source: "local_python_bridge".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 86_400,
            region: None,
            snapshot_source: snapshot_source.to_string(),
            evidence_class: EvidenceClass::MeasuredLocal,
            calibration: CalibrationDescriptor {
                epoch: Some(match kind {
                    AdvancedKind::Cudaq => "cudaq-local-bridge".to_string(),
                    _ => "qiskit-aer-local-bridge".to_string(),
                }),
                source: Some(match kind {
                    AdvancedKind::Cudaq => "optional CUDA-Q WSL2/Linux bridge".to_string(),
                    _ => "local pinned Qiskit Aer bridge".to_string(),
                }),
                updated_unix: Some(snapshot_unix),
                ttl_seconds: Some(86_400),
            },
            concurrency: ConcurrencyDescriptor {
                max_concurrent_jobs: Some(1),
                max_queue_depth: None,
            },
            max_memory_bytes: None,
            device_id: Some(device_id),
        };
        Self { caps, limits, kind }
    }

    fn bridge_available(&self) -> bool {
        tools_python().is_some() && worker_script().is_some()
    }
}

fn cudaq_gates() -> Vec<Gate> {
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
    ]
}

impl AdvancedBackend {
    fn execute_cudaq(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome> {
        let measurements = qrt_sim::terminal_measurement_map(circuit).ok_or_else(|| {
            RuntimeError::unsupported("CUDA-Q bridge requires terminal-only measurements")
        })?;
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            _ => {
                return Err(RuntimeError::unsupported(
                    "CUDA-Q bridge exposes terminal counts only",
                ))
            }
        };
        let target = cudaq_target(request)?;
        let payload = json!({
            "mode": "cudaq_counts",
            "qubits": circuit.qubits,
            "clbits": circuit.clbits,
            "ops": cudaq_program(circuit)?,
            "measurements": measurements,
            "shots": shots,
            "seed": context.seed,
            "target": target,
        });
        let document = run_cudaq_bridge(&payload)?;
        let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
        let mut counts_map = std::collections::BTreeMap::new();
        for (key, value) in document
            .get("counts")
            .and_then(Value::as_object)
            .ok_or_else(|| RuntimeError::backend_unavailable("CUDA-Q returned no counts"))?
        {
            let count = value.as_u64().ok_or_else(|| {
                RuntimeError::backend_unavailable("CUDA-Q returned an invalid count")
            })?;
            counts_map.insert(key.clone(), count);
        }
        let counts = Counts::new(circuit.clbits, shots, counts_map)?;
        let mut outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            ExecutionResult::Counts { counts },
            shots,
            TerminationReason::Completed,
            vec![
                format!("method={}", self.caps.methods[0].as_str()),
                format!("cudaq_target={target}"),
                format!("cudaq metadata={metadata}"),
                "optional CUDA-Q local-target execution through an isolated WSL2/Linux bridge; not hardware"
                    .to_string(),
            ],
        )?;
        outcome.provenance.engine = Some(format!("cudaq({target})"));
        outcome.validate()?;
        Ok(outcome)
    }
}

impl Backend for AdvancedBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn availability(&self) -> crate::backend::BackendAvailability {
        if matches!(self.kind, AdvancedKind::Cudaq) {
            return cudaq_availability();
        }
        if self.bridge_available() {
            crate::backend::BackendAvailability::available()
        } else {
            crate::backend::BackendAvailability::unavailable(
                "advanced Python tool environment or worker script is missing",
            )
        }
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()> {
        check_support(&self.caps, circuit, request, limits)?;
        let explicit =
            matches!(&request.backend, BackendSelection::Id { id } if id == &self.caps.id);
        let policy_opt_in = request.policy.allow_external_engines
            || request
                .policy
                .backend_allowlist
                .iter()
                .any(|allowed| allowed == &self.caps.id);
        if !explicit && !policy_opt_in {
            return Err(RuntimeError::unsupported(
                "advanced simulator requires explicit backend selection or allow_external_engines policy opt-in",
            ));
        }
        match self.kind {
            AdvancedKind::Noise | AdvancedKind::Mps => {
                if !request.policy.allow_approximation {
                    return Err(RuntimeError::unsupported(
                        "advanced simulator requires allow_approximation opt-in",
                    ));
                }
                if !matches!(request.desired, DesiredResult::Counts { .. }) {
                    return Err(RuntimeError::unsupported(
                        "advanced noise/MPS bridges expose counts only in v1",
                    ));
                }
                if qrt_sim::terminal_measurement_map(circuit).is_none() {
                    return Err(RuntimeError::unsupported(
                        "advanced bridges require terminal-only measurements",
                    ));
                }
                if matches!(self.kind, AdvancedKind::Noise) {
                    let model = request
                        .backend_options
                        .get("noise_model")
                        .map(String::as_str)
                        .unwrap_or("depolarizing");
                    if !matches!(
                        model,
                        "bit_flip" | "phase_flip" | "depolarizing" | "amplitude_damping"
                    ) {
                        return Err(RuntimeError::invalid(format!(
                            "unknown noise model '{model}'"
                        )));
                    }
                }
            }
            AdvancedKind::StateVector => match &request.desired {
                DesiredResult::Counts { .. } => {
                    if qrt_sim::terminal_measurement_map(circuit).is_none() {
                        return Err(RuntimeError::unsupported(
                            "Aer statevector counts require terminal-only measurements",
                        ));
                    }
                }
                DesiredResult::StateVector => {}
                DesiredResult::Expectation { estimation, .. } => {
                    if !matches!(estimation, crate::request::EstimationMode::Exact) {
                        return Err(RuntimeError::unsupported(
                            "Aer statevector expectation supports exact estimation only",
                        ));
                    }
                }
            },
            AdvancedKind::Cudaq => {
                if !matches!(request.desired, DesiredResult::Counts { .. }) {
                    return Err(RuntimeError::unsupported(
                        "CUDA-Q bridge exposes terminal counts only",
                    ));
                }
                if qrt_sim::terminal_measurement_map(circuit).is_none() {
                    return Err(RuntimeError::unsupported(
                        "CUDA-Q bridge requires terminal-only measurements",
                    ));
                }
                cudaq_target(request)?;
            }
        }
        Ok(())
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
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        if matches!(self.kind, AdvancedKind::Cudaq) {
            return self.execute_cudaq(circuit, request, context);
        }
        let python = tools_python().ok_or_else(|| {
            RuntimeError::backend_unavailable("advanced Python tool environment is missing")
        })?;
        let script = worker_script().ok_or_else(|| {
            RuntimeError::backend_unavailable("advanced worker script is missing")
        })?;
        let qasm = qrt_core::qasm::export_qasm(circuit)?;
        // Qiskit Aer's seed_simulator is a 32-bit value. The full QRT seed is
        // retained in provenance; the bridge seed is explicitly documented as a
        // deterministic projection rather than silently passing an invalid u64.
        let bridge_seed = context.seed & 0xFFFF_FFFF;
        let (mode, observable_value, shots) = match (&self.kind, &request.desired) {
            (AdvancedKind::Noise, DesiredResult::Counts { shots }) => {
                ("noise", serde_json::Value::Null, *shots)
            }
            (AdvancedKind::Mps, DesiredResult::Counts { shots }) => {
                ("mps", serde_json::Value::Null, *shots)
            }
            (AdvancedKind::StateVector, DesiredResult::Counts { shots }) => {
                ("aer_statevector_counts", serde_json::Value::Null, *shots)
            }
            (AdvancedKind::StateVector, DesiredResult::StateVector) => {
                ("aer_statevector", serde_json::Value::Null, 1)
            }
            (
                AdvancedKind::StateVector,
                DesiredResult::Expectation {
                    observable,
                    estimation: crate::request::EstimationMode::Exact,
                },
            ) => {
                let terms: Vec<serde_json::Value> = observable
                    .terms
                    .iter()
                    .map(|term| {
                        json!({
                            "coefficient": term.coefficient,
                            "paulis": term.paulis.iter().map(|pauli| pauli.as_char()).collect::<String>(),
                        })
                    })
                    .collect();
                ("aer_statevector_expectation", json!(terms), 1)
            }
            _ => {
                return Err(RuntimeError::unsupported(
                    "unsupported advanced result request",
                ))
            }
        };
        let payload = json!({
            "mode": mode,
            "qasm": qasm,
            "shots": shots,
            "seed": bridge_seed,
            "options": request.backend_options,
            "observable": observable_value,
        });
        let mut child = Command::new(&python)
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                RuntimeError::backend_unavailable(format!("failed to start advanced worker: {e}"))
            })?;
        child
            .stdin
            .as_mut()
            .ok_or_else(|| RuntimeError::internal("advanced worker stdin unavailable"))?
            .write_all(payload.to_string().as_bytes())
            .map_err(|e| RuntimeError::io(format!("failed to send advanced job: {e}")))?;
        let output = child
            .wait_with_output()
            .map_err(|e| RuntimeError::io(format!("advanced worker failed: {e}")))?;
        if context.cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let document: Value = serde_json::from_str(&stdout).map_err(|_| {
            RuntimeError::backend_unavailable(format!(
                "advanced worker returned malformed output: {}",
                stderr.trim().chars().take(500).collect::<String>()
            ))
        })?;
        if output.status.code() != Some(0)
            || document.get("ok").and_then(Value::as_bool) != Some(true)
        {
            let message = document
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("advanced worker failed");
            return Err(RuntimeError::backend_unavailable(message.to_string()));
        }
        let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
        let (result, completed_shots, termination) = match &request.desired {
            DesiredResult::Counts { shots } => {
                let mut counts_map = std::collections::BTreeMap::new();
                for (key, value) in document
                    .get("counts")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        RuntimeError::backend_unavailable("advanced worker returned no counts")
                    })?
                {
                    let count = value.as_u64().ok_or_else(|| {
                        RuntimeError::backend_unavailable("invalid advanced count")
                    })?;
                    counts_map.insert(key.clone(), count);
                }
                let counts = Counts::new(circuit.clbits, *shots, counts_map)?;
                (
                    ExecutionResult::Counts { counts },
                    *shots,
                    TerminationReason::Completed,
                )
            }
            DesiredResult::StateVector => {
                let amplitudes = document
                    .get("statevector")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        RuntimeError::backend_unavailable("advanced worker returned no statevector")
                    })?
                    .iter()
                    .map(|value| {
                        let pair = value.as_array().ok_or_else(|| {
                            RuntimeError::backend_unavailable("invalid advanced amplitude")
                        })?;
                        let re = pair.first().and_then(Value::as_f64).ok_or_else(|| {
                            RuntimeError::backend_unavailable("invalid advanced amplitude real")
                        })?;
                        let im = pair.get(1).and_then(Value::as_f64).ok_or_else(|| {
                            RuntimeError::backend_unavailable("invalid advanced amplitude imag")
                        })?;
                        Ok([re, im])
                    })
                    .collect::<Result<Vec<_>>>()?;
                (
                    ExecutionResult::StateVector {
                        state_vector: StateVectorResult::new(circuit.qubits, amplitudes)?,
                    },
                    0,
                    TerminationReason::Completed,
                )
            }
            DesiredResult::Expectation { observable, .. } => {
                let value = document
                    .get("expectation")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| {
                        RuntimeError::backend_unavailable(
                            "advanced worker returned no expectation value",
                        )
                    })?;
                let mut expectation = Expectation::exact(value, observable.terms.len())?;
                expectation.method = "aer_statevector_exact".to_string();
                expectation.assumptions =
                    "Exact statevector evolution in pinned Qiskit Aer with f64 arithmetic; the observable contraction is a local numerical calculation. No hardware claim."
                        .to_string();
                (
                    ExecutionResult::Expectation { expectation },
                    0,
                    TerminationReason::Completed,
                )
            }
        };
        let mut notes = vec![
            format!("method={}", self.caps.methods[0].as_str()),
            format!("qiskit-aer metadata={metadata}"),
            "advanced Python bridge; local simulator, not hardware".to_string(),
        ];
        match self.kind {
            AdvancedKind::Mps => notes.push(
                "MPS/bond-truncation backend; approximation is explicit and opt-in".to_string(),
            ),
            AdvancedKind::Noise => {
                let model = request
                    .backend_options
                    .get("noise_model")
                    .cloned()
                    .unwrap_or_else(|| "depolarizing".to_string());
                notes.push(format!(
                    "explicit simulated noise model={model}; not calibrated hardware"
                ));
            }
            AdvancedKind::StateVector => {
                notes.push(
                    "pinned Qiskit Aer statevector method; exact local simulation".to_string(),
                );
            }
            AdvancedKind::Cudaq => {
                notes.push("optional CUDA-Q bridge; not hardware".to_string());
            }
        }
        let mut outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            result,
            completed_shots,
            termination,
            notes,
        )?;
        match self.kind {
            AdvancedKind::Mps => {
                outcome.provenance.approximation = Some(
                    "matrix_product_state with configured bond/truncation controls".to_string(),
                );
            }
            AdvancedKind::Noise => {
                outcome.provenance.approximation =
                    Some("explicit simulated noise model; not calibrated hardware".to_string());
            }
            AdvancedKind::StateVector => {
                outcome.provenance.engine = Some("qiskit-aer(statevector)".to_string());
            }
            AdvancedKind::Cudaq => {
                outcome.provenance.engine = Some("cudaq".to_string());
            }
        }
        outcome.provenance.notes.push(format!(
            "advanced_worker_metadata={}",
            metadata.to_string().chars().take(1000).collect::<String>()
        ));
        outcome.validate()?;
        Ok(outcome)
    }
}
/// Advanced backends are always registered by `local_v2`; availability is checked
/// separately and auto planning never selects them without explicit opt-in.
pub fn advanced_backends(limits: &Limits, snapshot_unix: u64) -> Result<Vec<Arc<dyn Backend>>> {
    let mut backends: Vec<Arc<dyn Backend>> = vec![
        Arc::new(AdvancedBackend::new(
            AdvancedKind::Noise,
            *limits,
            snapshot_unix,
        )),
        Arc::new(AdvancedBackend::new(
            AdvancedKind::Mps,
            *limits,
            snapshot_unix,
        )),
        Arc::new(AdvancedBackend::new(
            AdvancedKind::StateVector,
            *limits,
            snapshot_unix,
        )),
        Arc::new(AdvancedBackend::new(
            AdvancedKind::Cudaq,
            *limits,
            snapshot_unix,
        )),
    ];
    backends.extend(crate::gpu::gpu_backends(limits, snapshot_unix));
    Ok(backends)
}

/// Optional external engine status. The pinned Windows Python 3.13 environment
/// has no compatible cudaq wheel; the supported path is an isolated Linux/WSL2
/// Python 3.11-3.12 venv configured through environment variables. No claim is
/// made unless that configured bridge imports successfully.
pub fn cudaq_status() -> Value {
    let documented = "Install cudaq in an isolated Linux or WSL2 Python 3.11/3.12 venv, then set QRT_CUDAQ_WSL_DISTRO and QRT_CUDAQ_WSL_PYTHON (Windows) or QRT_CUDAQ_PYTHON (Linux). The pinned Windows Python 3.13 environment has no compatible wheel.";
    if !cudaq_configured() {
        return json!({
            "status": "BLOCKED_ENV",
            "available": false,
            "reason": "CUDA-Q bridge is not configured on this host; the pinned Windows Python 3.13 .venv-tools has no compatible cudaq wheel. Configure the documented isolated WSL2/Linux bridge to enable it.",
            "claim": "No CUDA-Q local target execution is claimed when the bridge is not configured.",
            "documented_install": documented,
        });
    }
    match run_cudaq_bridge(&json!({"mode": "cudaq_status"})) {
        Ok(document) => {
            let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
            json!({
                "status": "AVAILABLE_VERIFIED",
                "available": true,
                "reason": "configured CUDA-Q bridge imported successfully; actual qpp-cpu/nvidia target execution is recorded by tests/advanced/cudaq_wsl_tests.py",
                "metadata": metadata,
                "claim": "Local CUDA-Q target execution was verified on the configured bridge; this is not a hardware-QPU or provider claim.",
                "documented_install": documented,
            })
        }
        Err(error) => json!({
            "status": "BLOCKED_ENV",
            "available": false,
            "reason": format!("configured CUDA-Q bridge failed its import probe: {}", error.message),
            "claim": "No CUDA-Q target execution is claimed by this run.",
            "documented_install": documented,
        }),
    }
}

/// Metadata helper kept for reports and tests.
pub fn advanced_status() -> Value {
    json!({
        "tools_python": tools_python().map(|p| p.to_string_lossy().to_string()),
        "worker_script": worker_script().map(|p| p.to_string_lossy().to_string()),
        "noise_backend": "local-aer-noise",
        "mps_backend": "local-aer-mps",
        "statevector_backend": "local-aer-statevector",
        "cudaq_backend": "local-cudaq",
        "cudaq": cudaq_status(),
        "stim": {"status": "OPTIONAL_NOT_EXPOSED", "reason": "No parity-certified Stim backend is registered in HR18; pinned Stim remains an oracle/benchmark tool."},
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Backend;
    use crate::request::EstimationMode;
    use qrt_core::{Gate, PauliSum};

    fn bell_counts() -> Circuit {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        circuit
    }

    fn bell_unitary() -> Circuit {
        let mut circuit = Circuit::new(2, 0);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit
    }

    #[test]
    fn statevector_capability_is_exact_and_explicit() {
        let limits = Limits::default();
        let backend = AdvancedBackend::new(AdvancedKind::StateVector, limits, 1);
        let caps = backend.capabilities();
        caps.validate().unwrap();
        assert_eq!(caps.id, "local-aer-statevector");
        assert_eq!(caps.methods, vec![BackendMethod::AerStateVector]);
        assert!(caps.supports_result("counts"));
        assert!(caps.supports_result("expectation"));
        assert!(caps.supports_result("state_vector"));
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let error = backend
            .supports(&bell_counts(), &request, &limits)
            .unwrap_err();
        assert_eq!(error.kind, qrt_core::ErrorKind::Unsupported);
        request.backend = BackendSelection::Id {
            id: "local-aer-statevector".to_string(),
        };
        backend.supports(&bell_counts(), &request, &limits).unwrap();
        assert!(!request.policy.allow_approximation);
    }

    #[test]
    fn cudaq_capability_is_explicit_counts_only() {
        let limits = Limits::default();
        let backend = AdvancedBackend::new(AdvancedKind::Cudaq, limits, 1);
        let caps = backend.capabilities();
        caps.validate().unwrap();
        assert_eq!(caps.id, "local-cudaq");
        assert_eq!(caps.methods, vec![BackendMethod::CudaqStateVector]);
        assert!(caps.supports_result("counts"));
        assert!(!caps.supports_result("expectation"));
        assert!(!caps.supports_result("state_vector"));
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let error = backend
            .supports(&bell_counts(), &request, &limits)
            .unwrap_err();
        assert_eq!(error.kind, qrt_core::ErrorKind::Unsupported);
        request.backend = BackendSelection::Id {
            id: "local-cudaq".to_string(),
        };
        backend.supports(&bell_counts(), &request, &limits).unwrap();
        let mut cp = Circuit::new(2, 2);
        cp.add_gate(Gate::H, &[0]).unwrap();
        cp.add_gate_expr(
            Gate::Cp,
            &[0, 1],
            vec![qrt_core::Expr::constant(0.3).unwrap()],
        )
        .unwrap();
        cp.measure_all().unwrap();
        let error = backend.supports(&cp, &request, &limits).unwrap_err();
        assert_eq!(error.kind, qrt_core::ErrorKind::Unsupported);
    }

    #[test]
    fn fixed_shot_expectation_is_typed_unsupported_for_aer_statevector() {
        let limits = Limits::default();
        let backend = AdvancedBackend::new(AdvancedKind::StateVector, limits, 1);
        let mut request = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("ZZ", 2, None).unwrap(),
            estimation: EstimationMode::FixedShot {
                shots: 10,
                confidence: 0.95,
            },
        });
        request.backend = BackendSelection::Id {
            id: "local-aer-statevector".to_string(),
        };
        let error = backend
            .supports(&bell_unitary(), &request, &limits)
            .unwrap_err();
        assert_eq!(error.kind, qrt_core::ErrorKind::Unsupported);
    }

    #[test]
    fn aer_statevector_actual_counts_and_expectation_when_bridge_available() {
        let limits = Limits::default();
        let backend = AdvancedBackend::new(AdvancedKind::StateVector, limits, 1);
        if !backend.availability().available {
            eprintln!("BLOCKED_ENV: pinned Qiskit Aer bridge is unavailable");
            return;
        }
        let mut counts_request = ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
        counts_request.backend = BackendSelection::Id {
            id: "local-aer-statevector".to_string(),
        };
        let context = ExecuteContext::new(7, "aer-counts", "plan");
        let outcome = backend
            .execute(&bell_counts(), &counts_request, &context)
            .unwrap();
        outcome.validate().unwrap();
        assert_eq!(
            outcome.provenance.engine.as_deref(),
            Some("qiskit-aer(statevector)")
        );
        match outcome.result {
            ExecutionResult::Counts { counts } => {
                assert!(counts.counts.keys().all(|key| key == "00" || key == "11"));
            }
            _ => panic!("expected counts"),
        }

        let mut expectation_request = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("ZZ", 2, None).unwrap(),
            estimation: EstimationMode::Exact,
        });
        expectation_request.backend = BackendSelection::Id {
            id: "local-aer-statevector".to_string(),
        };
        let outcome = backend
            .execute(
                &bell_unitary(),
                &expectation_request,
                &ExecuteContext::new(7, "aer-expectation", "plan"),
            )
            .unwrap();
        outcome.validate().unwrap();
        match outcome.result {
            ExecutionResult::Expectation { expectation } => {
                assert!(expectation.exact);
                assert!((expectation.value - 1.0).abs() < 1e-9);
                assert_eq!(expectation.method, "aer_statevector_exact");
            }
            _ => panic!("expected expectation"),
        }
    }
}
