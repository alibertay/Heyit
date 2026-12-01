#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use qrt_distributed::certs::{generate_dev_pki, PkiSummary};
use qrt_distributed::client::{ClientConfig, DistributedClient};
use qrt_distributed::error::DistResult;
use qrt_distributed::protocol::{HealthReport, ResultReply};
use qrt_distributed::tls::TlsPaths;
use qrt_distributed::worker::WorkerConfig;

pub fn qrtd_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qrtd"))
}

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

pub fn unique_root(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "qrtd-test-{tag}-{}-{}-{}",
        std::process::id(),
        sequence,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&root).expect("create test root");
    root
}

pub struct ChildGuard {
    child: Option<Child>,
    pub name: String,
}

impl ChildGuard {
    pub fn spawn(name: impl Into<String>, command: &mut Command) -> Self {
        command
            .current_dir(workspace_root())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().expect("spawn child process");
        Self {
            child: Some(child),
            name: name.into(),
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn is_running(&mut self) -> bool {
        match &mut self.child {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone)]
pub struct TopologyOptions {
    pub workers: usize,
    pub cpu_only: bool,
    pub require_gpu: bool,
    pub hang_after_assign_ms: Option<u64>,
    pub duplicate_result: bool,
    pub lease_ttl_ms: u64,
    pub heartbeat_ms: u64,
    pub node_prefix: String,
}

impl Default for TopologyOptions {
    fn default() -> Self {
        Self {
            workers: 2,
            cpu_only: true,
            require_gpu: false,
            hang_after_assign_ms: None,
            duplicate_result: false,
            lease_ttl_ms: 1_200,
            heartbeat_ms: 200,
            node_prefix: "worker".to_string(),
        }
    }
}

pub struct Topology {
    pub root: PathBuf,
    pub pki: PkiSummary,
    pub coordinator: ChildGuard,
    pub supervisor: ChildGuard,
    pub port: u16,
    pub health_port: u16,
    pub supervisor_state: PathBuf,
    pub options: TopologyOptions,
    shutting_down: bool,
}

impl Topology {
    pub fn start(options: TopologyOptions) -> Self {
        let root = unique_root("topology");
        let pki = generate_dev_pki(&root.join("pki"), options.workers).expect("generate test PKI");
        let (coordinator, port, health_port) =
            start_coordinator(&root, &pki, &options, "127.0.0.1:0");
        let supervisor_state = root.join("workers");
        let supervisor = start_supervisor(&root, &pki, &options, port, &supervisor_state);
        Self {
            root,
            pki,
            coordinator,
            supervisor,
            port,
            health_port,
            supervisor_state,
            options,
            shutting_down: false,
        }
    }

    pub fn client_config(&self, node_id: &str) -> ClientConfig {
        let mut config = ClientConfig::new(
            format!("127.0.0.1:{}", self.port),
            TlsPaths {
                ca: self.pki.ca_cert.clone(),
                cert: self.pki.client.cert.clone(),
                key: self.pki.client.key.clone(),
            },
            self.pki.server_fingerprint.clone(),
        );
        config.node_id = node_id.to_string();
        config.timeout_ms = 15_000;
        config
    }

    pub async fn connect(&self) -> DistResult<DistributedClient> {
        DistributedClient::connect(&self.client_config("control-client")).await
    }

    pub async fn health(&self) -> DistResult<HealthReport> {
        let mut client = self.connect().await?;
        client.health().await
    }

    pub async fn wait_nodes(&self, minimum: usize, timeout: Duration) -> HealthReport {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(health) = self.health().await {
                if health.node_count >= minimum {
                    return health;
                }
            }
            if Instant::now() >= deadline {
                panic!(
                    "only reached fewer than {minimum} online nodes; last health={:?}",
                    self.health().await.ok()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn wait_terminal(&self, job_id: &str, timeout: Duration) -> ResultReply {
        let deadline = Instant::now() + timeout;
        let mut client = self.connect().await.expect("connect client");
        loop {
            match client.result(job_id).await {
                Ok(reply) if reply.state.is_terminal() => return reply,
                Ok(_) => {}
                Err(error) => {
                    eprintln!("poll error: {error}");
                }
            }
            if Instant::now() >= deadline {
                let status = client.status(job_id).await.ok();
                panic!("job {job_id} did not become terminal; status={status:?}");
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    pub async fn wait_outcome(
        &self,
        job_id: &str,
        timeout: Duration,
    ) -> qrt_core::ExecutionOutcome {
        let deadline = Instant::now() + timeout;
        let mut client = self.connect().await.expect("connect client");
        loop {
            if let Ok(reply) = client.result(job_id).await {
                if let Some(outcome) = reply.outcome {
                    return outcome;
                }
                if reply.state.is_terminal() {
                    panic!("job {job_id} terminal without outcome: {reply:?}");
                }
            }
            if Instant::now() >= deadline {
                panic!("job {job_id} produced no outcome in time");
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    pub fn http_get(&self, path: &str) -> String {
        http_get(self.health_port, path)
    }

    pub async fn kill_worker_by_pid(&self, pid: u32) {
        kill_pid(pid);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(health) = self.health().await {
                let replaced = health.nodes.iter().any(|node| node.pid != pid);
                let online = health.node_count >= self.options.workers;
                if replaced && online {
                    return;
                }
            }
            if Instant::now() >= deadline {
                panic!("worker pid {pid} did not restart in time");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn restart_coordinator(&mut self) {
        self.coordinator.stop();
        std::thread::sleep(Duration::from_millis(200));
        let (coordinator, port, health_port) = start_coordinator(
            &self.root,
            &self.pki,
            &self.options,
            &format!("127.0.0.1:{}", self.port),
        );
        assert_eq!(port, self.port, "coordinator port changed on restart");
        self.coordinator = coordinator;
        self.health_port = health_port;
    }

    pub fn health_blocking(&self) -> Option<HealthReport> {
        let response = try_http_get(self.health_port, "/healthz")?;
        let body = response.split("\r\n\r\n").nth(1)?;
        serde_json::from_str(body).ok()
    }

    pub fn job_events(&self, job_id: &str) -> Vec<qrt_distributed::store::DurableEvent> {
        let db = self.root.join("coordinator").join("coordinator.sqlite");
        let store = qrt_distributed::store::Store::open(
            &db,
            qrt_distributed::store::StoreConfig::default(),
        )
        .expect("open coordinator store for evidence");
        store.job_events(job_id).expect("read job events")
    }

    pub fn worker_logs(&self) -> Vec<String> {
        let mut logs = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.supervisor_state) {
            for entry in entries.flatten() {
                let path = entry.path().join("worker.log");
                if let Ok(text) = std::fs::read_to_string(path) {
                    logs.push(text);
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(self.supervisor_state.join("supervisor.log")) {
            logs.push(text);
        }
        if let Ok(text) = std::fs::read_to_string(self.root.join("coordinator.log")) {
            logs.push(text);
        }
        logs
    }

    pub fn shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        let health = self.health_blocking();
        self.supervisor.stop();
        if let Some(health) = health {
            for node in health.nodes {
                kill_pid(node.pid);
            }
        }
        self.coordinator.stop();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Drop for Topology {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn start_coordinator(
    root: &Path,
    pki: &PkiSummary,
    options: &TopologyOptions,
    bind: &str,
) -> (ChildGuard, u16, u16) {
    let port_file = root.join("coordinator.port");
    let health_file = root.join("health.port");
    let _ = std::fs::remove_file(&port_file);
    let _ = std::fs::remove_file(&health_file);
    let mut command = Command::new(qrtd_binary());
    command
        .arg("coordinator")
        .arg("--bind")
        .arg(bind)
        .arg("--state-dir")
        .arg(root.join("coordinator"))
        .arg("--cert")
        .arg(&pki.coordinator.cert)
        .arg("--key")
        .arg(&pki.coordinator.key)
        .arg("--ca")
        .arg(&pki.ca_cert)
        .arg("--trust")
        .arg(&pki.trust_file)
        .arg("--health-bind")
        .arg("127.0.0.1:0")
        .arg("--port-file")
        .arg(&port_file)
        .arg("--health-port-file")
        .arg(&health_file)
        .arg("--lease-ttl-ms")
        .arg(options.lease_ttl_ms.to_string())
        .arg("--heartbeat-ms")
        .arg(options.heartbeat_ms.to_string())
        .arg("--node-offline-ms")
        .arg((options.lease_ttl_ms * 2).to_string())
        .arg("--placement-timeout-ms")
        .arg("3000")
        .arg("--log-file")
        .arg(root.join("coordinator.log"));
    if options.hang_after_assign_ms.is_some() || options.duplicate_result {
        command.env("QRTD_TEST_FAULTS", "1");
    }
    let guard = ChildGuard::spawn("coordinator", &mut command);
    let port = read_port_file(&port_file, Duration::from_secs(20));
    let health_port = read_port_file(&health_file, Duration::from_secs(20));
    (guard, port, health_port)
}

pub fn start_supervisor(
    root: &Path,
    pki: &PkiSummary,
    options: &TopologyOptions,
    port: u16,
    state_root: &Path,
) -> ChildGuard {
    let mut command = Command::new(qrtd_binary());
    command
        .arg("supervisor")
        .arg("--coordinator")
        .arg(format!("127.0.0.1:{port}"))
        .arg("--pki-dir")
        .arg(&pki.directory)
        .arg("--server-fingerprint")
        .arg(&pki.server_fingerprint)
        .arg("--workers")
        .arg(options.workers.to_string())
        .arg("--node-prefix")
        .arg(&options.node_prefix)
        .arg("--max-concurrent")
        .arg("1")
        .arg("--state-root")
        .arg(state_root)
        .arg("--reconnect-ms")
        .arg("50")
        .arg("--max-reconnect-ms")
        .arg("500")
        .arg("--restart-backoff-ms")
        .arg("50")
        .arg("--max-restart-backoff-ms")
        .arg("1000");
    if options.cpu_only {
        command.arg("--cpu-only");
    }
    if options.require_gpu {
        command.arg("--require-gpu");
    }
    if let Some(hang) = options.hang_after_assign_ms {
        command
            .arg("--test-hang-after-assign-ms")
            .arg(hang.to_string());
        command.env("QRTD_TEST_FAULTS", "1");
        // Keep the late-result/fencing scenario deterministic under heavy
        // parallel workspace load: only the first worker hangs, so a second
        // worker can complete the requeued attempt.
        command.env("QRTD_TEST_HANG_FIRST_ONLY", "1");
    }
    if options.duplicate_result {
        command.arg("--duplicate-result");
        command.env("QRTD_TEST_FAULTS", "1");
    }
    let _ = root;
    ChildGuard::spawn("supervisor", &mut command)
}

fn read_port_file(path: &Path, timeout: Duration) -> u16 {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(port) = text.trim().parse::<u16>() {
                return port;
            }
        }
        if Instant::now() >= deadline {
            panic!("port file {} was not written", path.display());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn http_get(port: u16, path: &str) -> String {
    try_http_get(port, path).expect("health request")
}

pub fn try_http_get(port: u16, path: &str) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    Some(response)
}

pub fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}

pub fn gpu_is_available() -> bool {
    let probe_dir = unique_root("gpu-probe");
    let previous = std::env::current_dir().ok();
    let _ = std::env::set_current_dir(workspace_root());
    let config = WorkerConfig {
        coordinator: "127.0.0.1:1".to_string(),
        node_id: "gpu-probe".to_string(),
        tls: TlsPaths {
            ca: PathBuf::from("unused"),
            cert: PathBuf::from("unused"),
            key: PathBuf::from("unused"),
        },
        server_fingerprint: "a".repeat(64),
        cpu_only: false,
        require_gpu: true,
        max_concurrent: 1,
        state_dir: probe_dir.clone(),
        reconnect_ms: 100,
        max_reconnect_ms: 1000,
        test_hang_after_assign_ms: None,
        duplicate_result: false,
        log_file: None,
    };
    let available = qrt_distributed::worker::local_capability_snapshot(&config).is_ok();
    if let Some(previous) = previous {
        let _ = std::env::set_current_dir(previous);
    }
    let _ = std::fs::remove_dir_all(probe_dir);
    available
}

pub fn bell_circuit() -> qrt_core::Circuit {
    let mut circuit = qrt_core::Circuit::new(2, 2);
    circuit.add_gate(qrt_core::Gate::H, &[0]).unwrap();
    circuit.add_gate(qrt_core::Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

pub fn bell_payload(seed: u64, shots: u64) -> qrt_distributed::job::JobPayload {
    use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionRequest};
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.seed = Some(seed);
    request.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    qrt_distributed::job::JobPayload::new(
        bell_circuit(),
        request,
        qrt_distributed::placement::PlacementPolicy::default(),
    )
    .unwrap()
}

pub fn heavy_circuit(qubits: usize, rounds: usize) -> qrt_core::Circuit {
    let mut circuit = qrt_core::Circuit::new(qubits, qubits);
    circuit.add_gate(qrt_core::Gate::H, &[0]).unwrap();
    for round in 0..rounds {
        let q = round % qubits;
        circuit.add_gate(qrt_core::Gate::H, &[q]).unwrap();
        circuit
            .add_gate(qrt_core::Gate::Cx, &[q, (q + 1) % qubits])
            .unwrap();
        circuit.add_gate(qrt_core::Gate::T, &[q]).unwrap();
    }
    circuit.measure_all().unwrap();
    circuit
}

pub fn heavy_payload(
    seed: u64,
    qubits: usize,
    rounds: usize,
    shots: u64,
) -> qrt_distributed::job::JobPayload {
    use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionRequest};
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.seed = Some(seed);
    request.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    qrt_distributed::job::JobPayload::new(
        heavy_circuit(qubits, rounds),
        request,
        qrt_distributed::placement::PlacementPolicy::default(),
    )
    .unwrap()
}

pub fn statevector_payload(seed: u64, qubits: usize) -> qrt_distributed::job::JobPayload {
    use qrt_engine::request::{DesiredResult, ExecutionRequest};
    let mut circuit = qrt_core::Circuit::new(qubits, 0);
    for q in 0..qubits {
        circuit.add_gate(qrt_core::Gate::H, &[q]).unwrap();
    }
    for q in 0..qubits.saturating_sub(1) {
        circuit.add_gate(qrt_core::Gate::Cx, &[q, q + 1]).unwrap();
    }
    let mut request = ExecutionRequest::new(DesiredResult::StateVector);
    request.seed = Some(seed);
    qrt_distributed::job::JobPayload::new(
        circuit,
        request,
        qrt_distributed::placement::PlacementPolicy::default(),
    )
    .unwrap()
}
