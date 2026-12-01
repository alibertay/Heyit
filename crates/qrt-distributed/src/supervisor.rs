//! Supervisor that spawns separate OS-process workers, detects exits and
//! restarts them with bounded exponential backoff. Each worker has an
//! independent state directory; the supervisor never executes jobs itself.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{DistError, DistResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorConfig {
    pub coordinator: String,
    #[serde(default)]
    pub binary: Option<PathBuf>,
    pub pki_dir: PathBuf,
    pub server_fingerprint: String,
    pub workers: usize,
    pub node_prefix: String,
    pub cpu_only: bool,
    pub require_gpu: bool,
    pub max_concurrent: usize,
    pub state_root: PathBuf,
    pub reconnect_ms: u64,
    pub max_reconnect_ms: u64,
    pub restart_backoff_ms: u64,
    pub max_restart_backoff_ms: u64,
    #[serde(default)]
    pub test_hang_after_assign_ms: Option<u64>,
    #[serde(default)]
    pub duplicate_result: bool,
}

impl SupervisorConfig {
    pub fn from_file(path: &Path) -> DistResult<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            DistError::config(format!("cannot read supervisor config: {}", e.kind()))
        })?;
        let config: Self = serde_json::from_str(&text)
            .map_err(|e| DistError::config(format!("invalid supervisor config: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> DistResult<()> {
        crate::tls::validate_connect_address(&self.coordinator)?;
        crate::tls::validate_fingerprint(&self.server_fingerprint)?;
        if self.workers == 0 || self.workers > 32 {
            return Err(DistError::config("workers must be in 1..=32"));
        }
        if self.node_prefix.is_empty()
            || self.node_prefix.len() > 48
            || !self
                .node_prefix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(DistError::config("node_prefix is invalid"));
        }
        if self.max_concurrent == 0 || self.max_concurrent > 64 {
            return Err(DistError::config("max_concurrent is outside 1..=64"));
        }
        if self.restart_backoff_ms < 10 || self.max_restart_backoff_ms < self.restart_backoff_ms {
            return Err(DistError::config("restart backoff bounds are invalid"));
        }
        if self.reconnect_ms < 20 || self.max_reconnect_ms < self.reconnect_ms {
            return Err(DistError::config("worker reconnect backoff is invalid"));
        }
        if (self.test_hang_after_assign_ms.is_some() || self.duplicate_result)
            && std::env::var("QRTD_TEST_FAULTS").as_deref() != Ok("1")
        {
            return Err(DistError::security(
                "supervisor fault-injection options require QRTD_TEST_FAULTS=1",
            ));
        }
        for index in 0..self.workers {
            for name in [format!("worker-{index}.pem"), format!("worker-{index}.key")] {
                if !self.pki_dir.join(name).is_file() {
                    return Err(DistError::config(format!(
                        "worker {index} certificate material is missing"
                    )));
                }
            }
        }
        if !self.pki_dir.join("ca.pem").is_file() {
            return Err(DistError::config("PKI directory is missing ca.pem"));
        }
        Ok(())
    }

    fn worker_binary(&self) -> DistResult<PathBuf> {
        if let Some(binary) = &self.binary {
            if !binary.is_file() {
                return Err(DistError::config("configured worker binary does not exist"));
            }
            return Ok(binary.clone());
        }
        std::env::current_exe().map_err(|e| {
            DistError::config(format!("cannot locate current executable: {}", e.kind()))
        })
    }
}

