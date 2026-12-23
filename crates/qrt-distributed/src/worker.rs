//! Separate OS-process worker. The worker owns its own engine registry and
//! scratch state, connects to the coordinator over mTLS, advertises actual
//! backend availability (including a real GPU only when its bridge is usable)
//! and executes explicitly assigned replay-safe local jobs.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::interval;

use qrt_core::{CancelToken, ExecutionOutcome, Limits, RuntimeError};
use qrt_engine::backend::Registry;
use qrt_engine::request::{BackendSelection, ExecutionRequest};
use qrt_engine::time::SystemClock;
use qrt_engine::QrtRuntime;

use crate::coordinator::{capability_snapshot, detect_gpu};
use crate::error::{DistError, DistResult};
use crate::job::{JobAssignment, JobPayload, WorkerResult};
use crate::protocol::{
    new_nonce, read_message, validate_hello, write_message, AssignAck, Heartbeat, HeartbeatAck,
    Hello, Message, RegisterAck, RegisterNode, Role, ShutdownNotice, StartedNotice, WorkerFailure,
    PROTOCOL_VERSION,
};
use crate::tls::{ClientTls, TlsPaths};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerConfig {
    pub coordinator: String,
    pub node_id: String,
    pub tls: TlsPaths,
    pub server_fingerprint: String,
    pub cpu_only: bool,
    pub require_gpu: bool,
    pub max_concurrent: usize,
    pub state_dir: PathBuf,
    pub reconnect_ms: u64,
    pub max_reconnect_ms: u64,
    #[serde(default)]
    pub test_hang_after_assign_ms: Option<u64>,
    #[serde(default)]
    pub duplicate_result: bool,
    pub log_file: Option<PathBuf>,
}

impl WorkerConfig {
    pub fn from_file(path: &std::path::Path) -> DistResult<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| DistError::config(format!("cannot read worker config: {}", e.kind())))?;
        let config: Self = serde_json::from_str(&text)
            .map_err(|e| DistError::config(format!("invalid worker config: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> DistResult<()> {
        crate::tls::validate_connect_address(&self.coordinator)?;
        if self.node_id.is_empty()
            || self.node_id.len() > crate::placement::MAX_NODE_ID_LEN
            || !self
                .node_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(DistError::config("worker node id is invalid"));
        }
        if self.max_concurrent == 0 || self.max_concurrent > 64 {
            return Err(DistError::config("max_concurrent must be in 1..=64"));
        }
        if self.reconnect_ms < 20 || self.max_reconnect_ms < self.reconnect_ms {
            return Err(DistError::config(
                "reconnect backoff must be positive and bounded",
            ));
        }
        self.tls.validate()?;
        if (self.test_hang_after_assign_ms.is_some() || self.duplicate_result)
            && std::env::var("QRTD_TEST_FAULTS").as_deref() != Ok("1")
        {
            return Err(DistError::security(
                "worker fault-injection options require QRTD_TEST_FAULTS=1",
            ));
        }
        Ok(())
    }
}

struct ActiveJob {
    job_id: String,
    attempt_id: String,
    fencing_epoch: u64,
    cancel: CancelToken,
}

#[derive(Default)]
struct WorkerShared {
    active: Mutex<BTreeMap<String, ActiveJob>>,
    hang_used: AtomicBool,
}

struct WorkerLog {
    path: Option<PathBuf>,
}

impl WorkerLog {
    fn event(&self, kind: &str, fields: &[(&str, String)]) {
        let Some(path) = &self.path else {
            return;
        };
        let mut object = serde_json::Map::new();
        object.insert(
            "kind".to_string(),
            serde_json::Value::String(kind.to_string()),
        );
        object.insert(
            "at_unix".to_string(),
            serde_json::Value::from(crate::time_now()),
        );
        for (key, value) in fields {
            let safe_key: String = key
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !safe_key.is_empty() {
                object.insert(safe_key, serde_json::Value::String(value.clone()));
            }
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = writeln!(file, "{}", serde_json::Value::Object(object));
        }
    }
}

pub struct Worker;

