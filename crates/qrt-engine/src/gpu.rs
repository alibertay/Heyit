//! Real CUDA state-vector backend through the pinned CuPy worker.
//!
//! Warm execution uses a long-lived framed-IPC worker (`gpu_daemon.py`) owned by
//! this backend: lazy start, one CUDA context per worker, request ids, bounded
//! queue/payloads, deadlines, typed failures and deterministic shutdown. An
//! isolated one-shot path remains available through `QRT_GPU_ONESHOT=1` or when
//! the daemon script is absent. There is no CPU fallback and no fake device
//! label.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use qrt_core::{
    BackendKind, CancelToken, Circuit, Counts, ExecutionOutcome, ExecutionResult, Limits, Result,
    RuntimeError, StateVectorResult, TerminationReason,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::backend::{build_outcome, check_support, Backend, BackendAvailability, ExecuteContext};
use crate::capabilities::{
    all_gates, BackendCapabilities, BackendMethod, CalibrationDescriptor, ConcurrencyDescriptor,
    Connectivity, CostDescriptor, EvidenceClass, QueueDescriptor, ResultCapability,
};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{BackendSelection, DesiredResult, ExecutionRequest};

pub const GPU_PROTOCOL_VERSION: u32 = 1;
pub const MAX_PARENT_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const GPU_MAX_QUBITS: usize = 24;
pub const GPU_STATEVECTOR_MAX_QUBITS: usize = 20;
const DEVICE_CACHE_TTL: Duration = Duration::from_secs(300);
const WORKSPACE_OVERHEAD_BYTES: u64 = 64 * 1024 * 1024;
const WORKSPACE_STATE_FACTOR: u64 = 5;
const DEFAULT_MAX_QUEUE: usize = 8;
const DEFAULT_IDLE_SECONDS: f64 = 300.0;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 900_000;
/// Automatic routing is deliberately conservative: no measured warm GPU win exists
/// in the HR06 range (<=22q), so an auto candidate must exceed the CPU heuristic
/// estimate by this factor to be selected. Forced selection uses the warm model.
const AUTO_ROUTING_SAFETY_FACTOR: f64 = 50.0;

fn workspace_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(relative)
}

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
    if candidate.exists() {
        return Some(candidate);
    }
    let workspace = workspace_path(if cfg!(windows) {
        ".venv-tools/Scripts/python.exe"
    } else {
        ".venv-tools/bin/python"
    });
    workspace.exists().then_some(workspace)
}

fn worker_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_GPU_WORKER") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    [
        PathBuf::from("python/qrt_gpu/gpu_daemon.py"),
        PathBuf::from("../python/qrt_gpu/gpu_daemon.py"),
        PathBuf::from("../../python/qrt_gpu/gpu_daemon.py"),
        workspace_path("python/qrt_gpu/gpu_daemon.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

fn oneshot_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_GPU_ONESHOT_WORKER") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    [
        PathBuf::from("python/qrt_gpu/gpu_worker.py"),
        PathBuf::from("../python/qrt_gpu/gpu_worker.py"),
        PathBuf::from("../../python/qrt_gpu/gpu_worker.py"),
        workspace_path("python/qrt_gpu/gpu_worker.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(default)
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
struct GpuSettings {
    max_queue: usize,
    idle_timeout: Duration,
    request_timeout: Duration,
    max_workspace_bytes: Option<u64>,
    auto: bool,
    oneshot: bool,
}

impl GpuSettings {
    fn from_env() -> Self {
        let max_queue =
            env_u64("QRT_GPU_MAX_QUEUE", DEFAULT_MAX_QUEUE as u64).clamp(1, 256) as usize;
        let idle_seconds = env_f64("QRT_GPU_IDLE_SECS", DEFAULT_IDLE_SECONDS);
        let timeout_ms = env_u64("QRT_GPU_REQUEST_TIMEOUT_MS", DEFAULT_REQUEST_TIMEOUT_MS).max(1);
        let cap_mb = std::env::var("QRT_GPU_MAX_WORKSPACE_MB")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok());
        Self {
            max_queue,
            idle_timeout: Duration::from_secs_f64(idle_seconds),
            request_timeout: Duration::from_millis(timeout_ms),
            max_workspace_bytes: cap_mb.and_then(|mb| mb.checked_mul(1024 * 1024)),
            auto: env_flag("QRT_GPU_AUTO"),
            oneshot: env_flag("QRT_GPU_ONESHOT"),
        }
    }
}

/// Cached, sourced GPU device facts. `probe_unix` is the Unix second at which
/// the persistent worker last reported them; stale facts must not be treated as
/// current availability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuDeviceFacts {
    pub device_index: u32,
    pub device: String,
    pub compute_capability: String,
    pub total_memory_bytes: u64,
    pub free_memory_bytes: u64,
    pub driver_version: u64,
    pub runtime_version: u64,
    pub cupy_version: String,
    pub pid: u32,
    pub context_id: String,
    pub context_init_count: u64,
    pub context_init_seconds: f64,
    pub probe_unix: u64,
}

/// Admission separates three questions: is the method supported, is the bridge
/// available, and may this concrete request actually run under the measured
/// memory/device envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuAdmission {
    pub supported: bool,
    pub available: bool,
    pub admitted: bool,
    pub reason: String,
    pub qubits: usize,
    pub shots: u64,
    pub state_bytes: Option<u64>,
    pub workspace_bytes: Option<u64>,
    pub max_workspace_bytes: Option<u64>,
    pub free_memory_bytes: Option<u64>,
    pub facts_age_seconds: Option<u64>,
}

