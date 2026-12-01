mod auth;
mod bench;
mod features;
mod qir;
mod server;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};

use qrt_core::{Circuit, ExecutionResult, Limits, PauliSum, Result, RuntimeError};
use qrt_engine::executor::{JobService, ServiceConfig};
use qrt_engine::providers::{self, ProviderAuthorization, ProviderRunOptions};
use qrt_engine::request::{
    AllocationPolicy, BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy,
    ExecutionPolicy, ExecutionRequest, ExecutionScope, ObjectiveWeights, PlanObjective,
    POLICY_SCHEMA_VERSION,
};
use qrt_engine::QrtRuntime;

#[derive(Debug, Parser)]
#[command(
    name = "qrt",
    version,
    about = "Heyit - Smart Quantum Runtime: unified local, cloud and hardware execution with intelligent routing",
    disable_help_subcommand = true
)]
struct Cli {
    #[arg(long, global = true, help = "Emit a stable JSON envelope")]
    json: bool,
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help = "Durable job store path"
    )]
    store: Option<PathBuf>,
    #[arg(long, global = true, help = "Do not use a durable job store")]
    no_store: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Capability and environment diagnostics; never prints secrets
    Doctor,
    /// Stable API/runtime/IR version information
    Version,
    /// Canonical feature discovery shared by CLI, SDK and HTTP
    Features,
    /// List discovered backends and optional capabilities
    Backends {
        #[command(subcommand)]
        command: BackendsCommand,
    },
    /// Parse, validate and analyze a QASM program
    Analyze(QasmCommand),
    /// Produce a pure execution plan without submitting work
    Plan(PlanCommand),
    /// Execute a QASM program and return a typed result
    Run(RunCommand),
    /// Estimate a Pauli observable expectation
    Estimate(EstimateCommand),
    /// Inspect or cancel durable jobs
    Jobs {
        #[command(subcommand)]
        command: JobsCommand,
    },
    /// Quantum Execution Analysis for a durable job
    Qea(QeaArgs),
    /// Replay frozen QEA evidence or inspect a serialized local model state
    Router {
        #[command(subcommand)]
        command: RouterCommand,
    },
    /// Inspect or replay a serialized local learning state
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Run the local benchmark suite and write a JSON report
    Benchmark {
        #[arg(long, default_value = "quick")]
        suite: String,
        #[arg(long, default_value = "artifacts/benchmarks/quick.json")]
        output: PathBuf,
    },
    /// Provider discovery, planning, offline execution and gated submission
    Provider {
        #[command(subcommand)]
        command: ProviderCommand,
    },
    /// Start the local HTTP service (loopback single-user by default)
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: String,
        #[arg(long, default_value_t = 2)]
        workers: usize,
        #[arg(long, default_value_t = 64)]
        queue_capacity: usize,
        #[arg(long, default_value_t = 512)]
        max_memory_mb: u64,
        #[arg(
            long,
            help = "Allow non-loopback binding only together with explicit TLS and auth configuration"
        )]
        allow_remote: bool,
        #[arg(long, value_name = "PATH", help = "PEM server certificate chain")]
        tls_cert: Option<PathBuf>,
        #[arg(long, value_name = "PATH", help = "PEM server private key")]
        tls_key: Option<PathBuf>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Versioned multi-user auth config; requires TLS"
        )]
        auth_config: Option<PathBuf>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Directory for tenant ownership sidecar state"
        )]
        state_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 32, help = "Maximum concurrent connections")]
        max_connections: usize,
        #[arg(
            long,
            default_value_t = 10,
            help = "Per-connection I/O timeout seconds"
        )]
        io_timeout_seconds: u64,
    },
    /// Internal oracle batch driver (not part of the public CLI contract)
    #[command(hide = true)]
    OracleStatevectors {
        #[arg(long)]
        input: PathBuf,
    },
    #[command(hide = true)]
    OracleCounts {
        #[arg(long)]
        input: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum BackendsCommand {
    List,
}

#[derive(Debug, Args, Clone)]
struct QasmCommand {
    /// QASM file path, '-' for stdin, or inline source containing OPENQASM
    source: String,
    #[arg(long = "param", value_name = "NAME=VALUE")]
    params: Vec<String>,
    #[arg(
        long,
        help = "Treat the source as QIR .ll/.bc and import the supported subset"
    )]
    qir: bool,
}

#[derive(Debug, Args, Clone)]
struct PolicyCommand {
    #[arg(long, value_name = "PATH", help = "JSON ExecutionPolicy document")]
    policy: Option<PathBuf>,
    #[arg(long)]
    mode: Option<String>,
    #[arg(long, default_value = "auto")]
    backend: String,
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long)]
    max_memory_mb: Option<u64>,
    #[arg(long)]
    max_wall_seconds: Option<u64>,
    #[arg(long)]
    max_shots: Option<u64>,
    #[arg(
        long,
        help = "Exact decimal USD cap for provider spend (default from policy file or 0)"
    )]
    max_provider_cost_usd: Option<String>,
    #[arg(long)]
    allow_approximation: bool,
    #[arg(
        long,
        help = "Allow AUTO routing to explicitly enabled external local engines (Aer/CUDA-Q/GPU)"
    )]
    allow_external_engines: bool,
    #[arg(long = "backend-option", value_name = "KEY=VALUE")]
    backend_options: Vec<String>,
    #[arg(long)]
    objective: Option<String>,
    #[arg(long)]
    allocation: Option<String>,
    #[arg(long)]
    scope: Option<String>,
    #[arg(long)]
    cost_weight: Option<f64>,
    #[arg(long)]
    time_weight: Option<f64>,
    #[arg(long)]
    quality_weight: Option<f64>,
    #[arg(long)]
    max_abs_error: Option<f64>,
    #[arg(long)]
    min_quality_confidence: Option<f64>,
    #[arg(long)]
    min_distinct_targets: Option<usize>,
    #[arg(long)]
    max_distinct_targets: Option<usize>,
    #[arg(long, value_name = "ENGINE=WEIGHT,..")]
    mixture_weights: Option<String>,
    #[arg(long)]
    redundancy_tolerance: Option<f64>,
    #[arg(long)]
    redundancy_confidence: Option<f64>,
    #[arg(long)]
    adaptive_epsilon: Option<f64>,
    #[arg(long)]
    adaptive_confidence: Option<f64>,
    #[arg(long)]
    adaptive_max_batches: Option<usize>,
    #[arg(long)]
    adaptive_max_shots: Option<u64>,
    #[arg(long)]
    parity_qubit: Vec<usize>,
    #[arg(long, value_name = "ENGINE")]
    failover_alternative: Vec<String>,
    #[arg(long)]
    max_parallelism: Option<usize>,
}

#[derive(Debug, Args)]
struct PlanCommand {
    #[command(flatten)]
    qasm: QasmCommand,
    #[command(flatten)]
    policy: PolicyCommand,
    #[arg(long, default_value_t = 1000)]
    shots: u64,
    /// Explicit comma-separated whole-circuit child shot budgets (e.g. 40000,50000,10000)
    #[arg(long, value_name = "CSV")]
    split_shots: Option<String>,
}

#[derive(Debug, Args)]
struct RunCommand {
    #[command(flatten)]
    qasm: QasmCommand,
    #[command(flatten)]
    policy: PolicyCommand,
    #[arg(long, default_value_t = 1024)]
    shots: u64,
    #[arg(long, help = "Explicitly append terminal measurements to every qubit")]
    measure_all: bool,
    #[arg(long, help = "Return a local state vector instead of counts")]
    statevector: bool,
    /// Explicit comma-separated whole-circuit child shot budgets (e.g. 40000,50000,10000)
    #[arg(long, value_name = "CSV")]
    split_shots: Option<String>,
}

#[derive(Debug, Args)]
struct EstimateCommand {
    #[command(flatten)]
    qasm: QasmCommand,
    #[command(flatten)]
    policy: PolicyCommand,
    #[arg(long)]
    observable: String,
    #[arg(long)]
    shots: Option<u64>,
    #[arg(long)]
    abs_error: Option<f64>,
    #[arg(long, default_value_t = 0.95)]
    confidence: f64,
    #[arg(long, default_value_t = 100)]
    min_shots: u64,
    #[arg(long, default_value_t = 16)]
    max_looks: usize,
}

