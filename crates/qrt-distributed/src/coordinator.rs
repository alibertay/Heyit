//! Coordinator: durable queue, mTLS control plane, leases/fencing, fair dispatch,
//! capability-aware routing, health/metrics endpoints and backup tooling.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_rustls::server::TlsStream;

use qrt_core::RuntimeError;
use qrt_engine::time::{Clock, SystemClock};

use crate::error::{DistError, DistErrorKind, DistResult};
use crate::job::{CommitDecision, JobPayload, JobState, RecoveryStatus, WorkerResult};
use crate::placement::{
    route, BackendAdvertisement, GpuAdvertisement, NodeCapabilities, NodeView, RouteRequest,
    NODE_SCHEMA_VERSION,
};
use crate::protocol::{
    read_message, validate_hello, write_message, AssignAck, CancelAck, Heartbeat, HeartbeatAck,
    Hello, HelloAck, JobIdRequest, Message, NodeHealth, ProtocolError, QueueHealth, RegisterAck,
    RegisterNode, ResultAck, ResultReply, Role, ShutdownNotice, StatusReply, StorageHealth,
    WorkerFailure, PROTOCOL_VERSION,
};
use crate::store::{DurableEvent, Store, StoreConfig};
use crate::tls::{ServerTls, TlsPaths, TrustPolicy};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorConfig {
    pub bind: String,
    pub health_bind: Option<String>,
    pub port_file: Option<PathBuf>,
    pub health_port_file: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub tls: TlsPaths,
    pub trust_file: PathBuf,
    pub lease_ttl_ms: u64,
    pub heartbeat_ms: u64,
    pub node_offline_ms: u64,
    pub dispatch_interval_ms: u64,
    pub placement_timeout_ms: u64,
    pub max_attempts: u32,
    pub max_queue: usize,
    pub max_reserved_memory_bytes: u64,
    pub max_payload_bytes: usize,
    pub max_frame_bytes: usize,
    pub node_concurrency: usize,
    pub log_file: Option<PathBuf>,
}

