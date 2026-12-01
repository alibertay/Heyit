use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde_json::json;

use qrt_core::Limits;
use qrt_distributed::certs::generate_dev_pki;
use qrt_distributed::client::{ClientConfig, DistributedClient};
use qrt_distributed::coordinator::{Coordinator, CoordinatorConfig};
use qrt_distributed::error::{DistError, DistErrorKind, DistResult};
use qrt_distributed::job::JobPayload;
use qrt_distributed::placement::PlacementPolicy;
use qrt_distributed::store::{Store, StoreConfig};
use qrt_distributed::supervisor::{Supervisor, SupervisorConfig};
use qrt_distributed::tls::TlsPaths;
use qrt_distributed::worker::{Worker, WorkerConfig};
use qrt_engine::request::{
    BackendSelection, DesiredResult, ExecutionModePolicy, ExecutionPolicy, ExecutionRequest,
};

#[derive(Debug, Parser)]
#[command(
    name = "qrtd",
    version,
    about = "QRT distributed coordinator, worker and supervisor"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the mTLS coordinator with a durable queue and health endpoints
    Coordinator(CoordinatorArgs),
    /// Run a separate worker process
    Worker(WorkerArgs),
    /// Supervise one or more worker processes with restart backoff
    Supervisor(SupervisorArgs),
    /// Generate a local development PKI (never commit these keys)
    Certgen(CertgenArgs),
    /// Submit a QASM circuit over mTLS and wait for a result
    Submit(SubmitArgs),
    /// Query a durable job
    Status(ClientJobArgs),
    /// Fetch a terminal job result
    Result(ClientJobArgs),
    /// Request job cancellation
    Cancel(ClientJobArgs),
    /// Query health over the mTLS control channel
    Health(ClientArgs),
    /// Query metrics over the mTLS control channel
    Metrics(ClientArgs),
    /// Create a consistent coordinator database snapshot
    Backup(BackupArgs),
    /// Restore a coordinator database snapshot (offline)
    Restore(RestoreArgs),
    /// Verify a coordinator database snapshot
    VerifyBackup(VerifyArgs),
}

fn tls_paths(
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    ca: Option<PathBuf>,
) -> DistResult<TlsPaths> {
    Ok(TlsPaths {
        cert: cert.ok_or_else(|| DistError::config("--cert is required"))?,
        key: key.ok_or_else(|| DistError::config("--key is required"))?,
        ca: ca.ok_or_else(|| DistError::config("--ca is required"))?,
    })
}

#[derive(Debug, Args)]
struct CoordinatorArgs {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1:0")]
    bind: String,
    #[arg(long)]
    health_bind: Option<String>,
    #[arg(long)]
    port_file: Option<PathBuf>,
    #[arg(long)]
    health_port_file: Option<PathBuf>,
    #[arg(long)]
    state_dir: Option<PathBuf>,
    #[arg(long)]
    cert: Option<PathBuf>,
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long)]
    ca: Option<PathBuf>,
    #[arg(long)]
    trust: Option<PathBuf>,
    #[arg(long, default_value_t = 2_000)]
    lease_ttl_ms: u64,
    #[arg(long, default_value_t = 250)]
    heartbeat_ms: u64,
    #[arg(long, default_value_t = 6_000)]
    node_offline_ms: u64,
    #[arg(long, default_value_t = 25)]
    dispatch_interval_ms: u64,
    #[arg(long, default_value_t = 60_000)]
    placement_timeout_ms: u64,
    #[arg(long, default_value_t = 3)]
    max_attempts: u32,
    #[arg(long, default_value_t = 1024)]
    max_queue: usize,
    #[arg(long, default_value_t = 4096)]
    max_reserved_memory_mb: u64,
    #[arg(long, default_value_t = 4 * 1024 * 1024)]
    max_payload_bytes: usize,
    #[arg(long, default_value_t = 16 * 1024 * 1024)]
    max_frame_bytes: usize,
    #[arg(long, default_value_t = 1)]
    node_concurrency: usize,
    #[arg(long)]
    log_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct WorkerArgs {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1:9000")]
    coordinator: String,
    #[arg(long, default_value = "worker-0")]
    node_id: String,
    #[arg(long)]
    cert: Option<PathBuf>,
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long)]
    ca: Option<PathBuf>,
    #[arg(long)]
    server_fingerprint: Option<String>,
    #[arg(long, default_value_t = false)]
    cpu_only: bool,
    #[arg(long, default_value_t = false)]
    require_gpu: bool,
    #[arg(long, default_value_t = 1)]
    max_concurrent: usize,
    #[arg(long)]
    state_dir: Option<PathBuf>,
    #[arg(long, default_value_t = 100)]
    reconnect_ms: u64,
    #[arg(long, default_value_t = 2_000)]
    max_reconnect_ms: u64,
    #[arg(long)]
    test_hang_after_assign_ms: Option<u64>,
    #[arg(long, default_value_t = false)]
    duplicate_result: bool,
    #[arg(long)]
    log_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct SupervisorArgs {
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1:9000")]
    coordinator: String,
    #[arg(long)]
    pki_dir: Option<PathBuf>,
    #[arg(long)]
    server_fingerprint: Option<String>,
    #[arg(long, default_value_t = 2)]
    workers: usize,
    #[arg(long, default_value = "worker")]
    node_prefix: String,
    #[arg(long, default_value_t = false)]
    cpu_only: bool,
    #[arg(long, default_value_t = false)]
    require_gpu: bool,
    #[arg(long, default_value_t = 1)]
    max_concurrent: usize,
    #[arg(long)]
    state_root: Option<PathBuf>,
    #[arg(long, default_value_t = 100)]
    reconnect_ms: u64,
    #[arg(long, default_value_t = 2_000)]
    max_reconnect_ms: u64,
    #[arg(long, default_value_t = 100)]
    restart_backoff_ms: u64,
    #[arg(long, default_value_t = 5_000)]
    max_restart_backoff_ms: u64,
    #[arg(long)]
    test_hang_after_assign_ms: Option<u64>,
    #[arg(long, default_value_t = false)]
    duplicate_result: bool,
    #[arg(long)]
    binary: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct CertgenArgs {
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value_t = 2)]
    workers: usize,
}