#[derive(Debug, Subcommand)]
enum JobsCommand {
    List {
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    Get {
        id: String,
    },
    Explain {
        id: String,
        #[arg(long, default_value = "local")]
        tenant: String,
    },
    Cancel {
        id: String,
    },
}

#[derive(Debug, Args)]
struct QeaArgs {
    /// Durable logical job id
    job: String,
    #[arg(long, default_value = "local")]
    tenant: String,
}

#[derive(Debug, Subcommand)]
enum RouterCommand {
    /// Replay a frozen QEA JSON record without re-execution
    Replay {
        /// Path to a QEA record JSON document
        trace: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum ModelCommand {
    /// Show serialized local-learning status; absent state means baseline
    Status {
        #[arg(long, value_name = "PATH")]
        state: Option<PathBuf>,
    },
    /// Reconstruct and validate a serialized local-learning state
    Replay {
        #[arg(long, value_name = "PATH")]
        state: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum ProviderCommand {
    /// Offline provider SDK/configuration status; never reads credential values
    Doctor(ProviderDoctorArgs),
    /// Opt-in offline capability discovery from a local fixture; never network
    Discover(ProviderDiscoverArgs),
    /// Dry-run provider ISA lowering against a local target/device fixture
    Plan(ProviderWorkArgs),
    /// Execute an explicit offline fixture simulation (never hardware)
    RunOffline(ProviderWorkArgs),
    /// Gated live submission; dry-run unless --arm-live and authorization are supplied
    Submit(ProviderSubmitArgs),
    /// Reconcile a durable provider job without resubmitting
    Reconcile(ProviderJobArgs),
    /// Poll provider status for a durable provider job
    Poll(ProviderJobArgs),
    /// Fetch the normalized result for a durable provider job
    Result(ProviderJobArgs),
    /// Request provider cancellation for a durable provider job
    Cancel(ProviderJobArgs),
}

#[derive(Debug, Args)]
struct ProviderJobArgs {
    /// Durable logical job id
    job: String,
}

#[derive(Debug, Args)]
struct ProviderDoctorArgs {
    #[arg(long)]
    provider: Option<String>,
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ProviderDiscoverArgs {
    #[arg(long)]
    provider: Option<String>,
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    fixture: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ProviderWorkArgs {
    #[command(flatten)]
    qasm: QasmCommand,
    #[arg(long)]
    provider: String,
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    offline_fixture: Option<PathBuf>,
    #[arg(long, default_value_t = 1024)]
    shots: u64,
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long, default_value = "0")]
    max_cost: String,
}

#[derive(Debug, Args)]
struct ProviderSubmitArgs {
    #[command(flatten)]
    qasm: QasmCommand,
    #[arg(long)]
    provider: String,
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    offline_fixture: Option<PathBuf>,
    #[arg(long, default_value_t = 1024)]
    shots: u64,
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long, value_name = "PATH")]
    authorization: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
    #[arg(long)]
    device: Option<String>,
    #[arg(long, default_value = "0")]
    max_cost: String,
    #[arg(
        long,
        help = "Explicitly arm a live paid submission; without this flag submit is a dry run"
    )]
    arm_live: bool,
}

struct CommandOutput {
    human: String,
    json: Value,
}

fn main() {
    let cli = Cli::parse();
    let json_output = cli.json;
    match dispatch(&cli) {
        Ok(output) => {
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string(&json!({
                        "ok": true,
                        "schema": "qrt-cli/1",
                        "data": output.json
                    }))
                    .unwrap_or_else(|_| {
                        "{\"ok\":false,\"error\":{\"message\":\"serialization failure\"}}"
                            .to_string()
                    })
                );
            } else {
                println!("{}", output.human.trim_end());
            }
        }
        Err(error) => {
            eprintln!("qrt: {error}");
            if json_output {
                let error_json = serde_json::to_value(&error)
                    .unwrap_or_else(|_| json!({"code": error.code, "message": error.message}));
                println!(
                    "{}",
                    serde_json::to_string(&json!({
                        "ok": false,
                        "schema": "qrt-cli/1",
                        "error": error_json
                    }))
                    .unwrap_or_else(|_| "{\"ok\":false}".to_string())
                );
            }
            std::process::exit(error.exit_code());
        }
    }
}

fn dispatch(cli: &Cli) -> Result<CommandOutput> {
    match &cli.command {
        Commands::Doctor => cmd_doctor(cli),
        Commands::Version => cmd_version(),
        Commands::Features => cmd_features(cli),
        Commands::Backends { command } => match command {
            BackendsCommand::List => cmd_backends(cli),
        },
        Commands::Analyze(cmd) => cmd_analyze(cli, cmd),
        Commands::Plan(cmd) => cmd_plan(cli, cmd),
        Commands::Run(cmd) => cmd_run(cli, cmd),
        Commands::Estimate(cmd) => cmd_estimate(cli, cmd),
        Commands::Jobs { command } => cmd_jobs(cli, command),
        Commands::Qea(args) => cmd_qea(cli, args),
        Commands::Router { command } => cmd_router(command),
        Commands::Model { command } => cmd_model(command),
        Commands::Provider { command } => cmd_provider(cli, command),
        Commands::Benchmark { suite, output } => bench::run(cli.json, suite, output),
        Commands::OracleStatevectors { input } => cmd_oracle_statevectors(input),
        Commands::OracleCounts { input } => cmd_oracle_counts(input),
        Commands::Serve {
            listen,
            workers,
            queue_capacity,
            max_memory_mb,
            allow_remote,
            tls_cert,
            tls_key,
            auth_config,
            state_dir,
            max_connections,
            io_timeout_seconds,
        } => {
            let runtime = load_runtime(cli)?;
            let config = ServiceConfig {
                workers: *workers,
                queue_capacity: *queue_capacity,
                max_memory_bytes: max_memory_mb
                    .checked_mul(1024 * 1024)
                    .ok_or_else(|| RuntimeError::invalid("max memory is too large"))?,
                max_cost_microusd: providers::configured_provider_budget(None).unwrap_or(0),
            };
            let service = JobService::new(Arc::new(runtime), config)?;
            let options = server::ServerOptions {
                listen: listen.clone(),
                allow_remote: *allow_remote,
                tls_cert: tls_cert.clone(),
                tls_key: tls_key.clone(),
                auth_config: auth_config.clone(),
                state_dir: state_dir.clone(),
                max_connections: *max_connections,
                io_timeout_seconds: *io_timeout_seconds,
                json_output: cli.json,
            };
            server::serve(service, options)
        }
    }
}

fn store_path(cli: &Cli) -> PathBuf {
    if let Some(path) = &cli.store {
        return path.clone();
    }
    if let Some(value) = std::env::var_os("QRT_STORE") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(".qrt").join("jobs.sqlite")
}

fn load_runtime(cli: &Cli) -> Result<QrtRuntime> {
    let limits = Limits::default();
    if cli.no_store {
        QrtRuntime::new(limits)
    } else {
        QrtRuntime::with_store(limits, &store_path(cli))
    }
}

fn read_qasm(source: &str, limits: &Limits) -> Result<String> {
    let text = if source == "-" {
        let mut buffer = String::new();
        std::io::stdin()
            .take(limits.max_source_bytes as u64 + 1)
            .read_to_string(&mut buffer)?;
        buffer
    } else {
        let path = PathBuf::from(source);
        if path.exists() {
            let metadata = std::fs::metadata(&path)?;
            if metadata.len() > limits.max_source_bytes as u64 {
                return Err(RuntimeError::budget(
                    "QASM file exceeds the source size limit",
                ));
            }
            std::fs::read_to_string(&path)?
        } else if source.contains("OPENQASM") {
            source.to_string()
        } else {
            return Err(RuntimeError::invalid(format!(
                "QASM file not found: {source}"
            )));
        }
    };
    if text.len() > limits.max_source_bytes {
        return Err(RuntimeError::budget(
            "QASM source exceeds the source size limit",
        ));
    }
    Ok(text)
}

fn parse_params(params: &[String]) -> Result<BTreeMap<String, f64>> {
    let mut map = BTreeMap::new();
    for raw in params {
        let (name, value) = raw
            .split_once('=')
            .ok_or_else(|| RuntimeError::invalid("--param must be NAME=VALUE"))?;
        if name.is_empty() {
            return Err(RuntimeError::invalid("parameter name is empty"));
        }
        let parsed = qrt_core::util::parse_float(value.trim()).ok_or_else(|| {
            RuntimeError::invalid(format!("parameter '{name}' has an invalid finite value"))
        })?;
        if map.insert(name.to_string(), parsed).is_some() {
            return Err(RuntimeError::invalid(format!(
                "parameter '{name}' was provided more than once"
            )));
        }
    }
    Ok(map)
}

