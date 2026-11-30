//! Optional advanced simulator backends implemented through a pinned Qiskit Aer
//! Python bridge. They are never selected silently: explicit backend selection
//! and approximation opt-in are required. No provider credentials or network.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use qrt_core::{
    BackendKind, Circuit, Counts, ExecutionOutcome, ExecutionResult, Limits, Result, RuntimeError,
    TerminationReason,
};
use serde_json::{json, Value};

use crate::backend::{build_outcome, check_support, Backend, ExecuteContext};
use crate::capabilities::{
    all_gates, BackendCapabilities, BackendMethod, Connectivity, CostDescriptor, QueueDescriptor,
    ResultCapability,
};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{BackendSelection, DesiredResult, ExecutionRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvancedKind {
    Noise,
    Mps,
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

pub struct AdvancedBackend {
    caps: BackendCapabilities,
    limits: Limits,
    kind: AdvancedKind,
}

impl AdvancedBackend {
    pub fn new(kind: AdvancedKind, limits: Limits, snapshot_unix: u64) -> Self {
        let (id, method, max_qubits) = match kind {
            AdvancedKind::Noise => ("local-aer-noise", BackendMethod::AerNoise, 20usize),
            AdvancedKind::Mps => ("local-aer-mps", BackendMethod::AerMps, 24usize),
        };
        let caps = BackendCapabilities {
            schema_version: crate::capabilities::CAPABILITY_SCHEMA_VERSION,
            id: id.to_string(),
            vendor: Some("qiskit-aer".to_string()),
            kind: BackendKind::Simulator,
            methods: vec![method],
            results: vec![ResultCapability::Counts],
            gates: all_gates(),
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
        };
        Self { caps, limits, kind }
    }

    fn bridge_available(&self) -> bool {
        tools_python().is_some() && worker_script().is_some()
    }
}

impl Backend for AdvancedBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn availability(&self) -> crate::backend::BackendAvailability {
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
        if !explicit {
            return Err(RuntimeError::unsupported(
                "advanced simulator requires explicit backend selection",
            ));
        }
        if !request.policy.allow_approximation {
            return Err(RuntimeError::unsupported(
                "advanced simulator requires allow_approximation opt-in",
            ));
        }
        if !matches!(request.desired, DesiredResult::Counts { .. }) {
            return Err(RuntimeError::unsupported(
                "advanced bridges expose counts only in v1",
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
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            _ => return Err(RuntimeError::unsupported("counts only")),
        };
        if context.cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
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
        let payload = json!({
            "mode": match self.kind { AdvancedKind::Noise => "noise", AdvancedKind::Mps => "mps" },
            "qasm": qasm,
            "shots": shots,
            "seed": bridge_seed,
            "options": request.backend_options,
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
        let mut counts_map = std::collections::BTreeMap::new();
        for (key, value) in document
            .get("counts")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RuntimeError::backend_unavailable("advanced worker returned no counts")
            })?
        {
            let count = value
                .as_u64()
                .ok_or_else(|| RuntimeError::backend_unavailable("invalid advanced count"))?;
            counts_map.insert(key.clone(), count);
        }
        let counts = Counts::new(circuit.clbits, shots, counts_map)?;
        let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
        let mut notes = vec![
            format!("method={}", self.caps.methods[0].as_str()),
            format!("qiskit-aer metadata={metadata}"),
            "advanced Python bridge; local simulator, not hardware".to_string(),
        ];
        if matches!(self.kind, AdvancedKind::Mps) {
            notes.push(
                "MPS/bond-truncation backend; approximation is explicit and opt-in".to_string(),
            );
        } else {
            let model = request
                .backend_options
                .get("noise_model")
                .cloned()
                .unwrap_or_else(|| "depolarizing".to_string());
            notes.push(format!(
                "explicit simulated noise model={model}; not calibrated hardware"
            ));
        }
        let mut outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            ExecutionResult::Counts { counts },
            shots,
            TerminationReason::Completed,
            notes,
        )?;
        if matches!(self.kind, AdvancedKind::Mps) {
            outcome.provenance.approximation =
                Some("matrix_product_state with configured bond/truncation controls".to_string());
        } else {
            outcome.provenance.approximation =
                Some("explicit simulated noise model; not calibrated hardware".to_string());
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
    ];
    backends.extend(crate::gpu::gpu_backends(limits, snapshot_unix));
    Ok(backends)
}

/// Metadata helper kept for reports and tests.
pub fn advanced_status() -> Value {
    json!({
        "tools_python": tools_python().map(|p| p.to_string_lossy().to_string()),
        "worker_script": worker_script().map(|p| p.to_string_lossy().to_string()),
        "noise_backend": "local-aer-noise",
        "mps_backend": "local-aer-mps",
    })
}