/// Latency coefficients fitted from the measured HR04 warm persistent-worker
/// trace. Values are conservative for routing; they are not a hardware claim.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuLatencyModel {
    pub fixed_seconds: f64,
    /// Python/CuPy per-gate launch and reshape overhead observed in HR04.
    pub per_gate_seconds: f64,
    pub per_gate_amplitude_seconds: f64,
    pub h2d_seconds_per_byte: f64,
    pub d2h_seconds_per_byte: f64,
    pub statevector_d2h_seconds_per_byte: f64,
    pub sample_seconds_per_shot: f64,
}

impl Default for GpuLatencyModel {
    fn default() -> Self {
        Self {
            // Calibrated against `artifacts/reports/hr04_gpu_profile.json`.
            // Fixed cost is a warm daemon round trip; the per-gate term captures
            // measured Python/CuPy launch overhead that dominates small states.
            // Kept deliberately pessimistic (1.5x).
            fixed_seconds: 0.010,
            per_gate_seconds: 2.5e-4,
            per_gate_amplitude_seconds: 4.0e-10,
            h2d_seconds_per_byte: 2.0e-11,
            d2h_seconds_per_byte: 4.0e-11,
            statevector_d2h_seconds_per_byte: 4.0e-11,
            sample_seconds_per_shot: 8.0e-8,
        }
    }
}

impl GpuLatencyModel {
    pub fn predict_seconds(
        &self,
        qubits: usize,
        gates: usize,
        shots: u64,
        statevector: bool,
    ) -> Option<f64> {
        if qubits == 0 || qubits > GPU_MAX_QUBITS {
            return None;
        }
        let amplitudes = 2f64.powi(qubits as i32);
        if !amplitudes.is_finite() {
            return None;
        }
        let gate_term = (gates.max(1) as f64)
            * (self.per_gate_seconds + amplitudes * self.per_gate_amplitude_seconds)
            * 1.5;
        let h2d = amplitudes * 16.0 * self.h2d_seconds_per_byte;
        let d2h = if statevector {
            amplitudes * 16.0 * self.statevector_d2h_seconds_per_byte
        } else {
            amplitudes * 8.0 * self.d2h_seconds_per_byte
                + (shots as f64) * self.sample_seconds_per_shot
        };
        let total = self.fixed_seconds + gate_term + h2d + d2h;
        total.is_finite().then_some(total)
    }
}

static DEVICE_CACHE: OnceLock<Mutex<Option<(GpuDeviceFacts, Instant)>>> = OnceLock::new();

fn device_cache() -> &'static Mutex<Option<(GpuDeviceFacts, Instant)>> {
    DEVICE_CACHE.get_or_init(|| Mutex::new(None))
}

fn now_unix() -> u64 {
    crate::time::now_unix()
}

fn cache_facts(facts: GpuDeviceFacts) {
    if let Ok(mut guard) = device_cache().lock() {
        *guard = Some((facts, Instant::now()));
    }
}

/// Cached device facts, or `None` when no probe has run or the snapshot is
/// stale. Never starts a subprocess.
pub fn cached_device_facts() -> Option<GpuDeviceFacts> {
    let guard = device_cache().lock().ok()?;
    let (facts, at) = guard.as_ref()?;
    if at.elapsed() > DEVICE_CACHE_TTL {
        return None;
    }
    Some(facts.clone())
}

pub fn invalidate_device_facts() {
    if let Ok(mut guard) = device_cache().lock() {
        *guard = None;
    }
}