fn parse_usd_micros(text: &str) -> Result<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Err(RuntimeError::invalid("provider cost cap is empty"));
    }
    if text.starts_with('-') {
        return Err(RuntimeError::invalid(
            "provider cost cap must be nonnegative",
        ));
    }
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return Err(RuntimeError::invalid("provider cost cap is malformed"));
    }
    if frac.len() > 6 {
        return Err(RuntimeError::invalid(
            "provider cost supports at most 6 fractional USD digits (micro-USD units)",
        ));
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole
            .parse()
            .map_err(|_| RuntimeError::invalid("provider cost cap is not a decimal number"))?
    };
    let mut frac_value = 0u64;
    if !frac.is_empty() {
        let padded = format!("{frac:0<6}");
        frac_value = padded
            .parse()
            .map_err(|_| RuntimeError::invalid("provider cost cap fraction is invalid"))?;
    }
    whole
        .checked_mul(1_000_000)
        .and_then(|v| v.checked_add(frac_value))
        .ok_or_else(|| RuntimeError::budget("provider cost cap overflows micro-USD"))
}

fn load_policy_file(path: &PathBuf) -> Result<ExecutionPolicy> {
    let metadata = std::fs::metadata(path)?;
    if metadata.len() > 1024 * 1024 {
        return Err(RuntimeError::budget(
            "policy file exceeds the 1 MiB configuration limit",
        ));
    }
    let text = std::fs::read_to_string(path)?;
    let mut value: serde_json::Value = serde_json::from_str(&text)?;
    if let Some(objective) = value
        .as_object_mut()
        .and_then(|object| object.get_mut("objective"))
    {
        if let Some(text) = objective.as_str() {
            let normalized = text.replace('-', "_");
            *objective = serde_json::Value::String(normalized);
        }
    }
    let policy: ExecutionPolicy = serde_json::from_value(value)?;
    policy.validate()?;
    Ok(policy)
}

fn build_policy(args: &PolicyCommand) -> Result<ExecutionPolicy> {
    let mut policy = match &args.policy {
        Some(path) => load_policy_file(path)?,
        None => ExecutionPolicy::default(),
    };
    if let Some(mode) = &args.mode {
        policy.mode = match mode.as_str() {
            "simulation" => ExecutionModePolicy::Simulation,
            "hardware" => ExecutionModePolicy::Hardware,
            "either" => ExecutionModePolicy::Either,
            other => {
                return Err(RuntimeError::invalid(format!(
                    "unknown mode '{other}'; expected simulation, hardware or either"
                )))
            }
        };
    }
    if let Some(objective) = &args.objective {
        policy.objective = PlanObjective::parse(objective)?;
    }
    if let Some(allocation) = &args.allocation {
        policy.allocation = AllocationPolicy::parse(allocation)?;
    }
    if let Some(scope) = &args.scope {
        policy.scope = ExecutionScope::parse(scope)?;
    }
    if args.cost_weight.is_some() || args.time_weight.is_some() || args.quality_weight.is_some() {
        policy.custom_weights = Some(ObjectiveWeights::new(
            args.cost_weight.unwrap_or(0.0),
            args.time_weight.unwrap_or(0.0),
            args.quality_weight.unwrap_or(0.0),
        )?);
    }
    if args.max_abs_error.is_some() {
        policy.max_abs_error = args.max_abs_error;
    }
    if args.min_quality_confidence.is_some() {
        policy.min_quality_confidence = args.min_quality_confidence;
    }
    policy.schema_version = POLICY_SCHEMA_VERSION;
    if let Some(mb) = args.max_memory_mb {
        policy.max_memory_bytes = Some(
            mb.checked_mul(1024 * 1024)
                .ok_or_else(|| RuntimeError::budget("max memory is too large"))?,
        );
    }
    if args.max_wall_seconds.is_some() {
        policy.max_wall_seconds = args.max_wall_seconds;
    }
    if args.max_shots.is_some() {
        policy.max_shots = args.max_shots;
    }
    if let Some(cost) = &args.max_provider_cost_usd {
        policy.max_provider_cost_microusd = Some(parse_usd_micros(cost)?);
    }
    if args.allow_approximation {
        policy.allow_approximation = true;
    }
    if args.allow_external_engines {
        policy.allow_external_engines = true;
    }
    policy.validate()?;
    Ok(policy)
}

fn build_request(
    desired: DesiredResult,
    args: &PolicyCommand,
    params: &[String],
    _backend_flag: &str,
) -> Result<ExecutionRequest> {
    let mut request = ExecutionRequest::new(desired);
    request.policy = build_policy(args)?;
    request.bindings = parse_params(params)?;
    request.seed = args.seed;
    for raw in &args.backend_options {
        let (key, value) = raw
            .split_once('=')
            .ok_or_else(|| RuntimeError::invalid("--backend-option must be KEY=VALUE"))?;
        if key.is_empty() || key.len() > 128 || value.len() > 1024 {
            return Err(RuntimeError::invalid("backend option key/value is invalid"));
        }
        if request
            .backend_options
            .insert(key.to_string(), value.to_string())
            .is_some()
        {
            return Err(RuntimeError::invalid(format!(
                "backend option '{key}' was provided more than once"
            )));
        }
    }
    request.backend = if args.backend == "auto" {
        BackendSelection::Auto
    } else {
        BackendSelection::Id {
            id: args.backend.clone(),
        }
    };
    request.graph.min_distinct_targets = args.min_distinct_targets;
    request.graph.max_distinct_targets = args.max_distinct_targets;
    request.graph.redundancy_tolerance = args.redundancy_tolerance;
    request.graph.redundancy_confidence = args.redundancy_confidence;
    request.graph.adaptive_epsilon = args.adaptive_epsilon;
    request.graph.adaptive_confidence = args.adaptive_confidence;
    request.graph.adaptive_max_batches = args.adaptive_max_batches;
    request.graph.adaptive_max_shots = args.adaptive_max_shots;
    request.graph.adaptive_parity_qubits = args.parity_qubit.clone();
    request.graph.failover_alternatives = args.failover_alternative.clone();
    request.graph.max_parallelism = args.max_parallelism;
    if let Some(raw) = &args.mixture_weights {
        for part in raw.split(',') {
            let (engine, weight) = part.trim().split_once('=').ok_or_else(|| {
                RuntimeError::invalid("--mixture-weights must be ENGINE=WEIGHT,...")
            })?;
            let weight = weight
                .trim()
                .parse::<f64>()
                .map_err(|_| RuntimeError::invalid("mixture weight is not a number"))?;
            request
                .graph
                .mixture_weights
                .insert(engine.trim().to_string(), weight);
        }
    }
    request.graph.validate()?;
    Ok(request)
}

fn load_circuit(cmd: &QasmCommand, limits: &Limits) -> Result<Circuit> {
    let source = if cmd.qir {
        if cmd.source == "-" {
            return Err(RuntimeError::invalid("QIR input must be a file path"));
        }
        qir::import_qir_to_qasm(&cmd.source, limits.max_source_bytes)?
    } else {
        read_qasm(&cmd.source, limits)?
    };
    qrt_core::qasm::parse_qasm_with_limits(&source, limits)
}

fn cmd_doctor(cli: &Cli) -> Result<CommandOutput> {
    let runtime = load_runtime(cli)?;
    let report = runtime.doctor();
    let value = serde_json::to_value(&report)?;
    let mut human = String::new();
    human.push_str(&format!(
        "QRT runtime {} (compiler {})\n",
        report.runtime_version, report.compiler_version
    ));
    human.push_str(&format!(
        "assembly kernel: {}\nRNG: {}\nstore: {}\n",
        report.asm_kernel_enabled, report.rng_algorithm, report.store_configured
    ));
    human.push_str(&format!(
        "limits: qubits={} shots={} state_bytes={}\n",
        report.limits.max_qubits, report.limits.max_shots, report.limits.max_state_bytes
    ));
    for backend in &report.backends {
        human.push_str(&format!(
            "backend {:<20} {} ({})\n",
            backend.capabilities.id,
            if backend.available {
                "available"
            } else {
                "unavailable"
            },
            backend
                .capabilities
                .methods
                .first()
                .map(|m| m.as_str())
                .unwrap_or("?")
        ));
    }
    for optional in &report.optional_capabilities {
        human.push_str(&format!(
            "optional {:<20} {} - {}\n",
            optional.id,
            if optional.available {
                "available"
            } else {
                "unavailable"
            },
            optional.detail
        ));
    }
    for note in &report.notes {
        human.push_str(&format!("note: {note}\n"));
    }
    Ok(CommandOutput { human, json: value })
}