struct Slot {
    node_id: String,
    child: Option<Child>,
    restarts: u32,
    next_spawn: Instant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SupervisorStatus {
    at_unix: u64,
    supervisor_pid: u32,
    workers: Vec<WorkerStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerStatus {
    node_id: String,
    pid: Option<u32>,
    restarts: u32,
}

pub struct Supervisor;

impl Supervisor {
    pub async fn run(config: SupervisorConfig) -> DistResult<()> {
        config.validate()?;
        std::fs::create_dir_all(&config.state_root)?;
        let binary = config.worker_binary()?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut slots: Vec<Slot> = (0..config.workers)
            .map(|index| Slot {
                node_id: format!("{}-{}", config.node_prefix, index),
                child: None,
                restarts: 0,
                next_spawn: Instant::now(),
            })
            .collect();
        log_event(
            &config.state_root,
            "supervisor_started",
            &[
                ("pid", std::process::id().to_string()),
                ("workers", config.workers.to_string()),
            ],
        );
        let mut ticker = tokio::time::interval(Duration::from_millis(100));
        let mut status_at = Instant::now();
        loop {
            ticker.tick().await;
            if shutdown.load(Ordering::SeqCst) {
                break;
            }
            for slot in &mut slots {
                if let Some(child) = &mut slot.child {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            log_event(
                                &config.state_root,
                                "worker_exit",
                                &[
                                    ("node_id", slot.node_id.clone()),
                                    ("code", format!("{:?}", status.code())),
                                ],
                            );
                            slot.child = None;
                            slot.restarts = slot.restarts.saturating_add(1);
                            let backoff = config
                                .restart_backoff_ms
                                .saturating_mul(1u64 << slot.restarts.min(8))
                                .min(config.max_restart_backoff_ms);
                            slot.next_spawn = Instant::now() + Duration::from_millis(backoff);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            let _ = child.kill();
                            slot.child = None;
                            slot.restarts = slot.restarts.saturating_add(1);
                        }
                    }
                }
                if slot.child.is_none() && Instant::now() >= slot.next_spawn {
                    match spawn_worker(&config, &binary, slot) {
                        Ok(child) => {
                            log_event(
                                &config.state_root,
                                "worker_spawned",
                                &[
                                    ("node_id", slot.node_id.clone()),
                                    ("pid", child.id().to_string()),
                                    ("restart", slot.restarts.to_string()),
                                ],
                            );
                            slot.child = Some(child);
                        }
                        Err(error) => {
                            slot.restarts = slot.restarts.saturating_add(1);
                            let backoff = config
                                .restart_backoff_ms
                                .saturating_mul(1u64 << slot.restarts.min(8))
                                .min(config.max_restart_backoff_ms);
                            slot.next_spawn = Instant::now() + Duration::from_millis(backoff);
                            log_event(
                                &config.state_root,
                                "worker_spawn_failed",
                                &[
                                    ("node_id", slot.node_id.clone()),
                                    ("code", error.code.clone()),
                                ],
                            );
                        }
                    }
                }
            }
            if status_at.elapsed() >= Duration::from_secs(2) {
                status_at = Instant::now();
                write_status(&config.state_root, &slots);
            }
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    log_event(&config.state_root, "supervisor_stopping", &[("reason", "ctrl_c".to_string())]);
                    shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
        shutdown.store(true, Ordering::SeqCst);
        for slot in &mut slots {
            if let Some(child) = &mut slot.child {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        write_status(&config.state_root, &slots);
        log_event(
            &config.state_root,
            "supervisor_stopped",
            &[("pid", std::process::id().to_string())],
        );
        Ok(())
    }
}

fn spawn_worker(config: &SupervisorConfig, binary: &Path, slot: &mut Slot) -> DistResult<Child> {
    let index = slot
        .node_id
        .rsplit_once('-')
        .and_then(|(_, suffix)| suffix.parse::<usize>().ok())
        .unwrap_or(0);
    let cert = config.pki_dir.join(format!("worker-{index}.pem"));
    let key = config.pki_dir.join(format!("worker-{index}.key"));
    let ca = config.pki_dir.join("ca.pem");
    let state_dir = config.state_root.join(&slot.node_id);
    std::fs::create_dir_all(&state_dir)?;
    let log_file = state_dir.join("worker.log");
    let mut command = Command::new(binary);
    command
        .arg("worker")
        .arg("--coordinator")
        .arg(&config.coordinator)
        .arg("--node-id")
        .arg(&slot.node_id)
        .arg("--cert")
        .arg(&cert)
        .arg("--key")
        .arg(&key)
        .arg("--ca")
        .arg(&ca)
        .arg("--server-fingerprint")
        .arg(&config.server_fingerprint)
        .arg("--max-concurrent")
        .arg(config.max_concurrent.to_string())
        .arg("--state-dir")
        .arg(&state_dir)
        .arg("--reconnect-ms")
        .arg(config.reconnect_ms.to_string())
        .arg("--max-reconnect-ms")
        .arg(config.max_reconnect_ms.to_string())
        .arg("--log-file")
        .arg(&log_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if config.cpu_only {
        command.arg("--cpu-only");
    }
    if config.require_gpu {
        command.arg("--require-gpu");
    }
    if let Some(hang) = config.test_hang_after_assign_ms {
        let first_only = std::env::var("QRTD_TEST_HANG_FIRST_ONLY").as_deref() == Ok("1");
        if !first_only || index == 0 {
            command
                .arg("--test-hang-after-assign-ms")
                .arg(hang.to_string());
            command.env("QRTD_TEST_FAULTS", "1");
        }
    }
    if config.duplicate_result {
        command.arg("--duplicate-result");
        command.env("QRTD_TEST_FAULTS", "1");
    }
    command
        .spawn()
        .map_err(|e| DistError::io(format!("failed to spawn worker: {}", e.kind())))
}

fn write_status(state_root: &Path, slots: &[Slot]) {
    let status = SupervisorStatus {
        at_unix: crate::time_now(),
        supervisor_pid: std::process::id(),
        workers: slots
            .iter()
            .map(|slot| WorkerStatus {
                node_id: slot.node_id.clone(),
                pid: slot.child.as_ref().map(Child::id),
                restarts: slot.restarts,
            })
            .collect(),
    };
    let parent = state_root;
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    use std::io::Write;
    if let Ok(bytes) = serde_json::to_vec(&status) {
        if temp.write_all(&bytes).is_ok() {
            let _ = temp.as_file().sync_all();
            let _ = temp.persist(parent.join("supervisor.json"));
        }
    }
}

fn log_event(state_root: &Path, kind: &str, fields: &[(&str, String)]) {
    let path = state_root.join("supervisor.log");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_rejects_bad_worker_counts() {
        let config = SupervisorConfig {
            coordinator: "127.0.0.1:1".to_string(),
            binary: None,
            pki_dir: PathBuf::from("missing"),
            server_fingerprint: "a".repeat(64),
            workers: 0,
            node_prefix: "worker".to_string(),
            cpu_only: true,
            require_gpu: false,
            max_concurrent: 1,
            state_root: PathBuf::from("state"),
            reconnect_ms: 100,
            max_reconnect_ms: 1000,
            restart_backoff_ms: 100,
            max_restart_backoff_ms: 1000,
            test_hang_after_assign_ms: None,
            duplicate_result: false,
        };
        assert!(config.validate().is_err());
    }
}