#[derive(Debug, Args, Clone)]
struct ClientArgs {
    #[arg(long, default_value = "127.0.0.1:9000")]
    coordinator: String,
    #[arg(long)]
    cert: Option<PathBuf>,
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long)]
    ca: Option<PathBuf>,
    #[arg(long)]
    server_fingerprint: Option<String>,
    #[arg(long, default_value = "control-client")]
    node_id: String,
    #[arg(long, default_value_t = 10_000)]
    timeout_ms: u64,
}

#[derive(Debug, Args)]
struct ClientJobArgs {
    job_id: String,
    #[command(flatten)]
    client: ClientArgs,
}

#[derive(Debug, Args)]
struct SubmitArgs {
    /// QASM file path, '-' for stdin, or inline source containing OPENQASM
    qasm: String,
    #[arg(long, default_value_t = 200)]
    shots: u64,
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long, default_value = "auto")]
    backend: String,
    #[arg(long, default_value_t = false)]
    require_gpu: bool,
    #[arg(long = "node")]
    node_allowlist: Vec<String>,
    #[arg(long)]
    max_transfer_bytes: Option<u64>,
    #[arg(long, default_value_t = 30_000)]
    wait_ms: u64,
    #[command(flatten)]
    client: ClientArgs,
}

#[derive(Debug, Args)]
struct BackupArgs {
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Debug, Args)]
struct RestoreArgs {
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long)]
    from: PathBuf,
    #[arg(long, default_value_t = false)]
    force: bool,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    #[arg(long)]
    from: PathBuf,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => {}
        Err(error) => {
            let payload = json!({
                "ok": false,
                "error": {
                    "kind": format!("{:?}", error.kind),
                    "code": error.code,
                    "message": error.message,
                    "details": error.details,
                }
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).unwrap_or_default()
            );
            std::process::exit(exit_code(error.kind));
        }
    }
}