fn cmd_version() -> Result<CommandOutput> {
    let value = features::version_report();
    let human = format!(
        "qrt {}\nIR {}\napi {}\ncli envelope {}\nhttp envelope {}\n",
        value["runtime_version"].as_str().unwrap_or("?"),
        value["ir_version"].as_u64().unwrap_or(0),
        value["api_version"].as_str().unwrap_or("?"),
        value["cli_envelope_schema"].as_str().unwrap_or("?"),
        value["http_envelope_schema"].as_str().unwrap_or("?"),
    );
    Ok(CommandOutput { human, json: value })
}

fn cmd_features(cli: &Cli) -> Result<CommandOutput> {
    let runtime = load_runtime(cli)?;
    let value = features::feature_report(&runtime);
    let mut human = String::new();
    human.push_str(&format!(
        "features api={} runtime={} ir={}\n",
        value["api_version"].as_str().unwrap_or("?"),
        value["runtime_version"].as_str().unwrap_or("?"),
        value["ir_version"].as_u64().unwrap_or(0)
    ));
    if let Some(methods) = value["methods"].as_object() {
        human.push_str(&format!(
            "methods: {}\n",
            methods
                .iter()
                .map(|(name, available)| format!(
                    "{name}={}",
                    if available.as_bool().unwrap_or(false) {
                        "yes"
                    } else {
                        "no"
                    }
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    if let Some(qir) = value["inputs"]["qir"].as_object() {
        human.push_str(&format!(
            "qir: {} ({})\n",
            if qir
                .get("supported")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "available"
            } else {
                "unavailable"
            },
            qir.get("detail").and_then(Value::as_str).unwrap_or("")
        ));
    }
    for backend in value["backends"].as_array().cloned().unwrap_or_default() {
        human.push_str(&format!(
            "backend {:<22} {} methods={}\n",
            backend["id"].as_str().unwrap_or("?"),
            if backend["available"].as_bool().unwrap_or(false) {
                "available"
            } else {
                "unavailable"
            },
            backend["methods"]
                .as_array()
                .map(|items| items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","))
                .unwrap_or_default()
        ));
    }
    human.push_str(&format!(
        "external execution default: {}\n",
        if value["external_execution"]["enabled_by_default"]
            .as_bool()
            .unwrap_or(true)
        {
            "enabled"
        } else {
            "disabled"
        }
    ));
    let _ = cli;
    Ok(CommandOutput { human, json: value })
}

fn cmd_backends(cli: &Cli) -> Result<CommandOutput> {
    let limits = Limits::default();
    let runtime = QrtRuntime::new(limits)?;
    let backends = runtime.backends();
    let optional = qrt_engine::discover_optional();
    let (provider_entries, provider_note) =
        match providers::configured_registry(&limits, qrt_engine::now_unix(), None) {
            Ok(configured) => {
                let entries: Vec<Value> = configured
                    .registry
                    .list()
                    .iter()
                    .filter(|backend| backend.capabilities().id.starts_with("provider-"))
                    .map(|backend| {
                        let availability = backend.availability();
                        json!({
                            "id": backend.capabilities().id,
                            "available": availability.available,
                            "reason": availability.reason,
                            "capabilities": backend.capabilities()
                        })
                    })
                    .collect();
                (entries, None)
            }
            Err(error) => (
                Vec::new(),
                Some(format!(
                    "configured provider registry unavailable: {} ({})",
                    error.message,
                    error
                        .details
                        .get("provider_code")
                        .map(String::as_str)
                        .unwrap_or("NO_CONFIG")
                )),
            ),
        };
    let value = json!({
        "backends": backends,
        "optional": optional,
        "providers": provider_entries
    });
    let mut human = String::new();
    for backend in &backends {
        human.push_str(&format!(
            "{:<20} {:<10} methods={:?} results={:?} qubits={} shots={}\n",
            backend.capabilities.id,
            if backend.available {
                "available"
            } else {
                "unavailable"
            },
            backend
                .capabilities
                .methods
                .iter()
                .map(|m| m.as_str())
                .collect::<Vec<_>>(),
            backend
                .capabilities
                .results
                .iter()
                .map(|r| r.as_str())
                .collect::<Vec<_>>(),
            backend.capabilities.max_qubits,
            backend.capabilities.max_shots
        ));
    }
    for entry in &optional {
        human.push_str(&format!("{:<20} unavailable  {}\n", entry.id, entry.detail));
    }
    for entry in &provider_entries {
        human.push_str(&format!(
            "{:<20} {}  configured offline provider; live submission requires explicit arming\n",
            entry["id"].as_str().unwrap_or("provider"),
            if entry["available"].as_bool().unwrap_or(false) {
                "available"
            } else {
                "unavailable"
            }
        ));
    }
    if let Some(note) = provider_note {
        human.push_str(&format!("note: {note}\n"));
    }
    let _ = cli;
    Ok(CommandOutput { human, json: value })
}

fn cmd_analyze(cli: &Cli, cmd: &QasmCommand) -> Result<CommandOutput> {
    let _runtime = load_runtime(cli)?;
    let limits = Limits::default();
    let mut circuit = load_circuit(cmd, &limits)?;
    if !cmd.params.is_empty() {
        let bindings = parse_params(&cmd.params)?;
        circuit = circuit.bind(&bindings)?;
    }
    let analysis = qrt_engine::analyze(&circuit, &limits)?;
    let value = json!({
        "input_hash": qrt_core::hash_circuit(&circuit),
        "analysis": analysis
    });
    let mut human = String::new();
    human.push_str(&format!(
        "{} qubits, {} clbits, {} instructions, depth {}\n",
        analysis.qubits, analysis.clbits, analysis.instructions, analysis.depth
    ));
    human.push_str(&format!(
        "gates: {} (1q {}, 2q {}), measurements {}, resets {}, conditionals {}\n",
        analysis.gates,
        analysis.single_qubit_gates,
        analysis.two_qubit_gates,
        analysis.measurements,
        analysis.resets,
        analysis.conditionals
    ));
    human.push_str(&format!(
        "clifford={} parameterized={} mid_circuit_measurement={}\n",
        analysis.clifford, analysis.parameterized, analysis.has_mid_circuit_measurement
    ));
    human.push_str(&format!(
        "methods: {}\ninput hash: {}\n",
        analysis.method_candidates.join(", "),
        qrt_core::hash_circuit(&circuit)
    ));
    Ok(CommandOutput { human, json: value })
}

fn parse_split_shots(text: &str) -> Result<Vec<u64>> {
    let mut shots = Vec::new();
    for part in text.split(',') {
        let trimmed = part.trim();
        let value = trimmed
            .parse::<u64>()
            .map_err(|_| RuntimeError::invalid("split shot budgets must be positive integers"))?;
        if value == 0 {
            return Err(RuntimeError::invalid(
                "split shot budgets must be positive integers",
            ));
        }
        shots.push(value);
    }
    if shots.is_empty() {
        return Err(RuntimeError::invalid("split shot list is empty"));
    }
    Ok(shots)
}

fn cmd_plan(cli: &Cli, cmd: &PlanCommand) -> Result<CommandOutput> {
    let runtime = QrtRuntime::new(Limits::default())?;
    let limits = Limits::default();
    let circuit = load_circuit(&cmd.qasm, &limits)?;
    let mut request = build_request(
        DesiredResult::Counts { shots: cmd.shots },
        &cmd.policy,
        &cmd.qasm.params,
        &cmd.policy.backend,
    )?;
    if cmd.split_shots.is_some() && request.policy.allocation.is_single() {
        request.policy.allocation = AllocationPolicy::Split;
    }
    if !matches!(request.policy.allocation, AllocationPolicy::Single) {
        if let Some(text) = cmd.split_shots.as_deref() {
            let child_shots = parse_split_shots(text)?;
            let plan = runtime.plan_split(&circuit, &request, &child_shots)?;
            let value = serde_json::to_value(&plan)?;
            let mut human = String::new();
            human.push_str(&format!(
                "legacy split plan {}: parent={} children={} shots={}/{} target={}\n",
                plan.hash()?,
                plan.parent_id,
                plan.children.len(),
                plan.reserved_shots,
                plan.requested_shots,
                plan.identity.target.backend_id
            ));
            return Ok(CommandOutput { human, json: value });
        }
        let graph = runtime.plan_graph(&circuit, &request)?;
        let graph_hash = graph.hash()?;
        let value = serde_json::json!({
            "graph": graph,
            "graph_hash": graph_hash,
            "plan_hash": graph_hash,
            "allocation": graph.mode,
            "mode": graph.mode,
            "nodes": graph.nodes,
            "decision_trace": graph.decision_trace,
            "distinct_targets": graph.distinct_resource_keys(),
        });
        let mut human = String::new();
        human.push_str(&format!(
            "graph plan {}: mode={} nodes={} shots={}/{} distinct_targets={}\n",
            graph_hash,
            graph.mode.as_str(),
            graph.nodes.len(),
            graph.reserved_shots,
            graph.requested_shots,
            graph.distinct_resource_keys().len()
        ));
        for node in &graph.nodes {
            if let Some(target) = &node.target {
                human.push_str(&format!(
                    "node {} role={:?} target={} method={} device={} shots={} seed={}\n",
                    node.node_id,
                    node.role,
                    target.engine,
                    target.method,
                    target.device,
                    node.shots,
                    node.seed
                ));
            }
        }
        for entry in &graph.decision_trace {
            human.push_str(&format!("trace: {entry}\n"));
        }
        return Ok(CommandOutput { human, json: value });
    }
    if !circuit.has_measurements() {
        // Plan still works for circuits that intend explicit measure_all; the
        // execution contract remains explicit. Report an actionable note.
        request.note = Some(
            "circuit has no measurement; execution will require an explicit measure_all"
                .to_string(),
        );
    }
    let prepared = runtime.prepare_job(&circuit, &request)?;
    let plan_value = serde_json::to_value(&prepared.plan)?;
    let value = json!({
        "plan": plan_value,
        "plan_hash": prepared.plan_hash,
        "compiled_hash": prepared.plan.compiled_hash,
        "explanation": prepared.plan.decision_reason,
        "decision_trace": prepared.plan.decision_trace,
        "frontier": prepared.plan.frontier,
        "baseline_backend": prepared.plan.baseline_backend,
        "baseline_reason": prepared.plan.baseline_reason,
        "objective": prepared.plan.objective,
        "allocation": prepared.plan.allocation,
        "scope": prepared.plan.scope,
        "manual_selection": prepared.plan.manual_selection,
        "compilation": prepared.compiled.steps
    });
    let mut human = String::new();
    human.push_str(&format!(
        "plan {}: backend={} method={} mode={}\n",
        prepared.plan_hash,
        prepared.plan.backend,
        prepared.plan.method.as_str(),
        serde_json::to_value(prepared.plan.mode)?
            .as_str()
            .unwrap_or("?")
    ));
    human.push_str(&format!(
        "policy: objective={} allocation={} scope={} manual={}\n",
        prepared.plan.objective.as_str(),
        prepared.plan.allocation.as_str(),
        prepared.plan.scope.as_str(),
        prepared.plan.manual_selection
    ));
    human.push_str(&format!("reason: {}\n", prepared.plan.decision_reason));
    if !prepared.plan.decision_trace.is_empty() {
        human.push_str(&format!(
            "trace:\n  {}\n",
            prepared.plan.decision_trace.join("\n  ")
        ));
    }
    human.push_str(&format!(
        "baseline: {} ({})\nfrontier: {:?}\n",
        prepared.plan.baseline_backend.as_deref().unwrap_or("none"),
        prepared.plan.baseline_reason.as_deref().unwrap_or("none"),
        prepared.plan.frontier
    ));
    human.push_str(&format!(
        "estimate: cpu={:.6}s queue={:?}s cost={:?} micro-USD memory={} bytes shots={}\n",
        prepared.plan.resource.estimated_cpu_seconds,
        prepared.plan.resource.estimated_queue_seconds,
        prepared.plan.resource.estimated_cost_microusd,
        prepared.plan.reservation.memory_bytes,
        prepared.plan.reservation.shots
    ));
    human.push_str(&format!(
        "reservation: wall={} ms cost={} micro-USD\n",
        prepared.plan.reservation.wall_millis, prepared.plan.reservation.cost_microusd
    ));
    human.push_str(&format!(
        "compilation: {}\nexpires: {}\n",
        prepared.plan.compilation_steps.join("; "),
        qrt_engine::unix_to_rfc3339(prepared.plan.expires_unix)
    ));
    for alternative in &prepared.plan.alternatives {
        human.push_str(&format!(
            "candidate {:<20} {} {}\n",
            alternative.backend,
            if alternative.eligible {
                "eligible"
            } else {
                "rejected"
            },
            alternative.rejection_reason.as_deref().unwrap_or("")
        ));
    }
    let _ = cli;
    Ok(CommandOutput { human, json: value })
}

fn cmd_run(cli: &Cli, cmd: &RunCommand) -> Result<CommandOutput> {
    let runtime = load_runtime(cli)?;
    let limits = Limits::default();
    let mut circuit = load_circuit(&cmd.qasm, &limits)?;
    if cmd.measure_all {
        circuit.measure_all()?;
    }
    let desired = if cmd.statevector {
        DesiredResult::StateVector
    } else {
        DesiredResult::Counts { shots: cmd.shots }
    };
    let mut request = build_request(desired, &cmd.policy, &cmd.qasm.params, &cmd.policy.backend)?;
    if cmd.split_shots.is_some() && request.policy.allocation.is_single() {
        request.policy.allocation = AllocationPolicy::Split;
    }
    if !matches!(request.policy.allocation, AllocationPolicy::Single) {
        if cmd.statevector {
            return Err(RuntimeError::unsupported(
                "state-vector requests cannot be split into shot nodes",
            ));
        }
        if let Some(text) = cmd.split_shots.as_deref() {
            let child_shots = parse_split_shots(text)?;
            let execution = runtime.run_split(&circuit, &request, &child_shots)?;
            let qea_children = runtime.qea_split(&execution, "local")?;
            let mut value = serde_json::to_value(&execution)?;
            value["qea_children"] = serde_json::to_value(&qea_children)?;
            let mut human = String::new();
            human.push_str(&format!(
                "legacy split parent: {} plan {} revision {}\n",
                execution.plan.parent_id, execution.plan_hash, execution.plan.revision
            ));
            human.push_str(&format!(
                "shots: requested={} observed={} children={}\n",
                execution.pooled.requested_shots,
                execution.pooled.observed_shots,
                execution.children.len()
            ));
            for child in &execution.children {
                human.push_str(&format!(
                    "child {} shots={} seed={} backend={}\n",
                    child.child.child_id,
                    child.observed_shots,
                    child.child.seed,
                    child.selected_backend
                ));
            }
            for (bits, count) in &execution.pooled.counts.counts {
                human.push_str(&format!("{bits} {count}\n"));
            }
            return Ok(CommandOutput { human, json: value });
        }
        let execution = runtime.run_graph(&circuit, &request)?;
        let value = serde_json::to_value(&execution)?;
        let mut human = String::new();
        human.push_str(&format!(
            "graph execution {}: mode={} plan={} revision={} partial={} cancelled={}\n",
            execution.graph.graph_id,
            execution.graph.mode.as_str(),
            execution.graph_hash,
            execution.plan_revision,
            execution.partial,
            execution.cancelled
        ));
        human.push_str(&format!(
            "shots: requested={} reserved={} observed={} nodes={} distinct_targets={}\n",
            execution.graph.requested_shots,
            execution.graph.reserved_shots,
            execution.qea.observed_shots,
            execution.results.len(),
            execution.qea.distinct_targets.len()
        ));
        for result in &execution.results {
            human.push_str(&format!(
                "node {} role={:?} target={} status={} shots={} seed={} interval_us=[{},{}]\n",
                result.node_id,
                result.role,
                result
                    .target
                    .as_ref()
                    .map(|target| target.engine.as_str())
                    .unwrap_or("classical"),
                result.status,
                result.shots_observed,
                result.seed,
                result.started_unix_micros,
                result.finished_unix_micros
            ));
        }
        human.push_str(&format!("outcome: {}\n", execution.outcome.kind()));
        return Ok(CommandOutput { human, json: value });
    }
    let report = runtime.run(&circuit, &request)?;
    let value = serde_json::to_value(&report)?;
    let mut human = String::new();
    if let Some(job_id) = &report.job_id {
        human.push_str(&format!("job: {job_id}\n"));
    }
    human.push_str(&format!(
        "backend: {} ({})\nseed: {:?}\nplan: {}\ninput: {}\n",
        report.outcome.provenance.selected_backend,
        match report.outcome.provenance.backend_kind {
            qrt_core::BackendKind::Simulator => "simulator",
            qrt_core::BackendKind::Hardware => "hardware",
            qrt_core::BackendKind::Mock => "mock",
        },
        report.outcome.provenance.seed,
        report.plan_hash,
        report.plan.input_hash
    ));
    if report.outcome.provenance.termination != qrt_core::TerminationReason::Completed {
        human.push_str(&format!(
            "termination: {:?}\n",
            report.outcome.provenance.termination
        ));
    }
    match &report.outcome.result {
        ExecutionResult::Counts { counts } => {
            human.push_str(&format!("shots: {}\n", counts.shots));
            for (bits, count) in &counts.counts {
                human.push_str(&format!("{bits} {count}\n"));
            }
        }
        ExecutionResult::Expectation { expectation } => {
            human.push_str(&format!("expectation: {:.12}\n", expectation.value));
            if let Some(interval) = expectation.interval {
                human.push_str(&format!(
                    "interval: [{:.12}, {:.12}] confidence {:.3}\n",
                    interval.lower, interval.upper, interval.confidence
                ));
            }
            human.push_str(&format!(
                "method: {} exact={} samples={}\n",
                expectation.method, expectation.exact, expectation.effective_shots
            ));
        }
        ExecutionResult::StateVector { state_vector } => {
            human.push_str(&format!(
                "state vector: {} qubits, {} amplitudes (local-only)\n",
                state_vector.num_qubits,
                state_vector.amplitudes.len()
            ));
        }
    }
    Ok(CommandOutput { human, json: value })
}

fn cmd_estimate(_cli: &Cli, cmd: &EstimateCommand) -> Result<CommandOutput> {
    let runtime = QrtRuntime::new(Limits::default())?;
    let limits = Limits::default();
    let circuit = load_circuit(&cmd.qasm, &limits)?;
    let observable = PauliSum::parse(&cmd.observable, circuit.qubits, None)?;
    let estimation = if let Some(epsilon) = cmd.abs_error {
        EstimationMode::Adaptive {
            epsilon,
            confidence: cmd.confidence,
            max_shots: cmd.policy.max_shots.unwrap_or(50_000),
            min_shots: cmd.min_shots,
            max_looks: cmd.max_looks,
        }
    } else if let Some(shots) = cmd.shots {
        EstimationMode::FixedShot {
            shots,
            confidence: cmd.confidence,
        }
    } else {
        EstimationMode::Exact
    };
    let mut request = build_request(
        DesiredResult::Expectation {
            observable,
            estimation,
        },
        &cmd.policy,
        &cmd.qasm.params,
        &cmd.policy.backend,
    )?;
    if request.policy.max_shots.is_none() {
        request.policy.max_shots = Some(cmd.policy.max_shots.unwrap_or(50_000));
    }
    let report = runtime.run(&circuit, &request)?;
    let value = serde_json::to_value(&report)?;
    let expectation = match &report.outcome.result {
        ExecutionResult::Expectation { expectation } => expectation,
        _ => {
            return Err(RuntimeError::internal(
                "estimate returned a non-expectation result",
            ))
        }
    };
    let mut human = String::new();
    human.push_str(&format!(
        "expectation {:.12} (method {}, exact={}, samples={})\n",
        expectation.value, expectation.method, expectation.exact, expectation.effective_shots
    ));
    if let Some(interval) = expectation.interval {
        human.push_str(&format!(
            "interval [{:.12}, {:.12}] at confidence {:.3}\n",
            interval.lower, interval.upper, interval.confidence
        ));
    }
    human.push_str(&format!(
        "assumptions: {}\nbackend: {}\nseed: {:?}\n",
        expectation.assumptions,
        report.outcome.provenance.selected_backend,
        report.outcome.provenance.seed
    ));
    Ok(CommandOutput { human, json: value })
}

#[derive(serde::Deserialize)]
struct OracleRequest {
    id: String,
    qasm: String,
}

#[derive(serde::Deserialize)]
struct OracleCountsRequest {
    id: String,
    qasm: String,
    shots: u64,
    seed: u64,
}

fn cmd_oracle_counts(input: &PathBuf) -> Result<CommandOutput> {
    use qrt_core::CancelToken;
    let text = std::fs::read_to_string(input)?;
    let requests: Vec<OracleCountsRequest> = serde_json::from_str(&text)?;
    if requests.len() > 100_000 {
        return Err(RuntimeError::budget("oracle counts batch is too large"));
    }
    let limits = Limits::default();
    let cancel = CancelToken::new();
    let mut outputs = Vec::with_capacity(requests.len());
    for request in requests {
        let circuit = qrt_core::qasm::parse_qasm_with_limits(&request.qasm, &limits)?;
        let counts = qrt_sim::sample_statevector(
            &circuit,
            request.shots,
            request.seed,
            qrt_sim::KernelMode::Optimized,
            &limits,
            &cancel,
        )?;
        outputs.push(json!({
            "id": request.id,
            "counts": counts.counts,
            "shots": counts.shots,
            "num_bits": counts.num_bits
        }));
    }
    Ok(CommandOutput {
        human: "internal oracle counts batch completed\n".to_string(),
        json: json!({"counts": outputs}),
    })
}

fn cmd_oracle_statevectors(input: &PathBuf) -> Result<CommandOutput> {
    use qrt_core::CancelToken;
    let text = std::fs::read_to_string(input)?;
    let requests: Vec<OracleRequest> = serde_json::from_str(&text)?;
    if requests.len() > 100_000 {
        return Err(RuntimeError::budget("oracle batch is too large"));
    }
    let limits = Limits::default();
    let cancel = CancelToken::new();
    let mut vectors = Vec::with_capacity(requests.len());
    for request in requests {
        let circuit = qrt_core::qasm::parse_qasm_with_limits(&request.qasm, &limits)?;
        let state =
            qrt_sim::unitary_state(&circuit, qrt_sim::KernelMode::Optimized, &limits, &cancel)?;
        state.ensure_normalized(1e-9)?;
        let amplitudes: Vec<[f64; 2]> = state.data.iter().map(|a| [a.re, a.im]).collect();
        vectors.push(json!({
            "id": request.id,
            "num_qubits": circuit.qubits,
            "amplitudes": amplitudes
        }));
    }
    let value = json!({"vectors": vectors});
    Ok(CommandOutput {
        human: "internal oracle batch completed\n".to_string(),
        json: value,
    })
}

fn load_provider_circuit(cmd: &QasmCommand, limits: &Limits) -> Result<Circuit> {
    let mut circuit = load_circuit(cmd, limits)?;
    if !cmd.params.is_empty() {
        let bindings = parse_params(&cmd.params)?;
        circuit = circuit.bind(&bindings)?;
    }
    Ok(circuit)
}

fn require_provider_config(path: Option<&std::path::Path>) -> Result<PathBuf> {
    providers::resolve_config_path(path)?.ok_or_else(|| {
        RuntimeError::backend_unavailable(
            "provider configuration is missing; create .qrt/providers.json or pass --config",
        )
        .with_detail("provider_code", "NOT_CONFIGURED")
    })
}

fn provider_options(args: &ProviderWorkArgs, allow_unknown: bool) -> Result<ProviderRunOptions> {
    Ok(ProviderRunOptions {
        fixture: args.offline_fixture.clone(),
        max_cost_microusd: Some(parse_usd_micros(&args.max_cost)?),
        allow_unknown_cost: allow_unknown,
        max_quote_age_seconds: None,
    })
}

fn cmd_provider(cli: &Cli, command: &ProviderCommand) -> Result<CommandOutput> {
    match command {
        ProviderCommand::Doctor(args) => {
            let statuses = providers::provider_statuses(args.config.as_deref())?;
            let selected: Vec<_> = match &args.provider {
                Some(id) => {
                    if let Some(status) = statuses.iter().find(|status| &status.id == id) {
                        vec![status.clone()]
                    } else {
                        return Err(RuntimeError::invalid(format!(
                            "unknown provider '{id}'; expected ibm-quantum or aws-braket"
                        )));
                    }
                }
                None => statuses,
            };
            let value = serde_json::to_value(&selected)?;
            let mut human = String::new();
            for status in &selected {
                human.push_str(&format!(
                    "{:<12} {:<28} sdk_installed={} configured={} live_configured={} credential_present={}\n",
                    status.id,
                    status.state,
                    status.sdk_installed,
                    status.configured,
                    status.live_configured,
                    status.credential_present
                ));
                human.push_str(&format!("  {}\n", status.detail));
                if let Some(fixture) = &status.offline_fixture {
                    human.push_str(&format!("  offline fixture: {fixture}\n"));
                }
                if !status.sdk_versions.is_empty() {
                    human.push_str(&format!(
                        "  sdk: {}\n",
                        status
                            .sdk_versions
                            .iter()
                            .map(|(name, version)| format!("{name}={version}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            Ok(CommandOutput { human, json: value })
        }
        ProviderCommand::Discover(args) => {
            let ids: Vec<&str> = match &args.provider {
                Some(id) => {
                    if !providers::PROVIDER_IDS.contains(&id.as_str()) {
                        return Err(RuntimeError::invalid(format!(
                            "unknown provider '{id}'; expected ibm-quantum or aws-braket"
                        )));
                    }
                    vec![id.as_str()]
                }
                None => providers::PROVIDER_IDS.to_vec(),
            };
            let mut snapshots = Vec::new();
            let mut human = String::new();
            for id in ids {
                let snapshot = providers::discover_provider(
                    id,
                    args.config.as_deref(),
                    args.fixture.as_deref(),
                )?;
                human.push_str(&format!(
                    "{:<12} source={} evidence={} network_used={} auth_used={}\n",
                    id,
                    snapshot.source,
                    snapshot.evidence_class,
                    snapshot.network_used,
                    snapshot.auth_used
                ));
                snapshots.push(snapshot);
            }
            Ok(CommandOutput {
                human,
                json: serde_json::to_value(&snapshots)?,
            })
        }
        ProviderCommand::Plan(args) => {
            let config_path = require_provider_config(args.config.as_deref())?;
            let limits = Limits::default();
            let circuit = load_provider_circuit(&args.qasm, &limits)?;
            let options = provider_options(args, true)?;
            let value = providers::plan_provider(
                &config_path,
                &args.provider,
                &circuit,
                args.shots,
                args.seed.unwrap_or(0),
                &options,
            )?;
            let mut human = String::new();
            human.push_str(&format!(
                "provider plan: provider={} device={} kind={} execution={}\n",
                value
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or(&args.provider),
                value.get("device").and_then(Value::as_str).unwrap_or("?"),
                value
                    .get("device_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("?"),
                value
                    .get("execution")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            ));
            if let Some(cost) = value.get("cost") {
                human.push_str(&format!(
                    "cost: status={} estimated={} reservation={} (not an invoice)\n",
                    cost.get("status").and_then(Value::as_str).unwrap_or("?"),
                    cost.get("estimated_microusd")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "unknown".to_string()),
                    cost.get("reservation_microusd")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "0".to_string())
                ));
            }
            human.push_str("no authentication or provider network call was made\n");
            Ok(CommandOutput { human, json: value })
        }
        ProviderCommand::RunOffline(args) => {
            let config_path = require_provider_config(args.config.as_deref())?;
            let limits = Limits::default();
            let circuit = load_provider_circuit(&args.qasm, &limits)?;
            let options = provider_options(args, true)?;
            let run = providers::run_offline_provider(
                &config_path,
                &args.provider,
                &circuit,
                args.shots,
                args.seed.unwrap_or(0),
                &options,
            )?;
            let value = json!({
                "provider": run.provider,
                "device": run.device,
                "device_kind": run.device_kind,
                "offline_result": run.data,
                "outcome": run.outcome
            });
            let mut human = String::new();
            human.push_str(&format!(
                "provider offline run: {} device={} kind={} (local simulation, not hardware)\n",
                run.provider, run.device, run.device_kind
            ));
            if let ExecutionResult::Counts { counts } = &run.outcome.result {
                human.push_str(&format!("shots: {}\n", counts.shots));
                for (bits, count) in &counts.counts {
                    human.push_str(&format!("{bits} {count}\n"));
                }
            }
            Ok(CommandOutput { human, json: value })
        }
        ProviderCommand::Submit(args) => {
            let config_path = require_provider_config(args.config.as_deref())?;
            let limits = Limits::default();
            let circuit = load_provider_circuit(&args.qasm, &limits)?;
            let seed = args.seed.unwrap_or(0);
            if !args.arm_live {
                let options = provider_options(
                    &ProviderWorkArgs {
                        qasm: args.qasm.clone(),
                        provider: args.provider.clone(),
                        config: args.config.clone(),
                        offline_fixture: args.offline_fixture.clone(),
                        shots: args.shots,
                        seed: args.seed,
                        max_cost: args.max_cost.clone(),
                    },
                    true,
                )?;
                let plan = providers::plan_provider(
                    &config_path,
                    &args.provider,
                    &circuit,
                    args.shots,
                    seed,
                    &options,
                )?;
                let value = json!({
                    "dry_run": true,
                    "live_calls_made": false,
                    "provider": args.provider,
                    "plan": plan,
                    "note": "submission refused by default; use --arm-live with an explicit authorization file"
                });
                let human = format!(
                    "provider submit dry-run: {}; no job was submitted and no authentication was attempted\nuse --arm-live with an authorization file to enable a paid live submission\n",
                    args.provider
                );
                return Ok(CommandOutput { human, json: value });
            }
            let authorization_path = args.authorization.as_ref().ok_or_else(|| {
                RuntimeError::security(
                    "--arm-live requires --authorization with a versioned authorization document",
                )
            })?;
            let authorization = ProviderAuthorization::load(authorization_path)?;
            let cli_cap = parse_usd_micros(&args.max_cost)?;
            if cli_cap > authorization.max_cost_microusd {
                return Err(RuntimeError::budget(
                    "--max-cost exceeds the authorization ceiling",
                ));
            }
            let state_dir = args
                .state_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from(".qrt").join("provider-attempts"));
            let value = providers::submit_provider(
                &config_path,
                &args.provider,
                &circuit,
                args.shots,
                seed,
                args.offline_fixture.as_deref(),
                args.device.as_deref(),
                &authorization,
                &state_dir,
            )?;
            let human = format!(
                "provider live submission armed: provider={} result={}\n",
                args.provider, value
            );
            Ok(CommandOutput { human, json: value })
        }
        ProviderCommand::Reconcile(args) | ProviderCommand::Poll(args) => {
            let runtime = load_runtime(cli)?;
            let report = runtime.reconcile_job(&args.job)?;
            let human = format!(
                "provider reconcile: job={} status={} terminal={} unresolved={} late_result={}\n",
                args.job, report.status, report.terminal, report.unresolved, report.late_result
            );
            Ok(CommandOutput {
                human,
                json: serde_json::to_value(&report)?,
            })
        }
        ProviderCommand::Result(args) => {
            let runtime = load_runtime(cli)?;
            let report = runtime.reconcile_job(&args.job)?;
            let record = runtime.get_job(&args.job)?;
            let value = json!({
                "reconcile": report,
                "job": record,
            });
            let human = format!(
                "provider result: job={} state={} has_result={}\n",
                args.job,
                record.state.as_str(),
                record.result.is_some()
            );
            Ok(CommandOutput { human, json: value })
        }
        ProviderCommand::Cancel(args) => {
            let runtime = load_runtime(cli)?;
            let report = runtime.cancel_provider_job(&args.job)?;
            let human = format!(
                "provider cancel requested: job={} status={} (not proof of no charge)\n",
                args.job, report.status
            );
            Ok(CommandOutput {
                human,
                json: serde_json::to_value(&report)?,
            })
        }
    }
}

fn cmd_qea(cli: &Cli, args: &QeaArgs) -> Result<CommandOutput> {
    qrt_core::JobId::parse(args.job.clone())?;
    if args.tenant.is_empty() || args.tenant.len() > 128 {
        return Err(RuntimeError::invalid("tenant id is invalid"));
    }
    let runtime = load_runtime(cli)?;
    let qea = runtime.qea_job(&args.job, &args.tenant)?;
    qea.verify()?;
    let reconciliation = {
        let job = runtime.get_job(&args.job)?;
        let budget = runtime
            .store()
            .map(|store| store.provider_budget_entry(&args.job))
            .transpose()?
            .flatten();
        qrt_engine::reconcile_money(&qea, &job, budget.as_ref())
    };
    let human = format!(
        "{}reconciliation: reserved={} actual={} unknown_explicit={} consistent={}{}\n",
        qea.human_summary(),
        reconciliation.reserved_matches_job,
        reconciliation.actual_matches_ledger,
        reconciliation.unknown_is_explicit,
        reconciliation.consistent(),
        if reconciliation.issues.is_empty() {
            String::new()
        } else {
            format!(" issues={:?}", reconciliation.issues)
        }
    );
    let value = serde_json::json!({
        "qea": qea,
        "reconciliation": reconciliation,
    });
    Ok(CommandOutput { human, json: value })
}

fn cmd_router(command: &RouterCommand) -> Result<CommandOutput> {
    match command {
        RouterCommand::Replay { trace } => {
            let text = std::fs::read_to_string(trace)?;
            let record: qrt_engine::QeaRecord = serde_json::from_str(&text)?;
            record.verify()?;
            let replay = qrt_engine::replay(&record);
            let human = format!(
                "QEA {} job={} state={}\nhash_matches={} money_consistent={} stages_consistent={} issues={:?}\n",
                record.record_id,
                record.job_id,
                record.state,
                replay.hash_matches,
                replay.money_consistent,
                replay.stages_consistent,
                replay.issues
            );
            let value = serde_json::json!({"replay": replay, "record_id": record.record_id});
            Ok(CommandOutput { human, json: value })
        }
    }
}

fn cmd_model(command: &ModelCommand) -> Result<CommandOutput> {
    match command {
        ModelCommand::Status { state } => {
            let path = state
                .clone()
                .unwrap_or_else(|| PathBuf::from(".qrt").join("model_state.json"));
            if !path.exists() {
                let value = serde_json::json!({
                    "schema": "qrt-learning-status/1",
                    "state_path": path.to_string_lossy(),
                    "present": false,
                    "enabled": false,
                    "shadow": true,
                    "kill_switch": false,
                    "promoted": null,
                    "candidate": null,
                    "history": [],
                    "note": "No serialized LearningState exists; the deterministic baseline is active and learning is disabled."
                });
                let human = format!(
                    "learning state: absent ({})\nbaseline active; learning disabled by default\n",
                    path.display()
                );
                return Ok(CommandOutput { human, json: value });
            }
            let text = std::fs::read_to_string(&path)?;
            let state: qrt_engine::LearningState = serde_json::from_str(&text)?;
            let pipeline = qrt_engine::LearningPipeline::from_state(state)?;
            let state = pipeline.state();
            let promoted = state
                .promoted
                .as_ref()
                .map(|model| model.model_version.clone());
            let human = format!(
                "learning state: {}\nenabled={} shadow={} kill_switch={}\npromoted={:?} candidate={:?} history={} fallbacks={}/{}\n",
                path.display(),
                state.config.enabled,
                state.config.shadow_mode,
                state.config.kill_switch,
                promoted,
                state.candidate.as_ref().map(|model| model.model_version.clone()),
                state.history.len(),
                state.fallback_count,
                state.predict_count
            );
            Ok(CommandOutput {
                human,
                json: serde_json::json!({"schema": "qrt-learning-status/1", "state": state}),
            })
        }
        ModelCommand::Replay { state } => {
            let text = std::fs::read_to_string(state)?;
            let state_value: qrt_engine::LearningState = serde_json::from_str(&text)?;
            let pipeline = qrt_engine::LearningPipeline::from_state(state_value)?;
            let state = pipeline.state();
            let human = format!(
                "learning replay verified: observations={} promoted={:?} history={}\n",
                state.observations.len(),
                state
                    .promoted
                    .as_ref()
                    .map(|model| model.model_version.clone()),
                state.history.len()
            );
            Ok(CommandOutput {
                human,
                json: serde_json::json!({"schema": "qrt-learning-replay/1", "replayed": true, "state": state}),
            })
        }
    }
}

fn cmd_jobs(cli: &Cli, command: &JobsCommand) -> Result<CommandOutput> {
    let runtime = load_runtime(cli)?;
    match command {
        JobsCommand::List { limit } => {
            let jobs = runtime.list_jobs(*limit)?;
            let value = serde_json::to_value(&jobs)?;
            let mut human = String::new();
            for job in &jobs {
                human.push_str(&format!(
                    "{} {:<20} backend={:?} attempts={} result={} updated={}\n",
                    job.id, job.state, job.backend, job.attempts, job.has_result, job.updated_utc
                ));
            }
            if jobs.is_empty() {
                human.push_str("no jobs\n");
            }
            Ok(CommandOutput { human, json: value })
        }
        JobsCommand::Get { id } => {
            qrt_core::JobId::parse(id.clone())?;
            let record = runtime.get_job(id)?;
            let value = serde_json::to_value(&record)?;
            let mut human = String::new();
            human.push_str(&format!(
                "job {} state={} backend={:?} plan={:?}\ncreated={} updated={}\nattempts={:?}\n",
                record.id,
                record.state.as_str(),
                record.backend,
                record.plan_hash,
                qrt_engine::unix_to_rfc3339(record.created_unix),
                qrt_engine::unix_to_rfc3339(record.updated_unix),
                record.attempt_ids
            ));
            for event in &record.events {
                human.push_str(&format!(
                    "{:>3} {} {} -> {} ({}){}\n",
                    event.seq,
                    qrt_engine::unix_to_rfc3339(event.at_unix),
                    event
                        .from
                        .map(|s| s.as_str().to_string())
                        .unwrap_or_else(|| "none".to_string()),
                    event.to.as_str(),
                    event.reason,
                    event
                        .detail
                        .as_ref()
                        .map(|d| format!(": {d}"))
                        .unwrap_or_default()
                ));
            }
            if let Some(outcome) = &record.result {
                human.push_str(&format!(
                    "result: {} shots={} backend={}\n",
                    outcome.result.kind(),
                    outcome.provenance.completed_shots,
                    outcome.provenance.selected_backend
                ));
            }
            if let Some(error) = &record.error {
                human.push_str(&format!("error: {error}\n"));
            }
            Ok(CommandOutput { human, json: value })
        }
        JobsCommand::Explain { id, tenant } => cmd_qea(
            cli,
            &QeaArgs {
                job: id.clone(),
                tenant: tenant.clone(),
            },
        ),
        JobsCommand::Cancel { id } => {
            qrt_core::JobId::parse(id.clone())?;
            let state = runtime.cancel_job(id)?;
            let value = json!({"job_id": id, "state": state});
            let human = format!(
                "job {id} cancellation requested; state {}\n",
                state.as_str()
            );
            Ok(CommandOutput { human, json: value })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_usd_parser_is_exact() {
        assert_eq!(parse_usd_micros("0").unwrap(), 0);
        assert_eq!(parse_usd_micros("0.000001").unwrap(), 1);
        assert_eq!(parse_usd_micros("1.5").unwrap(), 1_500_000);
        assert_eq!(parse_usd_micros(".25").unwrap(), 250_000);
        assert!(parse_usd_micros("0.0000001").is_err());
        assert!(parse_usd_micros("-1").is_err());
        assert!(parse_usd_micros("abc").is_err());
    }

    #[test]
    fn policy_parser_rejects_unknown_modes() {
        let args = PolicyCommand {
            policy: None,
            mode: Some("quantum-teleport".to_string()),
            backend: "auto".to_string(),
            seed: None,
            max_memory_mb: None,
            max_wall_seconds: None,
            max_shots: None,
            max_provider_cost_usd: Some("0".to_string()),
            allow_approximation: false,
            allow_external_engines: false,
            backend_options: Vec::new(),
            objective: Some("min-time".to_string()),
            allocation: None,
            scope: None,
            cost_weight: None,
            time_weight: None,
            quality_weight: None,
            max_abs_error: None,
            min_quality_confidence: None,
            min_distinct_targets: None,
            max_distinct_targets: None,
            mixture_weights: None,
            redundancy_tolerance: None,
            redundancy_confidence: None,
            adaptive_epsilon: None,
            adaptive_confidence: None,
            adaptive_max_batches: None,
            adaptive_max_shots: None,
            parity_qubit: Vec::new(),
            failover_alternative: Vec::new(),
            max_parallelism: None,
        };
        assert!(build_policy(&args).is_err());
    }

    #[test]
    fn param_parser_is_typed() {
        let params = parse_params(&["theta=0.5".to_string()]).unwrap();
        assert_eq!(params["theta"], 0.5);
        assert!(parse_params(&["theta=NaN".to_string()]).is_err());
        assert!(parse_params(&["theta".to_string()]).is_err());
    }
}