impl CoordinatorConfig {
    pub fn from_file(path: &std::path::Path) -> DistResult<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            DistError::config(format!("cannot read coordinator config: {}", e.kind()))
        })?;
        let config: Self = serde_json::from_str(&text)
            .map_err(|e| DistError::config(format!("invalid coordinator config: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> DistResult<()> {
        crate::tls::validate_bind_address(&self.bind)?;
        if let Some(health) = &self.health_bind {
            crate::tls::validate_bind_address(health)?;
        }
        if self.lease_ttl_ms < 100 || self.lease_ttl_ms > 600_000 {
            return Err(DistError::config("lease_ttl_ms must be in 100..=600000"));
        }
        if self.heartbeat_ms < 20 || self.heartbeat_ms >= self.lease_ttl_ms {
            return Err(DistError::config(
                "heartbeat_ms must be positive and shorter than the lease TTL",
            ));
        }
        if self.node_offline_ms < self.heartbeat_ms {
            return Err(DistError::config(
                "node_offline_ms must be at least heartbeat_ms",
            ));
        }
        if self.max_attempts == 0 || self.max_attempts > 32 {
            return Err(DistError::config("max_attempts must be in 1..=32"));
        }
        if self.max_queue == 0 || self.max_queue > 100_000 {
            return Err(DistError::config("max_queue is outside 1..=100000"));
        }
        if self.node_concurrency == 0 || self.node_concurrency > 64 {
            return Err(DistError::config("node_concurrency is outside 1..=64"));
        }
        if self.max_frame_bytes < 4096 || self.max_frame_bytes > 128 * 1024 * 1024 {
            return Err(DistError::config(
                "max_frame_bytes is outside 4096..=128MiB",
            ));
        }
        if self.max_payload_bytes == 0 || self.max_payload_bytes > self.max_frame_bytes {
            return Err(DistError::config(
                "max_payload_bytes must be positive and at most max_frame_bytes",
            ));
        }
        self.tls.validate()?;
        if !self.trust_file.is_file() {
            return Err(DistError::config("trust file does not exist"));
        }
        Ok(())
    }

    pub fn store_config(&self) -> StoreConfig {
        StoreConfig {
            limits: qrt_core::Limits::default(),
            max_attempts: self.max_attempts,
            max_queue: self.max_queue,
            max_reserved_memory_bytes: self.max_reserved_memory_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthSnapshot {
    pub report: crate::protocol::HealthReport,
    pub metrics: crate::protocol::MetricsReport,
}

struct Session {
    cert_fingerprint: String,
    capabilities: NodeCapabilities,
    tx: mpsc::Sender<Message>,
    shutdown: oneshot::Sender<()>,
    last_seen_unix: u64,
    connection_id: u64,
    last_dispatch_seq: u64,
}

#[derive(Default)]
struct Counters {
    submissions: u64,
    duplicate_submissions: u64,
    worker_registrations: u64,
    worker_disconnects: u64,
    assignments: u64,
    results_committed: u64,
    results_fenced: u64,
    results_duplicate: u64,
    cancelled: u64,
    health_requests: u64,
    rejected_connections: u64,
}

struct CoordinatorLog {
    path: Option<PathBuf>,
}

impl CoordinatorLog {
    fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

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
            if safe_key.is_empty() {
                continue;
            }
            object.insert(safe_key, serde_json::Value::String(value.clone()));
        }
        let line = serde_json::Value::Object(object).to_string();
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = writeln!(file, "{line}");
        }
    }
}

pub struct Coordinator {
    config: CoordinatorConfig,
    store: Arc<Store>,
    tls: Arc<ServerTls>,
    clock: Arc<dyn Clock>,
    recovery: RecoveryStatus,
    started: Instant,
    sessions: Mutex<HashMap<String, Session>>,
    dispatch_notify: Notify,
    shutdown: AtomicBool,
    dispatch_seq: AtomicU64,
    connection_seq: AtomicU64,
    counters: Mutex<Counters>,
    log: CoordinatorLog,
    nonces: crate::protocol::NonceCache,
    listen_addr: Mutex<Option<std::net::SocketAddr>>,
    health_addr: Mutex<Option<std::net::SocketAddr>>,
}

impl Coordinator {
    pub async fn run(config: CoordinatorConfig) -> DistResult<()> {
        config.validate()?;
        std::fs::create_dir_all(&config.state_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&config.state_dir)?.permissions();
            perms.set_mode(0o700);
            let _ = std::fs::set_permissions(&config.state_dir, perms);
        }
        let db_path = config.state_dir.join("coordinator.sqlite");
        let store = Arc::new(Store::open(&db_path, config.store_config())?);
        let now = crate::time_now();
        let recovery = store.rehydrate(now)?;
        let trust = TrustPolicy::load(&config.trust_file)?;
        let tls = Arc::new(ServerTls::load(&config.tls, trust)?);
        let bind = crate::tls::validate_bind_address(&config.bind)?;
        let listener = TcpListener::bind(bind)
            .await
            .map_err(|e| DistError::io(format!("coordinator bind failed: {}", e.kind())))?;
        let listen_addr = listener
            .local_addr()
            .map_err(|e| DistError::io(format!("listen address unavailable: {}", e.kind())))?;
        if let Some(path) = &config.port_file {
            write_addr_file(path, listen_addr)?;
        }
        let health_addr = if let Some(health) = &config.health_bind {
            let addr = crate::tls::validate_bind_address(health)?;
            let health_listener = TcpListener::bind(addr)
                .await
                .map_err(|e| DistError::io(format!("health bind failed: {}", e.kind())))?;
            let actual = health_listener
                .local_addr()
                .map_err(|e| DistError::io(format!("health address unavailable: {}", e.kind())))?;
            if let Some(path) = &config.health_port_file {
                write_addr_file(path, actual)?;
            }
            Some((health_listener, actual))
        } else {
            None
        };
        let log = CoordinatorLog::new(config.log_file.clone());
        let coordinator = Arc::new(Self {
            config,
            store,
            tls,
            clock: Arc::new(SystemClock),
            recovery,
            started: Instant::now(),
            sessions: Mutex::new(HashMap::new()),
            dispatch_notify: Notify::new(),
            shutdown: AtomicBool::new(false),
            dispatch_seq: AtomicU64::new(1),
            connection_seq: AtomicU64::new(1),
            counters: Mutex::new(Counters::default()),
            log,
            nonces: crate::protocol::NonceCache::new(300),
            listen_addr: Mutex::new(Some(listen_addr)),
            health_addr: Mutex::new(health_addr.as_ref().map(|(_, addr)| *addr)),
        });
        coordinator.log.event(
            "coordinator_started",
            &[
                ("listen", listen_addr.to_string()),
                (
                    "coordinator_epoch",
                    coordinator.recovery.coordinator_epoch.to_string(),
                ),
            ],
        );
        let health_task = if let Some((health_listener, _)) = health_addr {
            let coord = coordinator.clone();
            Some(tokio::spawn(async move {
                coord.health_loop(health_listener).await;
            }))
        } else {
            None
        };
        let dispatch_task = {
            let coord = coordinator.clone();
            tokio::spawn(async move {
                coord.dispatch_loop().await;
            })
        };
        let accept = coordinator.clone();
        let mut shutdown_signal = Box::pin(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let coord = accept.clone();
                            tokio::spawn(async move {
                                if let Err(error) = coord.handle_connection(stream).await {
                                    let mut counters = coord.counters.lock().unwrap_or_else(|e| e.into_inner());
                                    counters.rejected_connections = counters.rejected_connections.saturating_add(1);
                                    coord.log.event("connection_closed", &[
                                        ("error_kind", format!("{:?}", error.kind)),
                                        ("code", error.code.clone()),
                                    ]);
                                }
                            });
                        }
                        Err(error) => {
                            coordinator.log.event("accept_error", &[("kind", format!("{:?}", error.kind()))]);
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }
                }
                _ = &mut shutdown_signal => {
                    coordinator.log.event("coordinator_stopping", &[("reason", "ctrl_c".to_string())]);
                    coordinator.shutdown.store(true, Ordering::SeqCst);
                    coordinator.dispatch_notify.notify_waiters();
                    break;
                }
            }
        }
        dispatch_task.abort();
        if let Some(task) = health_task {
            task.abort();
        }
        let sessions = coordinator.drain_sessions();
        for session in sessions {
            let _ = session.tx.try_send(Message::Shutdown(ShutdownNotice {
                reason: "coordinator shutting down".to_string(),
            }));
            let _ = session.shutdown.send(());
        }
        Ok(())
    }

    pub fn listen_addr(&self) -> Option<std::net::SocketAddr> {
        *self.listen_addr.lock().ok()?
    }

    pub fn health_addr(&self) -> Option<std::net::SocketAddr> {
        *self.health_addr.lock().ok()?
    }

    pub fn recovery(&self) -> &RecoveryStatus {
        &self.recovery
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub async fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.dispatch_notify.notify_waiters();
    }

    async fn recv(&self, stream: &mut TlsStream<TcpStream>) -> DistResult<Message> {
        tokio::time::timeout(
            Duration::from_secs(10),
            read_message(stream, self.config.max_frame_bytes),
        )
        .await
        .map_err(|_| DistError::timeout("protocol message timed out"))?
    }

    async fn handle_connection(&self, stream: TcpStream) -> DistResult<()> {
        let (mut stream, identity) =
            match tokio::time::timeout(Duration::from_secs(10), self.tls.accept(stream)).await {
                Ok(Ok(value)) => value,
                Ok(Err(error)) => {
                    self.log.event(
                        "tls_rejected",
                        &[("error_kind", format!("{:?}", error.kind))],
                    );
                    return Err(error);
                }
                Err(_) => {
                    self.log
                        .event("tls_rejected", &[("error_kind", "timeout".to_string())]);
                    return Err(DistError::tls("TLS handshake timed out"));
                }
            };
        let hello: Hello = match self.recv(&mut stream).await? {
            Message::Hello(hello) => hello,
            Message::Error(error) => return Err(error.error),
            other => {
                return Err(DistError::protocol(format!(
                    "expected hello, received {}",
                    other.kind()
                )))
            }
        };
        validate_hello(&hello)?;
        if hello.role != identity.role {
            return Err(DistError::security(
                "hello role does not match the certificate trust entry",
            ));
        }
        if let Some(expected) = &identity.node_id {
            if hello.node_id.as_deref() != Some(expected.as_str()) {
                return Err(DistError::security(
                    "hello node id does not match the certificate trust entry",
                ));
            }
        }
        self.check_nonce(&hello.nonce)?;
        let ack = HelloAck {
            protocol_version: PROTOCOL_VERSION,
            coordinator_epoch: self.recovery.coordinator_epoch,
            server_time_unix: self.clock.now_unix(),
            heartbeat_interval_ms: self.config.heartbeat_ms,
            lease_ttl_ms: self.config.lease_ttl_ms,
        };
        write_message(
            &mut stream,
            &Message::HelloAck(ack),
            self.config.max_frame_bytes,
        )
        .await?;
        match hello.role {
            Role::Worker => {
                self.handle_worker(stream, hello, identity.fingerprint)
                    .await
            }
            Role::Client => self.handle_client(stream, hello).await,
        }
    }

    fn check_nonce(&self, nonce: &str) -> DistResult<()> {
        self.nonces.check(nonce, crate::time_now())
    }

    async fn handle_worker(
        &self,
        mut stream: TlsStream<TcpStream>,
        hello: Hello,
        fingerprint: String,
    ) -> DistResult<()> {
        let node_id = hello
            .node_id
            .clone()
            .ok_or_else(|| DistError::protocol("worker hello is missing a node id"))?;
        let register: RegisterNode = match self.recv(&mut stream).await? {
            Message::Register(register) => register,
            Message::Error(error) => return Err(error.error),
            other => {
                return Err(DistError::protocol(format!(
                    "expected register, received {}",
                    other.kind()
                )))
            }
        };
        let capabilities = register.capabilities;
        capabilities.validate()?;
        if capabilities.node_id != node_id {
            return Err(DistError::security(
                "registered node id does not match hello node id",
            ));
        }
        if capabilities.pid != hello.pid {
            return Err(DistError::security(
                "registered pid does not match hello pid",
            ));
        }
        let caps_sha = capabilities.capabilities_sha256()?;
        if caps_sha != register.capabilities_sha256 {
            return Err(DistError::protocol(
                "node capability checksum does not match its contents",
            ));
        }
        let now = self.clock.now_unix();
        self.store.record_node(&capabilities, &fingerprint, now)?;
        let (tx, mut rx) = mpsc::channel::<Message>(32);
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let connection_id = self.connection_seq.fetch_add(1, Ordering::SeqCst);
        {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| DistError::internal("session map poisoned"))?;
            if let Some(old) = sessions.remove(&node_id) {
                let _ = old.tx.try_send(Message::Shutdown(ShutdownNotice {
                    reason: "replaced by a new worker connection".to_string(),
                }));
                let _ = old.shutdown.send(());
            }
            sessions.insert(
                node_id.clone(),
                Session {
                    cert_fingerprint: fingerprint.clone(),
                    capabilities: capabilities.clone(),
                    tx,
                    shutdown: shutdown_tx,
                    last_seen_unix: now,
                    connection_id,
                    last_dispatch_seq: 0,
                },
            );
        }
        {
            let mut counters = self
                .counters
                .lock()
                .map_err(|_| DistError::internal("counter lock poisoned"))?;
            counters.worker_registrations = counters.worker_registrations.saturating_add(1);
        }
        self.log.event(
            "worker_registered",
            &[
                ("node_id", node_id.clone()),
                ("pid", capabilities.pid.to_string()),
                (
                    "gpu",
                    capabilities
                        .gpu
                        .as_ref()
                        .map(|g| g.backend_id.clone())
                        .unwrap_or_else(|| "none".to_string()),
                ),
            ],
        );
        write_message(
            &mut stream,
            &Message::RegisterAck(RegisterAck {
                accepted: true,
                coordinator_epoch: self.recovery.coordinator_epoch,
                heartbeat_interval_ms: self.config.heartbeat_ms,
                lease_ttl_ms: self.config.lease_ttl_ms,
                message: "registered".to_string(),
            }),
            self.config.max_frame_bytes,
        )
        .await?;
        self.dispatch_notify.notify_one();
        let idle_timeout = Duration::from_millis(
            self.config
                .lease_ttl_ms
                .saturating_mul(4)
                .saturating_add(self.config.heartbeat_ms * 2)
                .max(500),
        );
        let (reader, mut writer) = tokio::io::split(stream);
        let read_next =
            |reader| crate::protocol::next_frame(reader, self.config.max_frame_bytes, idle_timeout);
        let mut frame = Box::pin(read_next(reader));
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                outgoing = rx.recv() => {
                    match outgoing {
                        Some(message) => {
                            if let Err(error) = write_message(&mut writer, &message, self.config.max_frame_bytes).await {
                                self.log.event("worker_write_failed", &[("node_id", node_id.clone()), ("kind", format!("{:?}", error.kind))]);
                                break;
                            }
                        }
                        None => break,
                    }
                }
                (reader, incoming) = &mut frame => {
                    let incoming = match incoming {
                        Ok(Ok(message)) => message,
                        Ok(Err(error)) => {
                            self.log.event("worker_read_failed", &[("node_id", node_id.clone()), ("kind", format!("{:?}", error.kind))]);
                            break;
                        }
                        Err(_) => {
                            self.log.event("worker_idle_timeout", &[("node_id", node_id.clone())]);
                            break;
                        }
                    };
                    frame.set(read_next(reader));
                    match self.handle_worker_message(&node_id, connection_id, incoming).await {
                        Ok(Some(reply)) => {
                            if let Err(error) = write_message(&mut writer, &reply, self.config.max_frame_bytes).await {
                                self.log.event("worker_write_failed", &[("node_id", node_id.clone()), ("kind", format!("{:?}", error.kind))]);
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let _ = write_message(
                                &mut writer,
                                &Message::Error(ProtocolError { error: error.clone() }),
                                self.config.max_frame_bytes,
                            ).await;
                            self.log.event("worker_protocol_error", &[("node_id", node_id.clone()), ("code", error.code.clone())]);
                            if error.kind == DistErrorKind::Security {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let removed = {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| DistError::internal("session map poisoned"))?;
            if sessions
                .get(&node_id)
                .map(|session| session.connection_id == connection_id)
                .unwrap_or(false)
            {
                sessions.remove(&node_id);
                true
            } else {
                false
            }
        };
        if removed {
            let now = self.clock.now_unix();
            let _ = self.store.fence_node(&node_id, "worker_disconnected", now);
            let mut counters = self
                .counters
                .lock()
                .map_err(|_| DistError::internal("counter lock poisoned"))?;
            counters.worker_disconnects = counters.worker_disconnects.saturating_add(1);
            self.log
                .event("worker_disconnected", &[("node_id", node_id.clone())]);
            self.dispatch_notify.notify_one();
        }
        Ok(())
    }

    async fn handle_worker_message(
        &self,
        node_id: &str,
        connection_id: u64,
        message: Message,
    ) -> DistResult<Option<Message>> {
        match message {
            Message::Heartbeat(heartbeat) => {
                self.handle_heartbeat(node_id, connection_id, heartbeat)
                    .await
            }
            Message::AssignAck(ack) => {
                self.handle_assign_ack(node_id, ack).await?;
                Ok(None)
            }
            Message::Started(started) => {
                let now = self.clock.now_unix();
                self.store.mark_running(
                    &started.job_id,
                    &started.attempt_id,
                    started.fencing_epoch,
                    now,
                )?;
                Ok(None)
            }
            Message::Result(result) => {
                let reply = self.commit_worker_result(node_id, result).await?;
                Ok(Some(reply))
            }
            Message::WorkerFailure(failure) => {
                let reply = self.commit_worker_failure(node_id, failure).await?;
                Ok(Some(reply))
            }
            Message::Shutdown(_) => Ok(None),
            other => Err(DistError::protocol(format!(
                "worker sent an unexpected message {}",
                other.kind()
            ))),
        }
    }

    async fn handle_heartbeat(
        &self,
        node_id: &str,
        connection_id: u64,
        heartbeat: Heartbeat,
    ) -> DistResult<Option<Message>> {
        if heartbeat.node_id != node_id {
            return Err(DistError::security(
                "heartbeat node id does not match the registered session",
            ));
        }
        let now = self.clock.now_unix();
        if heartbeat.sent_unix.abs_diff(now) > 86_400 {
            // Clock skew is tolerated for observability, but leases always use
            // the coordinator clock; log the observation without rejecting.
            self.log.event(
                "worker_clock_skew",
                &[
                    ("node_id", node_id.to_string()),
                    (
                        "skew_seconds",
                        heartbeat.sent_unix.abs_diff(now).to_string(),
                    ),
                ],
            );
        }
        if let Some(caps) = &heartbeat.capabilities {
            caps.validate()?;
            if caps.node_id != node_id || caps.pid != heartbeat.pid {
                return Err(DistError::security(
                    "heartbeat capability identity does not match the node",
                ));
            }
            let (changed, fingerprint) = {
                let mut sessions = self
                    .sessions
                    .lock()
                    .map_err(|_| DistError::internal("session map poisoned"))?;
                let session = sessions.get_mut(node_id).ok_or_else(|| {
                    DistError::security("heartbeat arrived on an unregistered session")
                })?;
                if session.connection_id != connection_id {
                    return Err(DistError::security(
                        "heartbeat arrived on a stale worker session",
                    ));
                }
                let changed = &session.capabilities != caps;
                session.capabilities = caps.clone();
                session.last_seen_unix = now;
                (changed, session.cert_fingerprint.clone())
            };
            if changed {
                self.store.record_node(caps, &fingerprint, now)?;
            }
        }
        let renewals = self
            .store
            .renew_node(node_id, now, self.config.lease_ttl_ms)?;
        {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| DistError::internal("session map poisoned"))?;
            if let Some(session) = sessions.get_mut(node_id) {
                session.last_seen_unix = now;
            }
        }
        let cancel_job_ids: Vec<String> = renewals
            .iter()
            .filter(|renewal| renewal.cancel_requested)
            .map(|renewal| renewal.job_id.clone())
            .collect();
        Ok(Some(Message::HeartbeatAck(HeartbeatAck {
            coordinator_time_unix: now,
            lease_ttl_ms: self.config.lease_ttl_ms,
            renewals,
            cancel_job_ids,
        })))
    }

    async fn handle_assign_ack(&self, node_id: &str, ack: AssignAck) -> DistResult<()> {
        if !ack.accepted {
            let now = self.clock.now_unix();
            self.store.abandon_attempt(
                &ack.job_id,
                &ack.attempt_id,
                ack.fencing_epoch,
                &format!(
                    "worker_rejected_assignment:{}",
                    ack.reason.unwrap_or_else(|| "unspecified".to_string())
                ),
                now,
            )?;
            self.dispatch_notify.notify_one();
        }
        self.log.event(
            "assignment_ack",
            &[
                ("node_id", node_id.to_string()),
                ("job_id", ack.job_id),
                ("accepted", ack.accepted.to_string()),
            ],
        );
        Ok(())
    }

    async fn commit_worker_result(
        &self,
        node_id: &str,
        result: WorkerResult,
    ) -> DistResult<Message> {
        if result.node_id != node_id {
            return Err(DistError::security(
                "result node id does not match the registered session",
            ));
        }
        result.verify_hash()?;
        let now = self.clock.now_unix();
        let mut outcome = result.outcome.clone();
        outcome.provenance.notes.push(format!(
            "distributed_node={node_id};worker_pid={};attempt={};fencing_epoch={};transport=mtls;coordinator_epoch={}",
            result.worker_pid, result.attempt_id, result.fencing_epoch, self.recovery.coordinator_epoch
        ));
        let rebased = WorkerResult::new(
            &result.job_id,
            &result.attempt_id,
            result.fencing_epoch,
            &result.node_id,
            result.worker_pid,
            &result.backend,
            outcome,
        )?;
        match self.store.commit_result(&rebased, now) {
            Ok((decision, terminal)) => {
                let mut counters = self
                    .counters
                    .lock()
                    .map_err(|_| DistError::internal("counter lock poisoned"))?;
                match decision {
                    CommitDecision::Committed => {
                        counters.results_committed = counters.results_committed.saturating_add(1)
                    }
                    CommitDecision::Fenced => {
                        counters.results_fenced = counters.results_fenced.saturating_add(1)
                    }
                    CommitDecision::Duplicate => {
                        counters.results_duplicate = counters.results_duplicate.saturating_add(1)
                    }
                }
                drop(counters);
                self.log.event(
                    "result_decision",
                    &[
                        ("node_id", node_id.to_string()),
                        ("job_id", result.job_id.clone()),
                        ("decision", format!("{decision:?}")),
                    ],
                );
                self.dispatch_notify.notify_one();
                Ok(Message::ResultAck(ResultAck {
                    job_id: result.job_id,
                    decision,
                    terminal_state: terminal,
                    message: format!("{decision:?}"),
                }))
            }
            Err(error) => Ok(Message::Error(ProtocolError { error })),
        }
    }

    async fn commit_worker_failure(
        &self,
        node_id: &str,
        failure: WorkerFailure,
    ) -> DistResult<Message> {
        if failure.node_id != node_id {
            return Err(DistError::security(
                "failure node id does not match the registered session",
            ));
        }
        let now = self.clock.now_unix();
        match self.store.commit_worker_failure(
            &failure.job_id,
            &failure.attempt_id,
            failure.fencing_epoch,
            &failure.node_id,
            &failure.error,
            now,
        ) {
            Ok((decision, terminal)) => {
                self.dispatch_notify.notify_one();
                Ok(Message::ResultAck(ResultAck {
                    job_id: failure.job_id,
                    decision,
                    terminal_state: terminal,
                    message: format!("{decision:?}"),
                }))
            }
            Err(error) => Ok(Message::Error(ProtocolError { error })),
        }
    }

    async fn handle_client(
        &self,
        mut stream: TlsStream<TcpStream>,
        _hello: Hello,
    ) -> DistResult<()> {
        loop {
            let message = match tokio::time::timeout(
                Duration::from_secs(300),
                read_message(&mut stream, self.config.max_frame_bytes),
            )
            .await
            {
                Ok(Ok(message)) => message,
                Ok(Err(error)) => {
                    self.log.event(
                        "client_read_failed",
                        &[("kind", format!("{:?}", error.kind))],
                    );
                    return Ok(());
                }
                Err(_) => return Ok(()),
            };
            let reply = match message {
                Message::Submit(payload) => self.client_submit(payload),
                Message::Status(request) => self.client_status(request),
                Message::FetchResult(request) => self.client_result(request),
                Message::Cancel(request) => self.client_cancel(request),
                Message::Health => {
                    {
                        let mut counters = self
                            .counters
                            .lock()
                            .map_err(|_| DistError::internal("counter lock poisoned"))?;
                        counters.health_requests = counters.health_requests.saturating_add(1);
                    }
                    Ok(Message::HealthReply(Box::new(self.health_report()?)))
                }
                Message::Metrics => Ok(Message::MetricsReply(self.metrics_report()?)),
                Message::Shutdown(_) => return Ok(()),
                other => Err(DistError::protocol(format!(
                    "client sent an unexpected message {}",
                    other.kind()
                ))),
            };
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => Message::Error(ProtocolError { error }),
            };
            write_message(&mut stream, &reply, self.config.max_frame_bytes).await?;
        }
    }

    fn client_submit(&self, payload: JobPayload) -> DistResult<Message> {
        let payload_json = payload.payload_json()?;
        if payload_json.len() > self.config.max_payload_bytes {
            return Err(DistError::budget(format!(
                "job payload {} bytes exceeds coordinator cap {}",
                payload_json.len(),
                self.config.max_payload_bytes
            )));
        }
        payload.validate(&self.store.config().limits)?;
        let now = self.clock.now_unix();
        let placement = payload.placement.clone();
        let nodes = self.node_views()?;
        let candidate = route(RouteRequest {
            policy: &placement,
            circuit: &payload.circuit,
            request: &payload.request,
            nodes: &nodes,
            now_unix: now,
            payload_bytes: payload_json.len() as u64,
            preferred_node: None,
        })?;
        let outcome = self.store.submit(
            &payload,
            Some(&candidate.node_id),
            &candidate.backend,
            candidate.memory_bytes.max(1),
            now,
        )?;
        {
            let mut counters = self
                .counters
                .lock()
                .map_err(|_| DistError::internal("counter lock poisoned"))?;
            if outcome.duplicate {
                counters.duplicate_submissions = counters.duplicate_submissions.saturating_add(1);
            } else {
                counters.submissions = counters.submissions.saturating_add(1);
            }
        }
        self.log.event(
            "submission",
            &[
                ("job_id", outcome.job_id.clone()),
                ("duplicate", outcome.duplicate.to_string()),
                ("node_id", candidate.node_id.clone()),
                ("backend", candidate.backend.clone()),
            ],
        );
        self.dispatch_notify.notify_one();
        Ok(Message::SubmitAck(outcome))
    }

    fn client_status(&self, request: JobIdRequest) -> DistResult<Message> {
        let job = self.store.get_job(&request.job_id)?;
        Ok(Message::StatusReply(StatusReply {
            job: job.summary,
            last_attempt_id: job.last_attempt_id,
            last_fencing_epoch: job.last_fencing_epoch,
            last_node_id: job.last_node_id,
            lease_expires_unix: job.lease_expires_unix,
            kernel_plan: None,
        }))
    }

    fn client_result(&self, request: JobIdRequest) -> DistResult<Message> {
        let job = self.store.get_job(&request.job_id)?;
        Ok(Message::ResultReply(ResultReply {
            job_id: job.summary.id,
            state: job.summary.state,
            outcome: job.result,
            error: job.summary.error,
        }))
    }

    fn client_cancel(&self, request: JobIdRequest) -> DistResult<Message> {
        let now = self.clock.now_unix();
        let summary = self.store.request_cancel(&request.job_id, now)?;
        self.dispatch_notify.notify_one();
        {
            let mut counters = self
                .counters
                .lock()
                .map_err(|_| DistError::internal("counter lock poisoned"))?;
            counters.cancelled = counters.cancelled.saturating_add(1);
        }
        Ok(Message::CancelAck(CancelAck {
            job_id: summary.id,
            state: summary.state,
            cancel_requested: summary.cancel_requested,
        }))
    }

    fn node_views(&self) -> DistResult<Vec<NodeView>> {
        let now = self.clock.now_unix();
        let records = self.store.nodes()?;
        let capabilities = self.store.node_capabilities()?;
        let caps_by_id: BTreeMap<&str, &NodeCapabilities> = capabilities
            .iter()
            .map(|caps| (caps.node_id.as_str(), caps))
            .collect();
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| DistError::internal("session map poisoned"))?;
        let mut views = Vec::new();
        for record in records {
            let Some(caps) = caps_by_id.get(record.node_id.as_str()) else {
                continue;
            };
            let live = sessions.get(&record.node_id).filter(|session| {
                now.saturating_sub(session.last_seen_unix) * 1000 <= self.config.node_offline_ms
            });
            let inflight = self.store.inflight_count(&record.node_id)? as usize;
            views.push(NodeView {
                capabilities: (*caps).clone(),
                online: live.is_some() && record.online,
                last_seen_unix: live
                    .map(|session| session.last_seen_unix)
                    .unwrap_or(record.last_seen_unix),
                inflight,
                last_dispatch_seq: live.map(|session| session.last_dispatch_seq).unwrap_or(0),
            });
        }
        Ok(views)
    }

    async fn dispatch_loop(self: Arc<Self>) {
        let interval = Duration::from_millis(self.config.dispatch_interval_ms.max(10));
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            tokio::select! {
                _ = self.dispatch_notify.notified() => {}
                _ = tokio::time::sleep(interval) => {}
            }
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            if let Err(error) = self.dispatch_once().await {
                self.log.event(
                    "dispatch_error",
                    &[
                        ("kind", format!("{:?}", error.kind)),
                        ("code", error.code.clone()),
                    ],
                );
            }
        }
    }

    async fn dispatch_once(&self) -> DistResult<()> {
        let now = self.clock.now_unix();
        let _expired = self.store.expire_leases(now)?;
        let nodes = self.node_views()?;
        if nodes.iter().all(|node| !node.online) {
            return Ok(());
        }
        let queued = self.store.queued_ids(128)?;
        for job_id in queued {
            if self.shutdown.load(Ordering::SeqCst) {
                return Ok(());
            }
            let job = match self.store.get_job(&job_id) {
                Ok(job) => job,
                Err(error) if error.kind == DistErrorKind::Corruption => return Err(error),
                Err(_) => continue,
            };
            if job.summary.state != JobState::Queued {
                continue;
            }
            if job.summary.cancel_requested {
                continue;
            }
            let payload_bytes = job.payload.payload_bytes().unwrap_or(0);
            let route = route(RouteRequest {
                policy: &job.payload.placement,
                circuit: &job.payload.circuit,
                request: &job.payload.request,
                nodes: &nodes,
                now_unix: now,
                payload_bytes,
                preferred_node: job.summary.preferred_node.as_deref(),
            });
            let candidate = match route {
                Ok(candidate) => candidate,
                Err(error) => {
                    let age_ms = now
                        .saturating_sub(job.summary.created_unix)
                        .saturating_mul(1000);
                    if age_ms >= self.config.placement_timeout_ms {
                        let runtime_error: RuntimeError =
                            RuntimeError::backend_unavailable(error.message.clone());
                        self.store.fail_job(&job_id, &runtime_error, now)?;
                        self.log.event(
                            "job_placement_failed",
                            &[
                                ("job_id", job_id),
                                ("code", error.code),
                                (
                                    "detail",
                                    error.message.chars().take(500).collect::<String>(),
                                ),
                            ],
                        );
                    }
                    continue;
                }
            };
            let session = {
                let sessions = self
                    .sessions
                    .lock()
                    .map_err(|_| DistError::internal("session map poisoned"))?;
                sessions.get(&candidate.node_id).map(|session| {
                    (
                        session.tx.clone(),
                        session.capabilities.max_concurrent,
                        session.last_seen_unix,
                    )
                })
            };
            let Some((tx, max_concurrent, last_seen)) = session else {
                continue;
            };
            if now.saturating_sub(last_seen) * 1000 > self.config.node_offline_ms {
                continue;
            }
            let inflight = self.store.inflight_count(&candidate.node_id)? as usize;
            let capacity = max_concurrent
                .min(self.config.node_concurrency.max(1))
                .max(1);
            if inflight >= capacity {
                continue;
            }
            let Some(assignment) = self.store.claim_job(
                &job_id,
                &candidate.node_id,
                &candidate.backend,
                now,
                self.config.lease_ttl_ms,
            )?
            else {
                continue;
            };
            if let Err(_error) = tx.try_send(Message::Assign(assignment.clone())) {
                self.store.abandon_attempt(
                    &assignment.job_id,
                    &assignment.attempt_id,
                    assignment.fencing_epoch,
                    "dispatch_channel_full",
                    now,
                )?;
                continue;
            }
            {
                let mut sessions = self
                    .sessions
                    .lock()
                    .map_err(|_| DistError::internal("session map poisoned"))?;
                if let Some(session) = sessions.get_mut(&candidate.node_id) {
                    session.last_dispatch_seq = self.dispatch_seq.fetch_add(1, Ordering::SeqCst);
                }
            }
            {
                let mut counters = self
                    .counters
                    .lock()
                    .map_err(|_| DistError::internal("counter lock poisoned"))?;
                counters.assignments = counters.assignments.saturating_add(1);
            }
            self.log.event(
                "job_assigned",
                &[
                    ("job_id", job_id),
                    ("node_id", candidate.node_id.clone()),
                    ("backend", candidate.backend.clone()),
                    ("attempt_id", assignment.attempt_id),
                    ("fencing_epoch", assignment.fencing_epoch.to_string()),
                ],
            );
        }
        Ok(())
    }

    pub fn health_report(&self) -> DistResult<crate::protocol::HealthReport> {
        let now = self.clock.now_unix();
        let counts = self.store.queue_counts()?;
        let integrity = self.store.quick_check()?;
        let caps_list = self.store.node_capabilities()?;
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| DistError::internal("session map poisoned"))?;
        let mut nodes = Vec::new();
        for caps in &caps_list {
            let session = sessions.get(&caps.node_id);
            let online = session
                .map(|s| now.saturating_sub(s.last_seen_unix) * 1000 <= self.config.node_offline_ms)
                .unwrap_or(false);
            nodes.push(NodeHealth {
                node_id: caps.node_id.clone(),
                pid: caps.pid,
                online,
                last_seen_unix: session
                    .map(|s| s.last_seen_unix)
                    .unwrap_or(caps.snapshot_unix),
                backends: caps
                    .available_backends()
                    .iter()
                    .map(|b| b.capabilities.id.clone())
                    .collect(),
                gpu_backend: caps.gpu.as_ref().map(|gpu| gpu.backend_id.clone()),
                inflight: self.store.inflight_count(&caps.node_id)? as usize,
                certificate_fingerprint: session
                    .map(|s| s.cert_fingerprint.clone())
                    .or_else(|| {
                        self.store.nodes().ok().and_then(|records| {
                            records
                                .into_iter()
                                .find(|record| record.node_id == caps.node_id)
                                .map(|record| record.certificate_fingerprint)
                        })
                    })
                    .unwrap_or_default(),
            });
        }
        let ready = integrity == "ok";
        Ok(crate::protocol::HealthReport {
            protocol_version: PROTOCOL_VERSION,
            runtime_version: qrt_core::RUNTIME_VERSION.to_string(),
            status: if ready { "ok" } else { "degraded" }.to_string(),
            ready,
            uptime_seconds: self.started.elapsed().as_secs(),
            coordinator_epoch: self.recovery.coordinator_epoch,
            node_count: nodes.iter().filter(|node| node.online).count(),
            nodes,
            queue: QueueHealth {
                queued: counts.queued,
                leased: counts.leased,
                running: counts.running,
                terminal: counts.terminal,
                total: counts.total,
                reserved_memory_bytes: counts.reserved_memory_bytes,
                max_reserved_memory_bytes: self.config.max_reserved_memory_bytes,
            },
            storage: StorageHealth {
                schema_version: self.store.schema_version()?,
                integrity,
                coordinator_epoch: self.recovery.coordinator_epoch,
            },
            recovery: Some(self.recovery.clone()),
            notes: vec![
                "loopback TLS/mTLS multi-process topology; not a physical multi-host deployment"
                    .to_string(),
                "health endpoint is read-only, loopback-only and contains no secrets".to_string(),
            ],
        })
    }

    pub fn metrics_report(&self) -> DistResult<crate::protocol::MetricsReport> {
        let counters = self
            .counters
            .lock()
            .map_err(|_| DistError::internal("counter lock poisoned"))?;
        let store_counters = self.store.counters()?;
        let counts = self.store.queue_counts()?;
        let mut map = BTreeMap::new();
        map.insert("submissions".to_string(), counters.submissions);
        map.insert(
            "duplicate_submissions".to_string(),
            counters.duplicate_submissions,
        );
        map.insert(
            "worker_registrations".to_string(),
            counters.worker_registrations,
        );
        map.insert(
            "worker_disconnects".to_string(),
            counters.worker_disconnects,
        );
        map.insert("assignments".to_string(), counters.assignments);
        map.insert("results_committed".to_string(), counters.results_committed);
        map.insert("results_fenced".to_string(), counters.results_fenced);
        map.insert("results_duplicate".to_string(), counters.results_duplicate);
        map.insert("cancellations".to_string(), counters.cancelled);
        map.insert("health_requests".to_string(), counters.health_requests);
        map.insert(
            "rejected_connections".to_string(),
            counters.rejected_connections,
        );
        map.insert("store_job_submitted".to_string(), store_counters.submitted);
        map.insert(
            "store_result_commits".to_string(),
            store_counters.result_commits,
        );
        map.insert(
            "store_stale_rejections".to_string(),
            store_counters.stale_result_rejections,
        );
        map.insert(
            "store_retry_requeues".to_string(),
            store_counters.retry_requeues,
        );
        map.insert(
            "store_expired_attempts".to_string(),
            store_counters.expired_attempts,
        );
        map.insert(
            "store_fenced_attempts".to_string(),
            store_counters.fenced_attempts,
        );
        let mut gauges = BTreeMap::new();
        gauges.insert("queue_queued".to_string(), counts.queued as i64);
        gauges.insert("queue_leased".to_string(), counts.leased as i64);
        gauges.insert("queue_running".to_string(), counts.running as i64);
        gauges.insert("queue_terminal".to_string(), counts.terminal as i64);
        gauges.insert(
            "reserved_memory_bytes".to_string(),
            counts.reserved_memory_bytes as i64,
        );
        Ok(crate::protocol::MetricsReport {
            protocol_version: PROTOCOL_VERSION,
            coordinator_epoch: self.recovery.coordinator_epoch,
            uptime_seconds: self.started.elapsed().as_secs(),
            counters: map,
            gauges,
        })
    }

    pub fn events(&self, limit: usize) -> DistResult<Vec<DurableEvent>> {
        self.store.all_events(limit)
    }

    async fn health_loop(&self, listener: TcpListener) {
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            let accepted =
                tokio::time::timeout(Duration::from_millis(250), listener.accept()).await;
            let Ok(Ok((mut stream, _))) = accepted else {
                continue;
            };
            if let Err(error) = serve_health_request(self, &mut stream).await {
                self.log
                    .event("health_error", &[("kind", format!("{:?}", error.kind))]);
            }
        }
    }

    fn drain_sessions(&self) -> Vec<Session> {
        let mut sessions = match self.sessions.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        sessions.drain().map(|(_, session)| session).collect()
    }
}