fn facts_from_metadata(metadata: &Value) -> Option<GpuDeviceFacts> {
    Some(GpuDeviceFacts {
        device_index: metadata.get("device_index")?.as_u64()? as u32,
        device: metadata.get("device")?.as_str()?.to_string(),
        compute_capability: metadata
            .get("compute_capability")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        total_memory_bytes: metadata.get("total_memory_bytes")?.as_u64()?,
        free_memory_bytes: metadata.get("free_memory_bytes")?.as_u64()?,
        driver_version: metadata.get("driver_version")?.as_u64()?,
        runtime_version: metadata.get("runtime_version")?.as_u64()?,
        cupy_version: metadata
            .get("cupy_version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        pid: metadata.get("pid")?.as_u64()? as u32,
        context_id: metadata.get("context_id")?.as_str()?.to_string(),
        context_init_count: metadata
            .get("context_init_count")
            .and_then(Value::as_u64)
            .unwrap_or(1),
        context_init_seconds: metadata
            .get("context_init_seconds")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        probe_unix: metadata
            .get("probe_unix_ms")
            .and_then(Value::as_u64)
            .map(|ms| ms / 1000)
            .unwrap_or_else(now_unix),
    })
}

/// Conservative peak device workspace: the complex128 state vector, temporary
/// gather buffers used by the 2q kernel, the index vector and allocator slack.
pub fn gpu_workspace_bytes(qubits: usize) -> Option<u64> {
    if qubits == 0 || qubits > GPU_MAX_QUBITS {
        return None;
    }
    let state = 16u64.checked_mul(1u64 << qubits)?;
    state
        .checked_mul(WORKSPACE_STATE_FACTOR)?
        .checked_add(WORKSPACE_OVERHEAD_BYTES)
}

fn state_bytes(qubits: usize) -> Option<u64> {
    if qubits == 0 || qubits > GPU_MAX_QUBITS {
        return None;
    }
    16u64.checked_mul(1u64 << qubits)
}

fn admission(
    caps: &BackendCapabilities,
    limits: &Limits,
    circuit: &Circuit,
    request: &ExecutionRequest,
    settings: &GpuSettings,
) -> GpuAdmission {
    let facts = cached_device_facts();
    let shots = request.reserved_shots();
    let workspace = gpu_workspace_bytes(circuit.qubits);
    let mut supported = true;
    let mut reason = "eligible".to_string();
    if circuit.qubits > caps.max_qubits || circuit.qubits > limits.max_qubits {
        supported = false;
        reason = format!(
            "{} qubits exceed GPU/limit cap {}",
            circuit.qubits, caps.max_qubits
        );
    } else if shots > caps.max_shots || shots > limits.max_shots {
        supported = false;
        reason = "requested shots exceed the GPU shot cap".to_string();
    } else if !caps.supports_result(request.desired.kind()) {
        supported = false;
        reason = format!(
            "GPU backend does not support {} results",
            request.desired.kind()
        );
    } else if matches!(request.desired, DesiredResult::StateVector)
        && circuit.qubits > GPU_STATEVECTOR_MAX_QUBITS
    {
        supported = false;
        reason = format!(
            "GPU state-vector output is limited to {} qubits",
            GPU_STATEVECTOR_MAX_QUBITS
        );
    } else if matches!(request.desired, DesiredResult::Counts { .. })
        && qrt_sim::terminal_measurement_map(circuit).is_none()
    {
        supported = false;
        reason = "GPU counts require terminal-only measurements".to_string();
    }
    let available = python().is_some() && (worker_script().is_some() || oneshot_script().is_some());
    let mut admitted = supported && available;
    let max_workspace = settings.max_workspace_bytes;
    if admitted {
        if let Some(workspace) = workspace {
            if let Some(cap) = max_workspace {
                if workspace > cap {
                    admitted = false;
                    reason = format!(
                        "estimated GPU workspace {workspace} bytes exceeds configured cap {cap}"
                    );
                }
            }
        } else {
            admitted = false;
            reason = "GPU workspace size overflowed checked arithmetic".to_string();
        }
    }
    if admitted {
        if let (Some(workspace), Some(facts)) = (workspace, facts.as_ref()) {
            if workspace > facts.free_memory_bytes {
                admitted = false;
                reason = format!(
                    "estimated GPU workspace {workspace} bytes exceeds {} free bytes",
                    facts.free_memory_bytes
                );
            }
        }
    }
    if !available && reason == "eligible" {
        reason = "CUDA CuPy environment or GPU worker script is missing".to_string();
    }
    GpuAdmission {
        supported,
        available,
        admitted,
        reason,
        qubits: circuit.qubits,
        shots,
        state_bytes: state_bytes(circuit.qubits),
        workspace_bytes: workspace,
        max_workspace_bytes: max_workspace,
        free_memory_bytes: facts.as_ref().map(|facts| facts.free_memory_bytes),
        facts_age_seconds: facts
            .as_ref()
            .map(|facts| now_unix().saturating_sub(facts.probe_unix)),
    }
}

#[derive(Debug)]
struct QueueState {
    active: usize,
    waiting: usize,
    closed: bool,
    max_queue: usize,
}

#[derive(Debug)]
struct QueueGate {
    state: Mutex<QueueState>,
    ready: Condvar,
}

impl QueueGate {
    fn new(max_queue: usize) -> Self {
        Self {
            state: Mutex::new(QueueState {
                active: 0,
                waiting: 0,
                closed: false,
                max_queue,
            }),
            ready: Condvar::new(),
        }
    }

    fn acquire(
        self: &Arc<Self>,
        cancel: &CancelToken,
        context: &ExecuteContext,
    ) -> Result<QueuePermit> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("GPU queue lock poisoned"))?;
        if state.closed {
            return Err(RuntimeError::backend_unavailable(
                "GPU worker queue is closed",
            ));
        }
        if state.active == 0 {
            state.active = 1;
            return Ok(QueuePermit { gate: self.clone() });
        }
        if state.waiting >= state.max_queue {
            return Err(RuntimeError::backend_unavailable(
                "GPU worker queue is full; bounded admission refused the request",
            ));
        }
        state.waiting += 1;
        loop {
            if cancel.is_cancelled() {
                state.waiting -= 1;
                self.ready.notify_all();
                return Err(RuntimeError::cancelled(
                    "execution cancelled while waiting for the GPU worker",
                ));
            }
            if let Some(deadline) = context.deadline_unix {
                if context.clock.now_unix() >= deadline {
                    state.waiting -= 1;
                    self.ready.notify_all();
                    return Err(RuntimeError::timeout(
                        "execution deadline expired while waiting for the GPU worker",
                    ));
                }
            }
            let (next, timed_out) = self
                .ready
                .wait_timeout(state, Duration::from_millis(25))
                .map_err(|_| RuntimeError::internal("GPU queue lock poisoned"))?;
            state = next;
            if timed_out.timed_out() {
                continue;
            }
            if state.closed {
                state.waiting -= 1;
                self.ready.notify_all();
                return Err(RuntimeError::backend_unavailable(
                    "GPU worker queue was closed",
                ));
            }
            if state.active == 0 {
                state.active = 1;
                state.waiting -= 1;
                return Ok(QueuePermit { gate: self.clone() });
            }
        }
    }

    fn permit_release(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.active = state.active.saturating_sub(1);
            self.ready.notify_all();
        }
    }
}