async fn run(cli: Cli) -> DistResult<()> {
    match cli.command {
        Commands::Coordinator(args) => {
            let config = coordinator_config(args)?;
            Coordinator::run(config).await
        }
        Commands::Worker(args) => {
            let config = worker_config(args)?;
            Worker::run(config).await
        }
        Commands::Supervisor(args) => {
            let config = supervisor_config(args)?;
            Supervisor::run(config).await
        }
        Commands::Certgen(args) => {
            let summary = generate_dev_pki(&args.out, args.workers)?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
            Ok(())
        }
        Commands::Submit(args) => submit(args).await,
        Commands::Status(args) => {
            let mut client = connect(&args.client).await?;
            let reply = client.status(&args.job_id).await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        Commands::Result(args) => {
            let mut client = connect(&args.client).await?;
            let reply = client.result(&args.job_id).await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        Commands::Cancel(args) => {
            let mut client = connect(&args.client).await?;
            let reply = client.cancel(&args.job_id).await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        Commands::Health(args) => {
            let mut client = connect(&args).await?;
            let reply = client.health().await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        Commands::Metrics(args) => {
            let mut client = connect(&args).await?;
            let reply = client.metrics().await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            Ok(())
        }
        Commands::Backup(args) => {
            let db = args.state_dir.join("coordinator.sqlite");
            if !db.is_file() {
                return Err(DistError::config("coordinator database does not exist"));
            }
            let store = Store::open(&db, StoreConfig::default())?;
            store.backup_to(&args.out)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "backup": args.out,
                    "database": db,
                }))?
            );
            Ok(())
        }
        Commands::Restore(args) => {
            let target = args.state_dir.join("coordinator.sqlite");
            if target.exists() && !args.force {
                return Err(DistError::config(
                    "restore target exists; stop the coordinator and pass --force to replace it",
                ));
            }
            Store::restore_from(&args.from, &target, StoreConfig::default())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "restored": target,
                    "backup": args.from,
                }))?
            );
            Ok(())
        }
        Commands::VerifyBackup(args) => {
            Store::verify_backup(&args.from)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "backup": args.from,
                    "integrity": "ok",
                }))?
            );
            Ok(())
        }
    }
}

fn coordinator_config(args: CoordinatorArgs) -> DistResult<CoordinatorConfig> {
    if let Some(path) = args.config {
        return CoordinatorConfig::from_file(&path);
    }
    let state_dir = args
        .state_dir
        .ok_or_else(|| DistError::config("--state-dir is required without --config"))?;
    let tls = tls_paths(args.cert, args.key, args.ca)?;
    let trust = args
        .trust
        .ok_or_else(|| DistError::config("--trust is required without --config"))?;
    let config = CoordinatorConfig {
        bind: args.bind,
        health_bind: args.health_bind,
        port_file: args.port_file,
        health_port_file: args.health_port_file,
        state_dir,
        tls,
        trust_file: trust,
        lease_ttl_ms: args.lease_ttl_ms,
        heartbeat_ms: args.heartbeat_ms,
        node_offline_ms: args.node_offline_ms,
        dispatch_interval_ms: args.dispatch_interval_ms,
        placement_timeout_ms: args.placement_timeout_ms,
        max_attempts: args.max_attempts,
        max_queue: args.max_queue,
        max_reserved_memory_bytes: args.max_reserved_memory_mb.saturating_mul(1024 * 1024),
        max_payload_bytes: args.max_payload_bytes,
        max_frame_bytes: args.max_frame_bytes,
        node_concurrency: args.node_concurrency,
        log_file: args.log_file,
    };
    config.validate()?;
    Ok(config)
}

fn worker_config(args: WorkerArgs) -> DistResult<WorkerConfig> {
    if let Some(path) = args.config {
        return WorkerConfig::from_file(&path);
    }
    let tls = tls_paths(args.cert, args.key, args.ca)?;
    let server_fingerprint = args
        .server_fingerprint
        .ok_or_else(|| DistError::config("--server-fingerprint is required without --config"))?;
    let state_dir = args
        .state_dir
        .ok_or_else(|| DistError::config("--state-dir is required without --config"))?;
    let config = WorkerConfig {
        coordinator: args.coordinator,
        node_id: args.node_id,
        tls,
        server_fingerprint,
        cpu_only: args.cpu_only,
        require_gpu: args.require_gpu,
        max_concurrent: args.max_concurrent,
        state_dir,
        reconnect_ms: args.reconnect_ms,
        max_reconnect_ms: args.max_reconnect_ms,
        test_hang_after_assign_ms: args.test_hang_after_assign_ms,
        duplicate_result: args.duplicate_result,
        log_file: args.log_file,
    };
    config.validate()?;
    Ok(config)
}