async fn serve_health_request(coordinator: &Coordinator, stream: &mut TcpStream) -> DistResult<()> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .map_err(|_| DistError::timeout("health request timed out"))?
            .map_err(|e| DistError::io(format!("health read failed: {}", e.kind())))?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 8192 {
            return write_http(
                stream,
                413,
                "application/json",
                "{\"error\":\"request too large\"}",
            )
            .await;
        }
        if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut lines = text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        return write_http(
            stream,
            405,
            "application/json",
            "{\"error\":\"method not allowed\"}",
        )
        .await;
    }
    let (status, content_type, body) = match path {
        "/healthz" => {
            let report = coordinator.health_report()?;
            (200, "application/json", serde_json::to_string(&report)?)
        }
        "/readyz" => {
            let report = coordinator.health_report()?;
            let status = if report.ready { 200 } else { 503 };
            (status, "application/json", serde_json::to_string(&report)?)
        }
        "/metrics" => {
            let metrics = coordinator.metrics_report()?;
            let mut body = String::new();
            body.push_str("# HELP qrtd_up Coordinator process is up\n");
            body.push_str("# TYPE qrtd_up gauge\n");
            body.push_str("qrtd_up 1\n");
            body.push_str(&format!(
                "# TYPE qrtd_coordinator_epoch gauge\nqrtd_coordinator_epoch {}\n",
                metrics.coordinator_epoch
            ));
            for (name, value) in &metrics.counters {
                body.push_str(&format!(
                    "# TYPE qrtd_{name} counter\nqrtd_{name} {value}\n"
                ));
            }
            for (name, value) in &metrics.gauges {
                body.push_str(&format!("# TYPE qrtd_{name} gauge\nqrtd_{name} {value}\n"));
            }
            (200, "text/plain; version=0.0.4", body)
        }
        _ => (
            404,
            "application/json",
            "{\"error\":\"not found\"}".to_string(),
        ),
    };
    write_http(stream, status, content_type, &body).await
}

