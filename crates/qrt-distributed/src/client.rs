//! Bounded mTLS control client for tests, CLI and deployment tooling.

use std::time::Duration;

use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use qrt_core::ExecutionOutcome;

use crate::error::{DistError, DistResult};
use crate::job::{JobPayload, SubmitOutcome};
use crate::protocol::{
    new_nonce, read_message, validate_hello, write_message, CancelAck, HealthReport, Hello,
    HelloAck, JobIdRequest, Message, MetricsReport, ResultReply, Role, ShutdownNotice, StatusReply,
    PROTOCOL_VERSION,
};
use crate::tls::{ClientTls, TlsPaths};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub address: String,
    pub tls: TlsPaths,
    pub server_fingerprint: String,
    pub node_id: String,
    pub timeout_ms: u64,
    pub max_frame_bytes: usize,
}

impl ClientConfig {
    pub fn new(
        address: impl Into<String>,
        tls: TlsPaths,
        server_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            address: address.into(),
            tls,
            server_fingerprint: server_fingerprint.into(),
            node_id: "control-client".to_string(),
            timeout_ms: 10_000,
            max_frame_bytes: crate::protocol::MAX_FRAME_BYTES,
        }
    }
}

pub struct DistributedClient {
    stream: TlsStream<TcpStream>,
    hello_ack: HelloAck,
    node_id: String,
    timeout: Duration,
    max_frame_bytes: usize,
}

impl std::fmt::Debug for DistributedClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DistributedClient")
            .field("node_id", &self.node_id)
            .field("coordinator_epoch", &self.hello_ack.coordinator_epoch)
            .finish_non_exhaustive()
    }
}

impl DistributedClient {
    pub async fn connect(config: &ClientConfig) -> DistResult<Self> {
        let tls = ClientTls::load(&config.tls, &config.server_fingerprint)?;
        let timeout = Duration::from_millis(config.timeout_ms.max(1));
        let stream = tokio::time::timeout(timeout, tls.connect(&config.address))
            .await
            .map_err(|_| DistError::timeout("TLS connect timed out"))??;
        let mut client = Self {
            stream,
            hello_ack: HelloAck {
                protocol_version: 0,
                coordinator_epoch: 0,
                server_time_unix: 0,
                heartbeat_interval_ms: 0,
                lease_ttl_ms: 0,
            },
            node_id: config.node_id.clone(),
            timeout,
            max_frame_bytes: config.max_frame_bytes,
        };
        let hello = Message::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            role: Role::Client,
            node_id: Some(config.node_id.clone()),
            nonce: new_nonce(),
            pid: std::process::id(),
            client_version: qrt_core::RUNTIME_VERSION.to_string(),
        });
        client.send(&hello).await?;
        let reply = client.recv().await?;
        match reply {
            Message::HelloAck(ack) => {
                if ack.protocol_version != PROTOCOL_VERSION {
                    return Err(DistError::protocol(
                        "coordinator speaks an unsupported protocol version",
                    ));
                }
                client.hello_ack = ack;
                Ok(client)
            }
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected hello reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn hello_ack(&self) -> &HelloAck {
        &self.hello_ack
    }

    pub async fn submit(&mut self, payload: &JobPayload) -> DistResult<SubmitOutcome> {
        self.send(&Message::Submit(payload.clone())).await?;
        match self.recv().await? {
            Message::SubmitAck(outcome) => Ok(outcome),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected submit reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn status(&mut self, job_id: &str) -> DistResult<StatusReply> {
        self.send(&Message::Status(JobIdRequest {
            job_id: job_id.to_string(),
        }))
        .await?;
        match self.recv().await? {
            Message::StatusReply(reply) => Ok(reply),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected status reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn result(&mut self, job_id: &str) -> DistResult<ResultReply> {
        self.send(&Message::FetchResult(JobIdRequest {
            job_id: job_id.to_string(),
        }))
        .await?;
        match self.recv().await? {
            Message::ResultReply(reply) => Ok(reply),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected result reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn cancel(&mut self, job_id: &str) -> DistResult<CancelAck> {
        self.send(&Message::Cancel(JobIdRequest {
            job_id: job_id.to_string(),
        }))
        .await?;
        match self.recv().await? {
            Message::CancelAck(reply) => Ok(reply),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected cancel reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn health(&mut self) -> DistResult<HealthReport> {
        self.send(&Message::Health).await?;
        match self.recv().await? {
            Message::HealthReply(report) => Ok(*report),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected health reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn metrics(&mut self) -> DistResult<MetricsReport> {
        self.send(&Message::Metrics).await?;
        match self.recv().await? {
            Message::MetricsReply(report) => Ok(report),
            Message::Error(err) => Err(err.error),
            other => Err(DistError::protocol(format!(
                "unexpected metrics reply {}",
                other.kind()
            ))),
        }
    }

    pub async fn close(mut self) -> DistResult<()> {
        let _ = self
            .send(&Message::Shutdown(ShutdownNotice {
                reason: "client closed".to_string(),
            }))
            .await;
        Ok(())
    }

    pub async fn fetch_outcome(&mut self, job_id: &str) -> DistResult<Option<ExecutionOutcome>> {
        let reply = self.result(job_id).await?;
        Ok(reply.outcome)
    }

    pub async fn wait_outcome(
        &mut self,
        job_id: &str,
        timeout: Duration,
    ) -> DistResult<ExecutionOutcome> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let reply = self.result(job_id).await?;
            if let Some(outcome) = reply.outcome {
                return Ok(outcome);
            }
            if reply.state.is_terminal() {
                return Err(DistError::unavailable(format!(
                    "job {job_id} reached terminal state {} without a result",
                    reply.state.as_str()
                )));
            }
            if std::time::Instant::now() >= deadline {
                return Err(DistError::timeout(format!(
                    "job {job_id} produced no result before the deadline"
                )));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn send(&mut self, message: &Message) -> DistResult<()> {
        tokio::time::timeout(
            self.timeout,
            write_message(&mut self.stream, message, self.max_frame_bytes),
        )
        .await
        .map_err(|_| DistError::timeout("protocol write timed out"))?
    }

    async fn recv(&mut self) -> DistResult<Message> {
        tokio::time::timeout(
            self.timeout,
            read_message(&mut self.stream, self.max_frame_bytes),
        )
        .await
        .map_err(|_| DistError::timeout("protocol read timed out"))?
    }
}

/// Validate a hello payload before a caller uses it.
pub fn validate_worker_hello(hello: &Hello) -> DistResult<()> {
    validate_hello(hello)?;
    if hello.role != Role::Worker {
        return Err(DistError::protocol("expected a worker hello"));
    }
    Ok(())
}
