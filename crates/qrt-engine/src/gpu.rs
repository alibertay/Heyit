//! Real CUDA state-vector backend through the pinned CuPy GPU worker. Requires
//! explicit selection; there is no CPU fallback or fake device label.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use qrt_core::{
    BackendKind, Circuit, Counts, ExecutionOutcome, ExecutionResult, Limits, Result, RuntimeError,
    StateVectorResult, TerminationReason,
};
use serde_json::{json, Value};

use crate::backend::{build_outcome, check_support, Backend, BackendAvailability, ExecuteContext};
use crate::capabilities::{
    all_gates, BackendCapabilities, BackendMethod, Connectivity, CostDescriptor, QueueDescriptor,
    ResultCapability,
};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{BackendSelection, DesiredResult, ExecutionRequest};

fn python() -> Option<PathBuf> {
    for name in ["QRT_GPU_PYTHON", "QRT_ADVANCED_PYTHON", "QRT_TOOLS_PYTHON"] {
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

fn worker() -> Option<PathBuf> {
    [
        PathBuf::from("python/qrt_gpu/gpu_worker.py"),
        PathBuf::from("../python/qrt_gpu/gpu_worker.py"),
        PathBuf::from("../../python/qrt_gpu/gpu_worker.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

pub struct GpuBackend {
    caps: BackendCapabilities,
    limits: Limits,
}

impl GpuBackend {
    pub fn new(limits: Limits, snapshot_unix: u64) -> Self {
        let caps = BackendCapabilities {
            schema_version: crate::capabilities::CAPABILITY_SCHEMA_VERSION,
            id: "local-gpu-statevector".to_string(),
            vendor: Some("nvidia-cupy".to_string()),
            kind: BackendKind::Simulator,
            methods: vec![BackendMethod::CudaStateVector],
            results: vec![ResultCapability::Counts, ResultCapability::StateVector],
            gates: all_gates(),
            connectivity: Connectivity::Full,
            max_qubits: 24.min(limits.max_qubits),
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
                source: "local_gpu_bridge".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 86_400,
            region: None,
        };
        Self { caps, limits }
    }

    fn bridge_available() -> bool {
        python().is_some() && worker().is_some()
    }

    fn run_worker(payload: Value) -> Result<Value> {
        let python = python().ok_or_else(|| {
            RuntimeError::backend_unavailable("GPU Python/CuPy environment is missing")
        })?;
        let script = worker()
            .ok_or_else(|| RuntimeError::backend_unavailable("GPU worker script is missing"))?;
        let mut child = Command::new(&python)
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                RuntimeError::backend_unavailable(format!("failed to start GPU worker: {e}"))
            })?;
        child
            .stdin
            .as_mut()
            .ok_or_else(|| RuntimeError::internal("GPU worker stdin unavailable"))?
            .write_all(payload.to_string().as_bytes())
            .map_err(|e| RuntimeError::io(format!("failed to send GPU job: {e}")))?;
        let output = child
            .wait_with_output()
            .map_err(|e| RuntimeError::io(format!("GPU worker failed: {e}")))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let document: Value = serde_json::from_str(&stdout).map_err(|_| {
            RuntimeError::backend_unavailable(format!(
                "GPU worker returned malformed output: {}",
                stderr.trim().chars().take(500).collect::<String>()
            ))
        })?;
        if output.status.code() != Some(0)
            || document.get("ok").and_then(Value::as_bool) != Some(true)
        {
            let message = document
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("GPU worker failed");
            return Err(RuntimeError::backend_unavailable(message.to_string()));
        }
        Ok(document)
    }
}

impl Backend for GpuBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn availability(&self) -> BackendAvailability {
        if Self::bridge_available() {
            BackendAvailability::available()
        } else {
            BackendAvailability::unavailable(
                "CUDA CuPy environment or GPU worker script is missing",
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
                "GPU statevector requires explicit backend selection",
            ));
        }
        if matches!(request.desired, DesiredResult::StateVector) && circuit.qubits > 20 {
            return Err(RuntimeError::budget(
                "GPU statevector output is limited to 20 qubits in v1",
            ));
        }
        if matches!(request.desired, DesiredResult::Counts { .. })
            && qrt_sim::terminal_measurement_map(circuit).is_none()
        {
            return Err(RuntimeError::unsupported(
                "GPU counts require terminal-only measurements",
            ));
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
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            DesiredResult::StateVector => 1,
            _ => {
                return Err(RuntimeError::unsupported(
                    "GPU bridge supports counts/statevector only",
                ))
            }
        };
        let qasm = qrt_core::qasm::export_qasm(circuit)?;
        let mode = if matches!(request.desired, DesiredResult::StateVector) {
            "statevector"
        } else {
            "counts"
        };
        let document = Self::run_worker(json!({
            "mode": mode,
            "qasm": qasm,
            "shots": shots,
            "seed": context.seed,
        }))?;
        let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
        let device = metadata
            .get("device")
            .and_then(Value::as_str)
            .unwrap_or("CUDA device");
        let result = if matches!(request.desired, DesiredResult::StateVector) {
            let amplitudes = document
                .get("amplitudes")
                .and_then(Value::as_array)
                .ok_or_else(|| RuntimeError::backend_unavailable("GPU statevector missing"))?
                .iter()
                .map(|value| {
                    let pair = value.as_array().ok_or_else(|| {
                        RuntimeError::backend_unavailable("invalid GPU amplitude")
                    })?;
                    let re = pair.first().and_then(Value::as_f64).ok_or_else(|| {
                        RuntimeError::backend_unavailable("invalid GPU amplitude real part")
                    })?;
                    let im = pair.get(1).and_then(Value::as_f64).ok_or_else(|| {
                        RuntimeError::backend_unavailable("invalid GPU amplitude imag part")
                    })?;
                    Ok([re, im])
                })
                .collect::<Result<Vec<_>>>()?;
            ExecutionResult::StateVector {
                state_vector: StateVectorResult::new(circuit.qubits, amplitudes)?,
            }
        } else {
            let mut counts_map = std::collections::BTreeMap::new();
            for (key, value) in document
                .get("counts")
                .and_then(Value::as_object)
                .ok_or_else(|| RuntimeError::backend_unavailable("GPU counts missing"))?
            {
                counts_map.insert(
                    key.clone(),
                    value
                        .as_u64()
                        .ok_or_else(|| RuntimeError::backend_unavailable("invalid GPU count"))?,
                );
            }
            ExecutionResult::Counts {
                counts: Counts::new(circuit.clbits, shots, counts_map)?,
            }
        };
        let completed_shots = if matches!(request.desired, DesiredResult::StateVector) {
            0
        } else {
            shots
        };
        let outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            result,
            completed_shots,
            TerminationReason::Completed,
            vec![
                format!("method={}", self.caps.methods[0].as_str()),
                format!("GPU device={device}"),
                format!("GPU metadata={metadata}"),
                "real CuPy/CUDA execution; no CPU fallback".to_string(),
            ],
        )?;
        outcome.validate()?;
        Ok(outcome)
    }
}

pub fn gpu_backends(limits: &Limits, snapshot_unix: u64) -> Vec<Arc<dyn Backend>> {
    vec![Arc::new(GpuBackend::new(*limits, snapshot_unix))]
}