async fn write_http(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> DistResult<()> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .await
        .map_err(|e| DistError::io(format!("health write failed: {}", e.kind())))?;
    stream
        .flush()
        .await
        .map_err(|e| DistError::io(format!("health flush failed: {}", e.kind())))?;
    Ok(())
}

fn write_addr_file(path: &std::path::Path, addr: std::net::SocketAddr) -> DistResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    use std::io::Write;
    temp.write_all(format!("{}\n", addr.port()).as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .map_err(|e| DistError::io(format!("port file persist failed: {}", e.error.kind())))?;
    Ok(())
}

pub fn build_capability_advertisement(
    capabilities: qrt_engine::capabilities::BackendCapabilities,
    available: bool,
    availability_reason: String,
) -> BackendAdvertisement {
    BackendAdvertisement {
        capabilities,
        available,
        availability_reason,
    }
}

pub fn detect_gpu(backends: &[BackendAdvertisement]) -> Option<GpuAdvertisement> {
    backends.iter().find_map(|backend| {
        if backend.available
            && backend
                .capabilities
                .methods
                .contains(&qrt_engine::capabilities::BackendMethod::CudaStateVector)
        {
            Some(GpuAdvertisement {
                backend_id: backend.capabilities.id.clone(),
                method: qrt_engine::capabilities::BackendMethod::CudaStateVector,
                vendor: backend.capabilities.vendor.clone(),
                precision: backend.capabilities.precision.clone(),
            })
        } else {
            None
        }
    })
}

