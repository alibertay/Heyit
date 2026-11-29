mod bench;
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
use qrt_engine::request::{
    BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionPolicy,
    ExecutionRequest, PlanObjective,
};
use qrt_engine::QrtRuntime;

#[derive(Debug, Parser)]
#[command(
    name = "qrt",
    version,
    about = "QRT — local quantum runtime with explainable planning and typed results",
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
    /// Run the local benchmark suite and write a JSON report
    Benchmark {
        #[arg(long, default_value = "quick")]
        suite: String,
        #[arg(long, default_value = "artifacts/benchmarks/quick.json")]
        output: PathBuf,
    },
    /// Start the local HTTP service (loopback by default)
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
            help = "Allow non-loopback binding only with QRT_SERVER_TOKEN set"
        )]
        allow_remote: bool,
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
    #[arg(long, default_value = "simulation")]
    mode: String,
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
        default_value = "0",
        help = "Exact decimal USD cap for provider spend"
    )]
    max_provider_cost_usd: String,
    #[arg(long)]
    allow_approximation: bool,
    #[arg(long = "backend-option", value_name = "KEY=VALUE")]
    backend_options: Vec<String>,
    #[arg(long, default_value = "min-time")]
    objective: String,
}

#[derive(Debug, Args)]
struct PlanCommand {
    #[command(flatten)]
    qasm: QasmCommand,
    #[command(flatten)]
    policy: PolicyCommand,
    #[arg(long, default_value_t = 1000)]
    shots: u64,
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
    Cancel {
        id: String,
    },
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
        Commands::Backends { command } => match command {
            BackendsCommand::List => cmd_backends(cli),
        },
        Commands::Analyze(cmd) => cmd_analyze(cli, cmd),
        Commands::Plan(cmd) => cmd_plan(cli, cmd),
        Commands::Run(cmd) => cmd_run(cli, cmd),
        Commands::Estimate(cmd) => cmd_estimate(cli, cmd),
        Commands::Jobs { command } => cmd_jobs(cli, command),
        Commands::Benchmark { suite, output } => bench::run(cli.json, suite, output),
        Commands::OracleStatevectors { input } => cmd_oracle_statevectors(input),
        Commands::OracleCounts { input } => cmd_oracle_counts(input),
        Commands::Serve {
            listen,
            workers,
            queue_capacity,
            max_memory_mb,
            allow_remote,
        } => {
            let runtime = load_runtime(cli)?;
            let config = ServiceConfig {
                workers: *workers,
                queue_capacity: *queue_capacity,
                max_memory_bytes: max_memory_mb
                    .checked_mul(1024 * 1024)
                    .ok_or_else(|| RuntimeError::invalid("max memory is too large"))?,
                max_cost_microusd: 0,
            };
            let service = JobService::new(Arc::new(runtime), config)?;
            server::serve(service, listen, *allow_remote, cli.json)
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

fn build_policy(args: &PolicyCommand) -> Result<ExecutionPolicy> {
    let mode = match args.mode.as_str() {
        "simulation" => ExecutionModePolicy::Simulation,
        "hardware" => ExecutionModePolicy::Hardware,
        "either" => ExecutionModePolicy::Either,
        other => {
            return Err(RuntimeError::invalid(format!(
                "unknown mode '{other}'; expected simulation, hardware or either"
            )))
        }
    };
    let objective = match args.objective.as_str() {
        "min-time" | "time" => PlanObjective::MinTime,
        "min-cost" | "cost" => PlanObjective::MinCost,
        other => {
            return Err(RuntimeError::invalid(format!(
                "unknown objective '{other}'; expected min-time or min-cost"
            )))
        }
    };
    let max_memory = match args.max_memory_mb {
        Some(mb) => Some(
            mb.checked_mul(1024 * 1024)
                .ok_or_else(|| RuntimeError::budget("max memory is too large"))?,
        ),
        None => None,
    };
    Ok(ExecutionPolicy {
        mode,
        backend_allowlist: Vec::new(),
        max_wall_seconds: args.max_wall_seconds,
        max_memory_bytes: max_memory,
        max_shots: args.max_shots,
        max_provider_cost_microusd: Some(parse_usd_micros(&args.max_provider_cost_usd)?),
        allow_approximation: args.allow_approximation,
        objective,
    })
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
            "optional {:<20} {} — {}\n",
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

fn cmd_backends(cli: &Cli) -> Result<CommandOutput> {
    let runtime = QrtRuntime::new(Limits::default())?;
    let backends = runtime.backends();
    let optional = qrt_engine::discover_optional();
    let value = json!({
        "backends": backends,
        "optional": optional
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
    human.push_str(&format!("reason: {}\n", prepared.plan.decision_reason));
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
    let request = build_request(desired, &cmd.policy, &cmd.qasm.params, &cmd.policy.backend)?;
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
            mode: "quantum-teleport".to_string(),
            backend: "auto".to_string(),
            seed: None,
            max_memory_mb: None,
            max_wall_seconds: None,
            max_shots: None,
            max_provider_cost_usd: "0".to_string(),
            allow_approximation: false,
            backend_options: Vec::new(),
            objective: "min-time".to_string(),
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