fn supervisor_config(args: SupervisorArgs) -> DistResult<SupervisorConfig> {
    if let Some(path) = args.config {
        return SupervisorConfig::from_file(&path);
    }
    let pki_dir = args
        .pki_dir
        .ok_or_else(|| DistError::config("--pki-dir is required without --config"))?;
    let server_fingerprint = args
        .server_fingerprint
        .ok_or_else(|| DistError::config("--server-fingerprint is required without --config"))?;
    let state_root = args
        .state_root
        .ok_or_else(|| DistError::config("--state-root is required without --config"))?;
    let config = SupervisorConfig {
        coordinator: args.coordinator,
        binary: args.binary,
        pki_dir,
        server_fingerprint,
        workers: args.workers,
        node_prefix: args.node_prefix,
        cpu_only: args.cpu_only,
        require_gpu: args.require_gpu,
        max_concurrent: args.max_concurrent,
        state_root,
        reconnect_ms: args.reconnect_ms,
        max_reconnect_ms: args.max_reconnect_ms,
        restart_backoff_ms: args.restart_backoff_ms,
        max_restart_backoff_ms: args.max_restart_backoff_ms,
        test_hang_after_assign_ms: args.test_hang_after_assign_ms,
        duplicate_result: args.duplicate_result,
    };
    config.validate()?;
    Ok(config)
}

async fn connect(args: &ClientArgs) -> DistResult<DistributedClient> {
    let tls = tls_paths(args.cert.clone(), args.key.clone(), args.ca.clone())?;
    let server_fingerprint = args
        .server_fingerprint
        .clone()
        .ok_or_else(|| DistError::config("--server-fingerprint is required"))?;
    let mut config = ClientConfig::new(args.coordinator.clone(), tls, server_fingerprint);
    config.node_id = args.node_id.clone();
    config.timeout_ms = args.timeout_ms;
    DistributedClient::connect(&config).await
}

async fn submit(args: SubmitArgs) -> DistResult<()> {
    let source = read_source(&args.qasm)?;
    let limits = Limits::default();
    let mut circuit = qrt_core::qasm::parse_qasm_with_limits(&source, &limits)?;
    if !circuit.has_measurements() {
        circuit.measure_all()?;
    }
    let policy = ExecutionPolicy {
        mode: ExecutionModePolicy::Simulation,
        backend_allowlist: Vec::new(),
        max_wall_seconds: None,
        max_memory_bytes: None,
        max_shots: None,
        max_provider_cost_microusd: Some(0),
        allow_approximation: false,
        objective: qrt_engine::request::PlanObjective::MinTime,
        ..ExecutionPolicy::default()
    };
    let backend = if args.backend == "auto" {
        BackendSelection::Auto
    } else {
        BackendSelection::Id {
            id: args.backend.clone(),
        }
    };
    let request = ExecutionRequest {
        policy,
        desired: DesiredResult::Counts { shots: args.shots },
        seed: args.seed,
        backend,
        bindings: Default::default(),
        backend_options: Default::default(),
        graph: Default::default(),
        note: None,
    };
    let placement = PlacementPolicy {
        require_gpu: args.require_gpu,
        backend: if args.backend == "auto" {
            None
        } else {
            Some(args.backend.clone())
        },
        node_allowlist: args.node_allowlist,
        max_transfer_bytes: args.max_transfer_bytes,
    };
    let payload = JobPayload::new(circuit, request, placement)?;
    let mut client = connect(&args.client).await?;
    let ack = client.submit(&payload).await?;
    let outcome = client
        .wait_outcome(&ack.job_id, Duration::from_millis(args.wait_ms.max(1)))
        .await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "job_id": ack.job_id,
            "duplicate": ack.duplicate,
            "state": ack.state,
            "outcome": outcome,
        }))?
    );
    Ok(())
}

fn read_source(source: &str) -> DistResult<String> {
    if source == "-" {
        use std::io::Read;
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| DistError::io(format!("stdin read failed: {}", e.kind())))?;
        return Ok(text);
    }
    let path = Path::new(source);
    if path.is_file() {
        std::fs::read_to_string(path)
            .map_err(|e| DistError::io(format!("QASM read failed: {}", e.kind())))
    } else {
        Ok(source.to_string())
    }
}

fn exit_code(kind: DistErrorKind) -> i32 {
    match kind {
        DistErrorKind::Config | DistErrorKind::Protocol => 2,
        DistErrorKind::Tls | DistErrorKind::Security => 11,
        DistErrorKind::Storage | DistErrorKind::Corruption => 9,
        DistErrorKind::Lease | DistErrorKind::Fenced => 7,
        DistErrorKind::Unavailable | DistErrorKind::Capability => 8,
        DistErrorKind::Budget => 4,
        DistErrorKind::Cancelled => 6,
        DistErrorKind::Timeout => 5,
        DistErrorKind::Io => 10,
        DistErrorKind::Internal => 1,
    }
}