impl Worker {
    pub async fn run(config: WorkerConfig) -> DistResult<()> {
        config.validate()?;
        std::fs::create_dir_all(&config.state_dir)?;
        let limits = Limits::default();
        let now = crate::time_now();
        let registry = if config.cpu_only {
            Registry::local(&limits, now)?
        } else {
            Registry::local_v2(&limits, now)?
        };
        let runtime = Arc::new(QrtRuntime::from_parts(
            limits,
            registry,
            None,
            Arc::new(SystemClock),
        ));
        let log = WorkerLog {
            path: config.log_file.clone(),
        };
        let mut backoff = config.reconnect_ms;
        loop {
            let result = run_session(&config, runtime.clone(), &log).await;
            match result {
                Ok(SessionEnd::Shutdown) => {
                    log.event("worker_shutdown", &[("node_id", config.node_id.clone())]);
                    return Ok(());
                }
                Ok(SessionEnd::Disconnected) => {
                    log.event(
                        "worker_disconnected",
                        &[("node_id", config.node_id.clone())],
                    );
                }
                Err(error) => {
                    log.event(
                        "worker_session_error",
                        &[
                            ("node_id", config.node_id.clone()),
                            ("kind", format!("{:?}", error.kind)),
                            ("code", error.code.clone()),
                        ],
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(backoff)).await;
            backoff = (backoff.saturating_mul(2)).min(config.max_reconnect_ms);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionEnd {
    Shutdown,
    Disconnected,
}

async fn run_session(
    config: &WorkerConfig,
    runtime: Arc<QrtRuntime>,
    log: &WorkerLog,
) -> DistResult<SessionEnd> {
    let tls = ClientTls::load(&config.tls, &config.server_fingerprint)?;
    let mut stream = tls.connect(&config.coordinator).await?;
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Worker,
        node_id: Some(config.node_id.clone()),
        nonce: new_nonce(),
        pid: std::process::id(),
        client_version: qrt_core::RUNTIME_VERSION.to_string(),
    };
    validate_hello(&hello)?;
    write_message(
        &mut stream,
        &Message::Hello(hello),
        crate::protocol::MAX_FRAME_BYTES,
    )
    .await?;
    let ack = read_message(&mut stream, crate::protocol::MAX_FRAME_BYTES).await?;
    let hello_ack = match ack {
        Message::HelloAck(ack) => ack,
        Message::Error(error) => return Err(error.error),
        other => {
            return Err(DistError::protocol(format!(
                "unexpected coordinator hello reply {}",
                other.kind()
            )))
        }
    };
    if hello_ack.protocol_version != PROTOCOL_VERSION {
        return Err(DistError::protocol("coordinator protocol version mismatch"));
    }
    let backend_list = runtime
        .backends()
        .into_iter()
        .map(|info| crate::placement::BackendAdvertisement {
            capabilities: info.capabilities,
            available: info.available,
            availability_reason: info.availability_reason,
        })
        .collect::<Vec<_>>();
    if config.require_gpu && detect_gpu(&backend_list).is_none() {
        return Err(DistError::unavailable(
            "worker was configured to require a real GPU but no CUDA backend is available",
        ));
    }
    let capabilities = capability_snapshot(
        config.node_id.clone(),
        std::process::id(),
        backend_list,
        config.max_concurrent,
    )?;
    log.event(
        "worker_registered",
        &[
            ("node_id", config.node_id.clone()),
            ("pid", std::process::id().to_string()),
            (
                "gpu",
                capabilities
                    .gpu
                    .as_ref()
                    .map(|gpu| gpu.backend_id.clone())
                    .unwrap_or_else(|| "none".to_string()),
            ),
        ],
    );
    let caps_sha = capabilities.capabilities_sha256()?;
    write_message(
        &mut stream,
        &Message::Register(RegisterNode {
            capabilities: capabilities.clone(),
            capabilities_sha256: caps_sha,
        }),
        crate::protocol::MAX_FRAME_BYTES,
    )
    .await?;
    let register_reply = read_message(&mut stream, crate::protocol::MAX_FRAME_BYTES).await?;
    let register_ack: RegisterAck = match register_reply {
        Message::RegisterAck(ack) => ack,
        Message::Error(error) => return Err(error.error),
        other => {
            return Err(DistError::protocol(format!(
                "unexpected register reply {}",
                other.kind()
            )))
        }
    };
    if !register_ack.accepted {
        return Err(DistError::security(format!(
            "coordinator rejected registration: {}",
            register_ack.message
        )));
    }
    let shared = Arc::new(WorkerShared::default());
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<Message>(64);
    let mut heartbeat = interval(Duration::from_millis(
        hello_ack.heartbeat_interval_ms.max(20),
    ));
    let idle = Duration::from_millis(
        hello_ack
            .lease_ttl_ms
            .saturating_add(hello_ack.heartbeat_interval_ms * 2)
            .max(500),
    );
    let mut shutdown_signal = Box::pin(tokio::signal::ctrl_c());
    let (reader, mut writer) = tokio::io::split(stream);
    let read_next =
        |reader| crate::protocol::next_frame(reader, crate::protocol::MAX_FRAME_BYTES, idle);
    let mut frame = Box::pin(read_next(reader));
    loop {
        tokio::select! {
            _ = &mut shutdown_signal => {
                cancel_all(&shared);
                let _ = write_message(&mut writer, &Message::Shutdown(ShutdownNotice { reason: "signal".to_string() }), crate::protocol::MAX_FRAME_BYTES).await;
                return Ok(SessionEnd::Shutdown);
            }
            _ = heartbeat.tick() => {
                let active: Vec<_> = shared.active.lock().map(|map| {
                    map.values().map(|job| crate::protocol::ActiveAttempt {
                        job_id: job.job_id.clone(),
                        attempt_id: job.attempt_id.clone(),
                        fencing_epoch: job.fencing_epoch,
                    }).collect::<Vec<_>>()
                }).unwrap_or_default();
                let message = Message::Heartbeat(Heartbeat {
                    node_id: config.node_id.clone(),
                    pid: std::process::id(),
                    sent_unix: crate::time_now(),
                    capabilities: Some(capabilities.clone()),
                    active,
                });
                if write_message(&mut writer, &message, crate::protocol::MAX_FRAME_BYTES).await.is_err() {
                    cancel_all(&shared);
                    return Ok(SessionEnd::Disconnected);
                }
            }
            outgoing = outbound_rx.recv() => {
                match outgoing {
                    Some(message) => {
                        if write_message(&mut writer, &message, crate::protocol::MAX_FRAME_BYTES).await.is_err() {
                            cancel_all(&shared);
                            return Ok(SessionEnd::Disconnected);
                        }
                    }
                    None => {
                        cancel_all(&shared);
                        return Ok(SessionEnd::Disconnected);
                    }
                }
            }
            (reader, incoming) = &mut frame => {
                let incoming = match incoming {
                    Ok(Ok(message)) => message,
                    Ok(Err(_)) => {
                        cancel_all(&shared);
                        return Ok(SessionEnd::Disconnected);
                    }
                    Err(_) => {
                        cancel_all(&shared);
                        return Ok(SessionEnd::Disconnected);
                    }
                };
                frame.set(read_next(reader));
                match incoming {
                    Message::Assign(assignment) => {
                        handle_assignment(
                            config,
                            runtime.clone(),
                            &capabilities,
                            shared.clone(),
                            outbound_tx.clone(),
                            assignment,
                            log,
                        ).await?;
                    }
                    Message::HeartbeatAck(ack) => {
                        handle_heartbeat_ack(&shared, ack, log);
                    }
                    Message::ResultAck(ack) => {
                        log.event("result_ack", &[
                            ("node_id", config.node_id.clone()),
                            ("job_id", ack.job_id),
                            ("decision", format!("{:?}", ack.decision)),
                            ("terminal", ack.terminal_state.map(|s| s.as_str().to_string()).unwrap_or_else(|| "none".to_string())),
                        ]);
                    }
                    Message::Error(error) => {
                        log.event("coordinator_error", &[("code", error.error.code.clone())]);
                        if error.error.kind == crate::error::DistErrorKind::Security {
                            cancel_all(&shared);
                            return Ok(SessionEnd::Disconnected);
                        }
                    }
                    Message::Shutdown(notice) => {
                        log.event("coordinator_shutdown", &[("reason", notice.reason)]);
                        cancel_all(&shared);
                        return Ok(SessionEnd::Shutdown);
                    }
                    other => {
                        cancel_all(&shared);
                        return Err(DistError::protocol(format!(
                            "unexpected coordinator message {}",
                            other.kind()
                        )));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_assignment(
    config: &WorkerConfig,
    runtime: Arc<QrtRuntime>,
    capabilities: &crate::placement::NodeCapabilities,
    shared: Arc<WorkerShared>,
    outbound: mpsc::Sender<Message>,
    assignment: JobAssignment,
    log: &WorkerLog,
) -> DistResult<()> {
    let reject = |reason: String| AssignAck {
        job_id: assignment.job_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        fencing_epoch: assignment.fencing_epoch,
        accepted: false,
        reason: Some(reason),
    };
    if assignment.node_id != config.node_id {
        let _ = outbound
            .send(Message::AssignAck(reject(
                "assignment was addressed to a different node".to_string(),
            )))
            .await;
        return Ok(());
    }
    let bytes = assignment.payload.payload_json()?;
    let actual_sha = crate::placement::sha256_hex_str(bytes.as_bytes());
    if actual_sha != assignment.payload_sha256
        || actual_sha != assignment.payload.payload_sha256()?
    {
        let _ = outbound
            .send(Message::AssignAck(reject(
                "assignment payload checksum mismatch".to_string(),
            )))
            .await;
        return Ok(());
    }
    let fingerprint = assignment.payload.fingerprint()?;
    if format!("job-{fingerprint}") != assignment.job_id {
        let _ = outbound
            .send(Message::AssignAck(reject(
                "assignment job id does not match payload fingerprint".to_string(),
            )))
            .await;
        return Ok(());
    }
    if capabilities.find_backend(&assignment.backend).is_none()
        || !capabilities
            .find_backend(&assignment.backend)
            .map(|backend| backend.available)
            .unwrap_or(false)
    {
        let _ = outbound
            .send(Message::AssignAck(reject(
                "assigned backend is not advertised as available".to_string(),
            )))
            .await;
        return Ok(());
    }
    let hang = config.test_hang_after_assign_ms.filter(|_| {
        std::env::var("QRTD_TEST_FAULTS").as_deref() == Ok("1")
            && !shared.hang_used.swap(true, Ordering::SeqCst)
    });
    if let Some(hang_ms) = hang {
        // Simulate a network partition by stopping heartbeats and execution
        // start until after the coordinator lease has expired.
        tokio::time::sleep(Duration::from_millis(hang_ms)).await;
    }
    let accepted = AssignAck {
        job_id: assignment.job_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        fencing_epoch: assignment.fencing_epoch,
        accepted: true,
        reason: None,
    };
    let _ = outbound.send(Message::AssignAck(accepted)).await;
    let capacity_exceeded = {
        let active = shared
            .active
            .lock()
            .map_err(|_| DistError::internal("worker active map poisoned"))?;
        active.len() >= config.max_concurrent
    };
    if capacity_exceeded {
        let _ = outbound
            .send(Message::AssignAck(reject(
                "worker concurrency limit reached".to_string(),
            )))
            .await;
        return Ok(());
    }
    {
        let mut active = shared
            .active
            .lock()
            .map_err(|_| DistError::internal("worker active map poisoned"))?;
        active.insert(
            assignment.attempt_id.clone(),
            ActiveJob {
                job_id: assignment.job_id.clone(),
                attempt_id: assignment.attempt_id.clone(),
                fencing_epoch: assignment.fencing_epoch,
                cancel: CancelToken::new(),
            },
        );
    }
    let cancel = {
        let active = shared
            .active
            .lock()
            .map_err(|_| DistError::internal("worker active map poisoned"))?;
        active
            .get(&assignment.attempt_id)
            .map(|job| job.cancel.clone())
            .ok_or_else(|| DistError::internal("assignment disappeared from active map"))?
    };
    let _ = outbound
        .send(Message::Started(StartedNotice {
            job_id: assignment.job_id.clone(),
            attempt_id: assignment.attempt_id.clone(),
            fencing_epoch: assignment.fencing_epoch,
        }))
        .await;
    log.event(
        "job_started",
        &[
            ("node_id", config.node_id.clone()),
            ("job_id", assignment.job_id.clone()),
            ("backend", assignment.backend.clone()),
            ("attempt_id", assignment.attempt_id.clone()),
        ],
    );
    let duplicate = config.duplicate_result;
    let node_id = config.node_id.clone();
    let pid = std::process::id();
    let backend = assignment.backend.clone();
    let job_id = assignment.job_id.clone();
    let attempt_id = assignment.attempt_id.clone();
    let epoch = assignment.fencing_epoch;
    let payload = assignment.payload.clone();
    let shared_for_task = shared.clone();
    tokio::spawn(async move {
        let runtime_for_task = runtime.clone();
        let payload_for_task = payload.clone();
        let backend_for_task = backend.clone();
        let cancel_for_task = cancel.clone();
        let execution = tokio::task::spawn_blocking(move || {
            execute_one(
                &runtime_for_task,
                &payload_for_task,
                &backend_for_task,
                cancel_for_task,
            )
        })
        .await;
        if let Ok(mut active) = shared_for_task.active.lock() {
            active.remove(&attempt_id);
        }
        match execution {
            Ok(Ok(outcome)) => {
                match WorkerResult::new(
                    &job_id,
                    &attempt_id,
                    epoch,
                    &node_id,
                    pid,
                    &backend,
                    outcome,
                ) {
                    Ok(result) => {
                        let _ = outbound.send(Message::Result(result.clone())).await;
                        if duplicate {
                            let _ = outbound.send(Message::Result(result)).await;
                        }
                    }
                    Err(error) => {
                        let failure = WorkerFailure {
                            job_id: job_id.clone(),
                            attempt_id: attempt_id.clone(),
                            fencing_epoch: epoch,
                            node_id: node_id.clone(),
                            worker_pid: pid,
                            backend: backend.clone(),
                            error: RuntimeError::internal(error.message),
                        };
                        let _ = outbound.send(Message::WorkerFailure(failure)).await;
                    }
                }
            }
            Ok(Err(error)) => {
                let failure = WorkerFailure {
                    job_id: job_id.clone(),
                    attempt_id: attempt_id.clone(),
                    fencing_epoch: epoch,
                    node_id: node_id.clone(),
                    worker_pid: pid,
                    backend: backend.clone(),
                    error,
                };
                let _ = outbound.send(Message::WorkerFailure(failure)).await;
            }
            Err(join_error) => {
                let failure = WorkerFailure {
                    job_id: job_id.clone(),
                    attempt_id: attempt_id.clone(),
                    fencing_epoch: epoch,
                    node_id: node_id.clone(),
                    worker_pid: pid,
                    backend: backend.clone(),
                    error: RuntimeError::internal(format!(
                        "worker execution task failed: {join_error}"
                    )),
                };
                let _ = outbound.send(Message::WorkerFailure(failure)).await;
            }
        }
    });
    Ok(())
}

fn execute_one(
    runtime: &QrtRuntime,
    payload: &JobPayload,
    backend: &str,
    cancel: CancelToken,
) -> std::result::Result<ExecutionOutcome, RuntimeError> {
    let mut request: ExecutionRequest = payload.request.clone();
    request.backend = BackendSelection::Id {
        id: backend.to_string(),
    };
    request.seed = Some(
        payload
            .seed()
            .map_err(|error| RuntimeError::internal(error.message))?,
    );
    let prepared = runtime.prepare_job(&payload.circuit, &request)?;
    if prepared.plan.backend != backend {
        return Err(RuntimeError::unsupported(format!(
            "worker planner selected '{}' but '{}' was explicitly assigned; refusing silent downgrade",
            prepared.plan.backend, backend
        )));
    }
    runtime.execute_direct(&prepared, cancel)
}

fn handle_heartbeat_ack(shared: &WorkerShared, ack: HeartbeatAck, log: &WorkerLog) {
    if ack.cancel_job_ids.is_empty() {
        return;
    }
    let active = match shared.active.lock() {
        Ok(active) => active,
        Err(_) => return,
    };
    for (_, job) in active.iter() {
        if ack.cancel_job_ids.iter().any(|id| id == &job.job_id) {
            job.cancel.cancel();
            log.event(
                "job_cancelled",
                &[
                    ("job_id", job.job_id.clone()),
                    ("attempt_id", job.attempt_id.clone()),
                ],
            );
        }
    }
}

fn cancel_all(shared: &WorkerShared) {
    if let Ok(active) = shared.active.lock() {
        for job in active.values() {
            job.cancel.cancel();
        }
    }
}

/// Build the worker capability snapshot for tests/status without connecting.
pub fn local_capability_snapshot(
    config: &WorkerConfig,
) -> DistResult<crate::placement::NodeCapabilities> {
    let limits = Limits::default();
    let now = crate::time_now();
    let registry = if config.cpu_only {
        Registry::local(&limits, now)?
    } else {
        Registry::local_v2(&limits, now)?
    };
    let runtime = QrtRuntime::from_parts(limits, registry, None, Arc::new(SystemClock));
    let backend_list = runtime
        .backends()
        .into_iter()
        .map(|info| crate::placement::BackendAdvertisement {
            capabilities: info.capabilities,
            available: info.available,
            availability_reason: info.availability_reason,
        })
        .collect::<Vec<_>>();
    if config.require_gpu && detect_gpu(&backend_list).is_none() {
        return Err(DistError::unavailable(
            "no real GPU backend is available for a GPU-required worker",
        ));
    }
    capability_snapshot(
        config.node_id.clone(),
        std::process::id(),
        backend_list,
        config.max_concurrent,
    )
}
