//! Versioned, bounded, length-prefixed JSON protocol carried only inside TLS.
//! Messages are rejected before allocation if their declared frame size is
//! outside the configured bound.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use qrt_core::{ExecutionOutcome, RuntimeError};

use crate::error::{DistError, DistResult};
use crate::job::{
    CommitDecision, JobAssignment, JobPayload, JobState, JobSummary, RecoveryStatus, SubmitOutcome,
    WorkerResult,
};
use crate::placement::NodeCapabilities;

pub const PROTOCOL_VERSION: u32 = 1;
pub const PROTOCOL_NAME: &str = "qrt-distributed";
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_NONCE_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Client,
    Worker,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Worker => "worker",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol_version: u32,
    pub role: Role,
    pub node_id: Option<String>,
    pub nonce: String,
    pub pid: u32,
    pub client_version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelloAck {
    pub protocol_version: u32,
    pub coordinator_epoch: u64,
    pub server_time_unix: u64,
    pub heartbeat_interval_ms: u64,
    pub lease_ttl_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterNode {
    pub capabilities: NodeCapabilities,
    pub capabilities_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterAck {
    pub accepted: bool,
    pub coordinator_epoch: u64,
    pub heartbeat_interval_ms: u64,
    pub lease_ttl_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveAttempt {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    pub node_id: String,
    pub pid: u32,
    pub sent_unix: u64,
    #[serde(default)]
    pub capabilities: Option<NodeCapabilities>,
    #[serde(default)]
    pub active: Vec<ActiveAttempt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRenewal {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
    pub lease_expires_unix: u64,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatAck {
    pub coordinator_time_unix: u64,
    pub lease_ttl_ms: u64,
    pub renewals: Vec<LeaseRenewal>,
    pub cancel_job_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignAck {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
    pub accepted: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartedNotice {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerFailure {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
    pub node_id: String,
    pub worker_pid: u32,
    pub backend: String,
    pub error: RuntimeError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultAck {
    pub job_id: String,
    pub decision: CommitDecision,
    pub terminal_state: Option<JobState>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobIdRequest {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusReply {
    pub job: JobSummary,
    pub last_attempt_id: Option<String>,
    pub last_fencing_epoch: u64,
    pub last_node_id: Option<String>,
    pub lease_expires_unix: Option<u64>,
    pub kernel_plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultReply {
    pub job_id: String,
    pub state: JobState,
    pub outcome: Option<ExecutionOutcome>,
    pub error: Option<RuntimeError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelAck {
    pub job_id: String,
    pub state: JobState,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeHealth {
    pub node_id: String,
    pub pid: u32,
    pub online: bool,
    pub last_seen_unix: u64,
    pub backends: Vec<String>,
    pub gpu_backend: Option<String>,
    pub inflight: usize,
    pub certificate_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueHealth {
    pub queued: u64,
    pub leased: u64,
    pub running: u64,
    pub terminal: u64,
    pub total: u64,
    pub reserved_memory_bytes: u64,
    pub max_reserved_memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageHealth {
    pub schema_version: i64,
    pub integrity: String,
    pub coordinator_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthReport {
    pub protocol_version: u32,
    pub runtime_version: String,
    pub status: String,
    pub ready: bool,
    pub uptime_seconds: u64,
    pub coordinator_epoch: u64,
    pub node_count: usize,
    pub nodes: Vec<NodeHealth>,
    pub queue: QueueHealth,
    pub storage: StorageHealth,
    pub recovery: Option<RecoveryStatus>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsReport {
    pub protocol_version: u32,
    pub coordinator_epoch: u64,
    pub uptime_seconds: u64,
    pub counters: std::collections::BTreeMap<String, u64>,
    pub gauges: std::collections::BTreeMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolError {
    pub error: DistError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownNotice {
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Message {
    Hello(Hello),
    HelloAck(HelloAck),
    Register(RegisterNode),
    RegisterAck(RegisterAck),
    Heartbeat(Heartbeat),
    HeartbeatAck(HeartbeatAck),
    Assign(JobAssignment),
    AssignAck(AssignAck),
    Started(StartedNotice),
    Result(WorkerResult),
    WorkerFailure(WorkerFailure),
    ResultAck(ResultAck),
    Submit(JobPayload),
    SubmitAck(SubmitOutcome),
    Status(JobIdRequest),
    StatusReply(StatusReply),
    FetchResult(JobIdRequest),
    ResultReply(ResultReply),
    Cancel(JobIdRequest),
    CancelAck(CancelAck),
    Health,
    HealthReply(Box<HealthReport>),
    Metrics,
    MetricsReply(MetricsReport),
    Error(ProtocolError),
    Shutdown(ShutdownNotice),
}

impl Message {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::HelloAck(_) => "hello_ack",
            Self::Register(_) => "register",
            Self::RegisterAck(_) => "register_ack",
            Self::Heartbeat(_) => "heartbeat",
            Self::HeartbeatAck(_) => "heartbeat_ack",
            Self::Assign(_) => "assign",
            Self::AssignAck(_) => "assign_ack",
            Self::Started(_) => "started",
            Self::Result(_) => "result",
            Self::WorkerFailure(_) => "worker_failure",
            Self::ResultAck(_) => "result_ack",
            Self::Submit(_) => "submit",
            Self::SubmitAck(_) => "submit_ack",
            Self::Status(_) => "status",
            Self::StatusReply(_) => "status_reply",
            Self::FetchResult(_) => "fetch_result",
            Self::ResultReply(_) => "result_reply",
            Self::Cancel(_) => "cancel",
            Self::CancelAck(_) => "cancel_ack",
            Self::Health => "health",
            Self::HealthReply(_) => "health_reply",
            Self::Metrics => "metrics",
            Self::MetricsReply(_) => "metrics_reply",
            Self::Error(_) => "error",
            Self::Shutdown(_) => "shutdown",
        }
    }
}

/// Retain the reader and its partially consumed frame across select! branches.
/// The caller pins one future per frame so unrelated writes cannot cancel
/// read_exact or extend the idle deadline.
pub(crate) async fn next_frame<R: AsyncRead + Unpin>(
    mut reader: R,
    max_frame_bytes: usize,
    idle: std::time::Duration,
) -> (R, Result<DistResult<Message>, tokio::time::error::Elapsed>) {
    let result = tokio::time::timeout(idle, read_message(&mut reader, max_frame_bytes)).await;
    (reader, result)
}

pub async fn read_message<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> DistResult<Message> {
    let mut len = [0u8; 4];
    reader
        .read_exact(&mut len)
        .await
        .map_err(|e| DistError::protocol(format!("frame length read failed: {}", e.kind())))?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > max_frame_bytes {
        return Err(DistError::protocol(format!(
            "frame length {len} outside 1..={max_frame_bytes}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| DistError::protocol(format!("frame body read failed: {}", e.kind())))?;
    let msg: Message = serde_json::from_slice(&buf)
        .map_err(|e| DistError::protocol(format!("invalid protocol JSON: {e}")))?;
    Ok(msg)
}

pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
    max_frame_bytes: usize,
) -> DistResult<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.is_empty() || bytes.len() > max_frame_bytes {
        return Err(DistError::protocol(format!(
            "outgoing frame {} exceeds bound {max_frame_bytes}",
            bytes.len()
        )));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    writer
        .write_all(&len)
        .await
        .map_err(|e| DistError::io(format!("frame length write failed: {}", e.kind())))?;
    writer
        .write_all(&bytes)
        .await
        .map_err(|e| DistError::io(format!("frame body write failed: {}", e.kind())))?;
    writer
        .flush()
        .await
        .map_err(|e| DistError::io(format!("frame flush failed: {}", e.kind())))?;
    Ok(())
}

pub fn validate_hello(hello: &Hello) -> DistResult<()> {
    if hello.protocol_version != PROTOCOL_VERSION {
        return Err(DistError::protocol(format!(
            "unsupported protocol version {}",
            hello.protocol_version
        )));
    }
    if hello.nonce.is_empty()
        || hello.nonce.len() > MAX_NONCE_LEN
        || !hello
            .nonce
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-')
    {
        return Err(DistError::protocol("hello nonce is invalid"));
    }
    if let Some(node_id) = &hello.node_id {
        if node_id.is_empty()
            || node_id.len() > crate::placement::MAX_NODE_ID_LEN
            || !node_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(DistError::protocol("hello node id is invalid"));
        }
    }
    if hello.client_version.is_empty() || hello.client_version.len() > 128 {
        return Err(DistError::protocol("hello client version is invalid"));
    }
    Ok(())
}

/// Bounded recent-nonce cache used to reject application-level hello replay.
pub struct NonceCache {
    seen: Mutex<HashMap<String, u64>>,
    ttl_seconds: u64,
}

impl NonceCache {
    pub fn new(ttl_seconds: u64) -> Self {
        Self {
            seen: Mutex::new(HashMap::new()),
            ttl_seconds: ttl_seconds.max(1),
        }
    }

    pub fn check(&self, nonce: &str, now_unix: u64) -> DistResult<()> {
        let mut seen = self
            .seen
            .lock()
            .map_err(|_| DistError::internal("nonce cache poisoned"))?;
        seen.retain(|_, at| now_unix.saturating_sub(*at) <= self.ttl_seconds);
        if seen.insert(nonce.to_string(), now_unix).is_some() {
            return Err(DistError::security("replayed protocol hello nonce"));
        }
        Ok(())
    }
}

pub fn new_nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(b"qrtd-nonce");
    hasher.update(nanos.to_be_bytes());
    hasher.update((std::process::id() as u64).to_be_bytes());
    hasher.update(n.to_be_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn new_lease_id() -> String {
    let nonce = new_nonce();
    format!("lease-{nonce}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonces_and_leases_are_unique_and_safe() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..1000 {
            assert!(seen.insert(new_nonce()));
        }
        let lease = new_lease_id();
        assert!(lease.starts_with("lease-"));
        assert!(lease.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn hello_nonce_replay_and_expiry_are_bounded() {
        let cache = NonceCache::new(5);
        cache.check("nonce-a", 100).unwrap();
        let replay = cache.check("nonce-a", 101).unwrap_err();
        assert_eq!(replay.kind, crate::error::DistErrorKind::Security);
        cache.check("nonce-b", 106).unwrap();
        cache.check("nonce-a", 107).unwrap();
    }

    #[test]
    fn hello_validation_is_fail_closed() {
        let mut hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            role: Role::Worker,
            node_id: Some("worker-0".to_string()),
            nonce: new_nonce(),
            pid: 1,
            client_version: "test".to_string(),
        };
        validate_hello(&hello).unwrap();
        hello.protocol_version = 99;
        assert!(validate_hello(&hello).is_err());
        hello.protocol_version = PROTOCOL_VERSION;
        hello.nonce = "not a nonce!".to_string();
        assert!(validate_hello(&hello).is_err());
        hello.nonce = new_nonce();
        hello.node_id = Some("../escape".to_string());
        assert!(validate_hello(&hello).is_err());
    }

    #[tokio::test]
    async fn outgoing_work_preserves_partial_header_and_body() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &Message::Health, 1024)
            .await
            .unwrap();
        let (mut tx, rx) = tokio::io::duplex(1024);
        let mut frame = Box::pin(next_frame(rx, 1024, std::time::Duration::from_secs(5)));
        for chunk in [&bytes[..2], &bytes[2..6]] {
            tx.write_all(chunk).await.unwrap();
            tokio::select! {
                biased;
                _ = &mut frame => panic!("incomplete frame resolved early"),
                _ = std::future::ready(()) => {}
            }
        }
        tx.write_all(&bytes[6..]).await.unwrap();
        write_message(&mut tx, &Message::Metrics, 1024)
            .await
            .unwrap();
        let (mut reader, result) = frame.await;
        assert_eq!(result.unwrap().unwrap(), Message::Health);
        assert_eq!(
            read_message(&mut reader, 1024).await.unwrap(),
            Message::Metrics
        );
    }

    #[tokio::test]
    async fn framing_roundtrip_and_oversize_rejection() {
        let message = Message::Health;
        let mut bytes = Vec::new();
        write_message(&mut bytes, &message, 1024).await.unwrap();
        let mut cursor = std::io::Cursor::new(bytes);
        let decoded = read_message(&mut cursor, 1024).await.unwrap();
        assert_eq!(decoded, message);

        let mut bad = Vec::new();
        bad.extend_from_slice(&(2048u32).to_be_bytes());
        bad.extend_from_slice(&[b'{'; 8]);
        let mut cursor = std::io::Cursor::new(bad);
        let err = read_message(&mut cursor, 1024).await.unwrap_err();
        assert_eq!(err.kind, crate::error::DistErrorKind::Protocol);
    }
}