#[derive(Debug)]
struct QueuePermit {
    gate: Arc<QueueGate>,
}

impl Drop for QueuePermit {
    fn drop(&mut self) {
        self.gate.permit_release();
    }
}

fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_PARENT_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid GPU frame length {length}"),
        ));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.is_empty() || payload.len() > MAX_PARENT_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "GPU frame payload is outside the bounded range",
        ));
    }
    writer.write_all(&(payload.len() as u32).to_be_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

fn map_worker_error(kind: Option<&str>, message: &str) -> RuntimeError {
    let message = message.chars().take(1000).collect::<String>();
    let error = match kind.unwrap_or("backend_unavailable") {
        "unsupported" => RuntimeError::unsupported(message),
        "invalid_input" => RuntimeError::invalid(message),
        "out_of_memory" | "budget" => RuntimeError::budget(message),
        "timeout" => RuntimeError::timeout(message),
        "cancelled" => RuntimeError::cancelled(message),
        "io" => RuntimeError::io(message),
        _ => RuntimeError::backend_unavailable(message),
    };
    match kind {
        Some(kind) => error.with_detail("gpu_worker_error_kind", kind),
        None => error,
    }
}

struct WorkerProcess {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<std::result::Result<Value, String>>,
    reader: Option<JoinHandle<()>>,
    stderr: Arc<Mutex<String>>,
    stderr_reader: Option<JoinHandle<()>>,
    pid: u32,
    next_id: u64,
    last_used: Instant,
    info: Value,
}

struct CallFailure {
    error: RuntimeError,
    kill_worker: bool,
}

impl WorkerProcess {
    fn spawn(settings: &GpuSettings) -> Result<Self> {
        let python = python().ok_or_else(|| {
            RuntimeError::backend_unavailable("GPU Python/CuPy environment is missing")
        })?;
        let script = worker_script()
            .or_else(oneshot_script)
            .ok_or_else(|| RuntimeError::backend_unavailable("GPU worker script is missing"))?;
        let mut command = Command::new(&python);
        command
            .arg(&script)
            .arg("--idle-timeout")
            .arg(format!("{:.3}", settings.idle_timeout.as_secs_f64()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| {
            RuntimeError::backend_unavailable(format!("failed to start GPU worker: {error}"))
        })?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| RuntimeError::internal("GPU worker stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RuntimeError::internal("GPU worker stdout unavailable"))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| RuntimeError::internal("GPU worker stderr unavailable"))?;
        let (sender, responses) = mpsc::channel();
        let reader = thread::Builder::new()
            .name(format!("qrt-gpu-reader-{pid}"))
            .spawn(move || reader_loop(stdout, sender))
            .map_err(|error| {
                RuntimeError::internal(format!("GPU reader thread failed: {error}"))
            })?;
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_target = stderr.clone();
        let stderr_reader = thread::Builder::new()
            .name(format!("qrt-gpu-stderr-{pid}"))
            .spawn(move || stderr_loop(stderr_pipe, stderr_target))
            .ok();
        let mut worker = Self {
            child,
            stdin,
            responses,
            reader: Some(reader),
            stderr,
            stderr_reader,
            pid,
            next_id: 0,
            last_used: Instant::now(),
            info: Value::Null,
        };
        let info = match worker.request(
            json!({"protocol": GPU_PROTOCOL_VERSION, "id": "info", "op": "info"}),
            Duration::from_millis(60_000),
            &CancelToken::new(),
            None,
        ) {
            Ok(info) => info,
            Err(failure) => {
                let detail = failure.error.message;
                let stderr_tail = worker.stderr_tail();
                worker.shutdown();
                return Err(RuntimeError::backend_unavailable(format!(
                    "GPU worker readiness probe failed: {detail}{stderr_tail}"
                )));
            }
        };
        if let Some(metadata) = info.get("metadata") {
            worker.info = metadata.clone();
            if let Some(facts) = facts_from_metadata(metadata) {
                cache_facts(facts);
            }
        }
        Ok(worker)
    }

    fn stderr_tail(&self) -> String {
        let text = self
            .stderr
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            String::new()
        } else {
            format!(
                "; stderr: {}",
                trimmed
                    .chars()
                    .rev()
                    .take(800)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>()
            )
        }
    }

    fn request(
        &mut self,
        mut document: Value,
        timeout: Duration,
        cancel: &CancelToken,
        deadline: Option<Instant>,
    ) -> std::result::Result<Value, CallFailure> {
        self.next_id += 1;
        let id = format!("{}:{}", self.pid, self.next_id);
        document["protocol"] = json!(GPU_PROTOCOL_VERSION);
        document["id"] = json!(id);
        let payload = serde_json::to_vec(&document).map_err(|error| CallFailure {
            error: RuntimeError::internal(format!("failed to encode GPU request: {error}")),
            kill_worker: false,
        })?;
        write_frame(&mut self.stdin, &payload).map_err(|error| CallFailure {
            error: RuntimeError::backend_unavailable(format!(
                "GPU worker pipe is closed; the child exited or became unavailable: {error}"
            )),
            kill_worker: true,
        })?;
        let started = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(CallFailure {
                    error: RuntimeError::cancelled(
                        "execution cancelled; GPU worker reclaimed because CUDA kernels cannot be preempted",
                    ),
                    kill_worker: true,
                });
            }
            if let Some(deadline) = deadline {
                if Instant::now() >= deadline {
                    return Err(CallFailure {
                        error: RuntimeError::timeout(
                            "execution deadline expired; GPU worker reclaimed and will be restarted",
                        ),
                        kill_worker: true,
                    });
                }
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Err(CallFailure {
                    error: RuntimeError::timeout(format!(
                        "GPU request exceeded {} ms; worker reclaimed",
                        timeout.as_millis()
                    )),
                    kill_worker: true,
                });
            }
            let slice = timeout
                .saturating_sub(elapsed)
                .min(Duration::from_millis(50));
            match self.responses.recv_timeout(slice) {
                Ok(Ok(mut response)) => {
                    let response_id = response.get("id").and_then(Value::as_str);
                    let protocol = response.get("protocol").and_then(Value::as_u64);
                    if response_id != Some(id.as_str()) {
                        return Err(CallFailure {
                            error: RuntimeError::backend_unavailable(format!(
                                "GPU IPC protocol violation: expected response id {id:?}, got {:?} (duplicate or stale frame)",
                                response_id
                            )),
                            kill_worker: true,
                        });
                    }
                    if protocol != Some(GPU_PROTOCOL_VERSION as u64) {
                        return Err(CallFailure {
                            error: RuntimeError::backend_unavailable(
                                "GPU IPC protocol version mismatch",
                            ),
                            kill_worker: true,
                        });
                    }
                    if response.get("ok").and_then(Value::as_bool) != Some(true) {
                        let error = response.get("error").cloned().unwrap_or(Value::Null);
                        let kind = error.get("kind").and_then(Value::as_str);
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("GPU worker failed");
                        return Err(CallFailure {
                            error: map_worker_error(kind, message),
                            kill_worker: false,
                        });
                    }
                    self.last_used = Instant::now();
                    // Opportunistically remove an exact duplicate of this
                    // response so it can never be consumed by a later request.
                    if let Ok(next) = self.responses.try_recv() {
                        match next {
                            Ok(next)
                                if next.get("id").and_then(Value::as_str) == Some(id.as_str()) =>
                            {
                                return Err(CallFailure {
                                    error: RuntimeError::backend_unavailable(
                                        "GPU IPC protocol violation: duplicate response id",
                                    ),
                                    kill_worker: true,
                                });
                            }
                            Ok(_) => {
                                return Err(CallFailure {
                                    error: RuntimeError::backend_unavailable(
                                        "GPU IPC protocol violation: unexpected stale frame",
                                    ),
                                    kill_worker: true,
                                });
                            }
                            Err(message) => {
                                return Err(CallFailure {
                                    error: RuntimeError::backend_unavailable(format!(
                                        "GPU worker stream failed: {message}"
                                    )),
                                    kill_worker: true,
                                });
                            }
                        }
                    }
                    if response.get("metadata").is_none() {
                        if let Some(metadata) = response
                            .get("result")
                            .and_then(|result| result.get("metadata"))
                        {
                            self.info = metadata.clone();
                        }
                    } else if let Some(metadata) = response.get("metadata") {
                        self.info = metadata.clone();
                    }
                    if let Some(facts) = facts_from_metadata(&self.info) {
                        cache_facts(facts);
                    }
                    if let Some(object) = response.as_object_mut() {
                        object.remove("protocol");
                    }
                    return Ok(response);
                }
                Ok(Err(message)) => {
                    return Err(CallFailure {
                        error: RuntimeError::backend_unavailable(format!(
                            "GPU worker stream closed: {message}{}",
                            self.stderr_tail()
                        )),
                        kill_worker: true,
                    });
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(CallFailure {
                        error: RuntimeError::backend_unavailable(format!(
                            "GPU worker exited unexpectedly{}",
                            self.stderr_tail()
                        )),
                        kill_worker: true,
                    });
                }
            }
        }
    }

    fn shutdown(&mut self) {
        let _ = write_frame(
            &mut self.stdin,
            &serde_json::to_vec(&json!({
                "protocol": GPU_PROTOCOL_VERSION,
                "id": format!("shutdown-{}", self.pid),
                "op": "shutdown"
            }))
            .unwrap_or_default(),
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(reader) = self.stderr_reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn reader_loop(
    mut stdout: std::process::ChildStdout,
    sender: Sender<std::result::Result<Value, String>>,
) {
    loop {
        match read_frame(&mut stdout) {
            Ok(Some(payload)) => match serde_json::from_slice::<Value>(&payload) {
                Ok(value) => {
                    if sender.send(Ok(value)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = sender.send(Err(format!("malformed JSON frame: {error}")));
                    break;
                }
            },
            Ok(None) => {
                let _ = sender.send(Err("worker closed stdout".to_string()));
                break;
            }
            Err(error) => {
                let _ = sender.send(Err(format!("frame read failed: {error}")));
                break;
            }
        }
    }
}

fn stderr_loop(mut stderr: std::process::ChildStderr, target: Arc<Mutex<String>>) {
    let mut buffer = [0u8; 4096];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if let Ok(mut text) = target.lock() {
                    if text.len() < 16_384 {
                        text.push_str(&String::from_utf8_lossy(&buffer[..count]));
                    }
                }
            }
            Err(_) => break,
        }
    }
}

pub struct GpuBackend {
    caps: BackendCapabilities,
    limits: Limits,
    worker: Mutex<Option<WorkerProcess>>,
    queue: Arc<QueueGate>,
    settings: GpuSettings,
    latency: GpuLatencyModel,
}

impl GpuBackend {
    pub fn new(limits: Limits, snapshot_unix: u64) -> Self {
        let settings = GpuSettings::from_env();
        let max_qubits = GPU_MAX_QUBITS.min(limits.max_qubits);
        let caps = BackendCapabilities {
            schema_version: crate::capabilities::CAPABILITY_SCHEMA_VERSION,
            id: "local-gpu-statevector".to_string(),
            vendor: Some("nvidia-cupy".to_string()),
            kind: BackendKind::Simulator,
            methods: vec![BackendMethod::CudaStateVector],
            results: vec![ResultCapability::Counts, ResultCapability::StateVector],
            gates: all_gates(),
            connectivity: Connectivity::Full,
            max_qubits,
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
                source: "persistent_local_gpu_worker".to_string(),
            },
            snapshot_unix,
            snapshot_ttl_seconds: 86_400,
            region: None,
            snapshot_source: "local_gpu_worker_snapshot".to_string(),
            evidence_class: EvidenceClass::MeasuredLocal,
            calibration: CalibrationDescriptor {
                epoch: Some("hr04-gpu-warm-trace".to_string()),
                source: Some("measured local RTX persistent-worker trace".to_string()),
                updated_unix: Some(snapshot_unix),
                ttl_seconds: Some(86_400),
            },
            concurrency: ConcurrencyDescriptor {
                max_concurrent_jobs: Some(settings.max_queue.min(u32::MAX as usize) as u32),
                max_queue_depth: Some(settings.max_queue.min(u32::MAX as usize) as u32),
            },
            max_memory_bytes: gpu_workspace_bytes(max_qubits),
            device_id: Some("cuda:default".to_string()),
        };
        let queue = Arc::new(QueueGate::new(settings.max_queue));
        Self {
            caps,
            limits,
            worker: Mutex::new(None),
            queue,
            settings,
            latency: GpuLatencyModel::default(),
        }
    }

    pub fn latency_model(&self) -> GpuLatencyModel {
        self.latency
    }

    pub fn admission(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> GpuAdmission {
        admission(&self.caps, limits, circuit, request, &self.settings)
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.worker
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|worker| worker.pid))
    }

    pub fn worker_info(&self) -> Option<Value> {
        self.worker
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|worker| worker.info.clone()))
    }

    pub fn shutdown_worker(&self) {
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(mut worker) = guard.take() {
                worker.shutdown();
            }
        }
    }

    /// Start (or reuse) the persistent worker and return the cached device facts.
    pub fn probe_device(&self) -> Result<GpuDeviceFacts> {
        if let Some(facts) = cached_device_facts() {
            return Ok(facts);
        }
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| RuntimeError::internal("GPU worker lock poisoned"))?;
        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.settings)?);
        }
        let info = guard
            .as_ref()
            .map(|worker| worker.info.clone())
            .ok_or_else(|| RuntimeError::internal("GPU worker disappeared"))?;
        facts_from_metadata(&info).ok_or_else(|| {
            RuntimeError::backend_unavailable("GPU worker did not report complete device facts")
        })
    }

    fn run_oneshot(payload: Value) -> Result<Value> {
        let python = python().ok_or_else(|| {
            RuntimeError::backend_unavailable("GPU Python/CuPy environment is missing")
        })?;
        let script = oneshot_script().ok_or_else(|| {
            RuntimeError::backend_unavailable("GPU one-shot worker script is missing")
        })?;
        let mut child = Command::new(&python)
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                RuntimeError::backend_unavailable(format!("failed to start GPU worker: {error}"))
            })?;
        child
            .stdin
            .as_mut()
            .ok_or_else(|| RuntimeError::internal("GPU worker stdin unavailable"))?
            .write_all(payload.to_string().as_bytes())
            .map_err(|error| RuntimeError::io(format!("failed to send GPU job: {error}")))?;
        let output = child
            .wait_with_output()
            .map_err(|error| RuntimeError::io(format!("GPU worker failed: {error}")))?;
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
            let error = document.get("error").cloned().unwrap_or(Value::Null);
            return Err(map_worker_error(
                error.get("kind").and_then(Value::as_str),
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("GPU worker failed"),
            ));
        }
        Ok(document)
    }

    fn persistent_execute(
        &self,
        qasm: &str,
        mode: &str,
        shots: u64,
        seed: u64,
        context: &ExecuteContext,
    ) -> Result<Value> {
        let _permit = self.queue.acquire(&context.cancel, context)?;
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| RuntimeError::internal("GPU worker lock poisoned"))?;
        let restart = guard
            .as_ref()
            .map(|worker| worker.last_used.elapsed() > self.settings.idle_timeout)
            .unwrap_or(false);
        if restart {
            if let Some(mut worker) = guard.take() {
                worker.shutdown();
            }
        }
        if guard.is_none() {
            *guard = Some(WorkerProcess::spawn(&self.settings)?);
        }
        let deadline = context.deadline_unix.map(|unix| {
            let now = context.clock.now_unix();
            let remaining = unix.saturating_sub(now);
            Instant::now() + Duration::from_secs(remaining.max(1))
        });
        let deadline_ms = context.deadline_unix.map(|unix| unix.saturating_mul(1000));
        let payload = json!({
            "op": "run",
            "mode": mode,
            "qasm": qasm,
            "shots": shots,
            "seed": seed,
            "deadline_unix_ms": deadline_ms,
            "profile": true,
        });
        let worker = guard
            .as_mut()
            .ok_or_else(|| RuntimeError::internal("GPU worker disappeared"))?;
        match worker.request(
            payload,
            self.settings.request_timeout,
            &context.cancel,
            deadline,
        ) {
            Ok(response) => Ok(response),
            Err(failure) => {
                if failure.kill_worker {
                    if let Some(mut worker) = guard.take() {
                        worker.shutdown();
                    }
                }
                Err(failure.error)
            }
        }
    }
}