pub fn capability_snapshot(
    node_id: impl Into<String>,
    pid: u32,
    backend_list: Vec<BackendAdvertisement>,
    max_concurrent: usize,
) -> DistResult<NodeCapabilities> {
    let snapshot_unix = crate::time_now();
    let gpu = detect_gpu(&backend_list);
    let caps = NodeCapabilities {
        schema_version: NODE_SCHEMA_VERSION,
        node_id: node_id.into(),
        pid,
        protocol_version: PROTOCOL_VERSION,
        runtime_version: qrt_core::RUNTIME_VERSION.to_string(),
        cpu_threads: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        max_concurrent,
        limits: qrt_core::Limits::default(),
        backends: backend_list,
        gpu,
        snapshot_unix,
    };
    caps.validate()?;
    Ok(caps)
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_config_roundtrips_and_refuses_non_loopback_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let pki = crate::certs::generate_dev_pki(&dir.path().join("pki"), 1).unwrap();
        let config = CoordinatorConfig {
            bind: "127.0.0.1:0".to_string(),
            health_bind: Some("127.0.0.1:0".to_string()),
            port_file: None,
            health_port_file: None,
            state_dir: dir.path().join("state"),
            tls: TlsPaths {
                ca: pki.ca_cert.clone(),
                cert: pki.coordinator.cert.clone(),
                key: pki.coordinator.key.clone(),
            },
            trust_file: pki.trust_file.clone(),
            lease_ttl_ms: 2_000,
            heartbeat_ms: 250,
            node_offline_ms: 6_000,
            dispatch_interval_ms: 25,
            placement_timeout_ms: 60_000,
            max_attempts: 3,
            max_queue: 32,
            max_reserved_memory_bytes: 64 * 1024 * 1024,
            max_payload_bytes: 1024 * 1024,
            max_frame_bytes: 4 * 1024 * 1024,
            node_concurrency: 1,
            log_file: None,
        };
        config.validate().unwrap();
        let path = dir.path().join("coordinator.json");
        std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
        let loaded = CoordinatorConfig::from_file(&path).unwrap();
        assert_eq!(loaded.bind, config.bind);
        let mut unsafe_config = loaded;
        unsafe_config.bind = "0.0.0.0:9000".to_string();
        assert!(unsafe_config.validate().is_err());
        let mut bad_lease = config;
        bad_lease.heartbeat_ms = bad_lease.lease_ttl_ms;
        assert!(bad_lease.validate().is_err());
    }
}