impl Backend for GpuBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn cache_signature(&self) -> Option<String> {
        let facts = cached_device_facts()?;
        Some(qrt_core::hash_bytes(
            serde_json::to_string(&facts).unwrap_or_default().as_bytes(),
        ))
    }

    fn availability(&self) -> BackendAvailability {
        if python().is_some() && (worker_script().is_some() || oneshot_script().is_some()) {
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
        let policy_opt_in = request.policy.allow_external_engines
            || request
                .policy
                .backend_allowlist
                .iter()
                .any(|allowed| allowed == &self.caps.id);
        if !explicit && !self.settings.auto && !policy_opt_in {
            return Err(RuntimeError::unsupported(
                "GPU statevector requires explicit backend selection, QRT_GPU_AUTO, or allow_external_engines policy opt-in",
            ));
        }
        let admission = self.admission(circuit, request, limits);
        if !admission.supported {
            return Err(RuntimeError::unsupported(admission.reason));
        }
        if !admission.available {
            return Err(RuntimeError::backend_unavailable(admission.reason));
        }
        if !explicit && cached_device_facts().is_none() {
            return Err(RuntimeError::unsupported(
                "automatic GPU routing requires fresh cached device facts; probe explicitly first",
            ));
        }
        if !admission.admitted {
            return Err(RuntimeError::budget(admission.reason));
        }
        if matches!(request.desired, DesiredResult::StateVector)
            && circuit.qubits > GPU_STATEVECTOR_MAX_QUBITS
        {
            return Err(RuntimeError::budget(format!(
                "GPU statevector output is limited to {GPU_STATEVECTOR_MAX_QUBITS} qubits in v1",
            )));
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
        let mut estimate = model.estimate(circuit, request, &self.caps, limits)?;
        let statevector = matches!(request.desired, DesiredResult::StateVector);
        let auto = matches!(request.backend, BackendSelection::Auto);
        let mut predicted = self
            .latency
            .predict_seconds(
                circuit.qubits,
                circuit.instructions.len(),
                request.reserved_shots(),
                statevector,
            )
            .unwrap_or(f64::MAX);
        if auto {
            predicted *= AUTO_ROUTING_SAFETY_FACTOR;
        }
        estimate.estimated_cpu_seconds = predicted;
        estimate.state_bytes = gpu_workspace_bytes(circuit.qubits);
        estimate.model_version = "qrt-gpu-latency-v1+hr04".to_string();
        estimate.uncertainty = if auto {
            "Measured HR04 warm persistent-worker model with a 50x automatic-routing safety factor: no measured warm GPU win exists in the HR06 <=22q range, so auto keeps the CPU unless forced or CPU-infeasible. Not a hardware speed claim.".to_string()
        } else {
            "Measured HR04 warm persistent-worker trace model (1.5x pessimistic) for explicit selection; OOD sizes are refused by admission. Not a hardware speed claim.".to_string()
        };
        Ok(estimate)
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
        let (document, persistent) = if self.settings.oneshot {
            (
                Self::run_oneshot(json!({
                    "mode": mode,
                    "qasm": qasm,
                    "shots": shots,
                    "seed": context.seed,
                    "profile": true,
                }))?,
                false,
            )
        } else {
            let response = self.persistent_execute(&qasm, mode, shots, context.seed, context)?;
            let result = response.get("result").cloned().unwrap_or(Value::Null);
            (result, true)
        };
        let metadata = document.get("metadata").cloned().unwrap_or(Value::Null);
        let device = metadata
            .get("device")
            .and_then(Value::as_str)
            .unwrap_or("CUDA device");
        let pid = metadata.get("pid").and_then(Value::as_u64);
        let context_id = metadata.get("context_id").and_then(Value::as_str);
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
            let mut counts_map = BTreeMap::new();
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
        let mut notes = vec![
            format!("method={}", self.caps.methods[0].as_str()),
            format!("GPU device={device}"),
            format!(
                "GPU worker pid={}",
                pid.map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            ),
            format!("GPU worker context_id={}", context_id.unwrap_or("unknown")),
            format!("GPU worker persistent={persistent}"),
            format!("GPU metadata={metadata}"),
            if persistent {
                "real CuPy/CUDA execution through a persistent worker; no CPU fallback".to_string()
            } else {
                "real CuPy/CUDA execution through the isolated one-shot worker; no CPU fallback"
                    .to_string()
            },
        ];
        if let Some(timings) = metadata.get("timings") {
            notes.push(format!(
                "GPU stage timings={}",
                timings.to_string().chars().take(1200).collect::<String>()
            ));
        }
        let outcome = build_outcome(
            &self.caps,
            circuit,
            request,
            context,
            result,
            completed_shots,
            TerminationReason::Completed,
            notes,
        )?;
        outcome.validate()?;
        Ok(outcome)
    }
}

impl Drop for GpuBackend {
    fn drop(&mut self) {
        self.shutdown_worker();
    }
}

pub fn gpu_backends(limits: &Limits, snapshot_unix: u64) -> Vec<Arc<dyn Backend>> {
    vec![Arc::new(GpuBackend::new(*limits, snapshot_unix))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Circuit, Gate};

    fn bell() -> Circuit {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        circuit
    }

    #[test]
    fn frame_round_trip_and_bounds() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, br#"{"ok":true}"#).unwrap();
        let mut cursor = buffer.as_slice();
        let payload = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(payload, br#"{"ok":true}"#);
        assert!(read_frame(&mut cursor).unwrap().is_none());

        let mut oversized = vec![0u8; 4 + MAX_PARENT_FRAME_BYTES + 1];
        oversized[..4].copy_from_slice(&((MAX_PARENT_FRAME_BYTES + 1) as u32).to_be_bytes());
        assert!(read_frame(&mut oversized.as_slice()).is_err());
        assert!(write_frame(&mut Vec::new(), &[]).is_err());
    }

    #[test]
    fn worker_error_kinds_are_typed() {
        assert_eq!(
            map_worker_error(Some("out_of_memory"), "oom").kind,
            qrt_core::ErrorKind::Budget
        );
        assert_eq!(
            map_worker_error(Some("timeout"), "late").kind,
            qrt_core::ErrorKind::Timeout
        );
        assert_eq!(
            map_worker_error(Some("unsupported"), "gate").kind,
            qrt_core::ErrorKind::Unsupported
        );
        assert_eq!(
            map_worker_error(None, "gone").kind,
            qrt_core::ErrorKind::BackendUnavailable
        );
    }

    #[test]
    fn workspace_accounting_is_conservative_and_checked() {
        assert_eq!(gpu_workspace_bytes(0), None);
        assert_eq!(gpu_workspace_bytes(GPU_MAX_QUBITS + 1), None);
        let small = gpu_workspace_bytes(8).unwrap();
        let large = gpu_workspace_bytes(20).unwrap();
        assert!(large > small);
        assert!(large >= state_bytes(20).unwrap() * WORKSPACE_STATE_FACTOR);
    }

    #[test]
    fn bounded_queue_admits_and_rejects_without_deadlock() {
        let gate = Arc::new(QueueGate::new(1));
        let context = ExecuteContext::new(1, "queue", "plan");
        let permit = gate.acquire(&context.cancel, &context).unwrap();
        let second_gate = gate.clone();
        let second = thread::spawn(move || {
            let context = ExecuteContext::new(2, "queue-2", "plan");
            second_gate.acquire(&context.cancel, &context).map(|_| ())
        });
        thread::sleep(Duration::from_millis(50));
        let third = {
            let context = ExecuteContext::new(3, "queue-3", "plan");
            gate.acquire(&context.cancel, &context).map(|_| ())
        };
        assert!(third.is_err());
        drop(permit);
        assert!(second.join().unwrap().is_ok());
    }

    #[test]
    fn cancellation_and_deadline_waiters_exit() {
        let gate = Arc::new(QueueGate::new(4));
        let context = ExecuteContext::new(1, "holder", "plan");
        let permit = gate.acquire(&context.cancel, &context).unwrap();
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let mut waiting_context = ExecuteContext::new(2, "cancel", "plan");
        waiting_context.cancel = cancelled;
        let started = Instant::now();
        assert_eq!(
            gate.acquire(&waiting_context.cancel, &waiting_context)
                .unwrap_err()
                .kind,
            qrt_core::ErrorKind::Cancelled
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(permit);
    }

    #[test]
    fn admission_distinguishes_support_availability_and_memory() {
        let settings = GpuSettings::from_env();
        let limits = Limits::default();
        let caps = GpuBackend::new(limits, now_unix()).caps.clone();
        let request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let verdict = admission(&caps, &limits, &bell(), &request, &settings);
        assert!(verdict.supported);
        assert!(!verdict.reason.is_empty());
        let mut tight = GpuSettings::from_env();
        tight.max_workspace_bytes = Some(1);
        let refused = admission(&caps, &limits, &bell(), &request, &tight);
        assert!(!refused.admitted);
        if refused.available {
            assert!(refused.reason.contains("cap"));
        } else {
            assert!(!refused.reason.is_empty());
        }
    }

    #[test]
    fn latency_model_is_monotonic_and_refuses_ood() {
        let model = GpuLatencyModel::default();
        let small = model.predict_seconds(8, 10, 100, false).unwrap();
        let large = model.predict_seconds(20, 10, 100, false).unwrap();
        assert!(large > small);
        assert!(model
            .predict_seconds(GPU_MAX_QUBITS + 1, 10, 100, false)
            .is_none());
        assert!(large.is_finite());
    }
}
