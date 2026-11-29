//! Local benchmark harness. Produces actual timing data with explicit
//! warmups/repetitions and records environment facts; it never fabricates runs.

use std::path::Path;
use std::time::Instant;

use serde_json::{json, Value};

use qrt_core::{CancelToken, Circuit, Gate, Limits, Result, RuntimeError};
use qrt_engine::request::{DesiredResult, EstimationMode, ExecutionRequest};
use qrt_engine::QrtRuntime;
use qrt_sim::{sample_stabilizer, sample_statevector, unitary_state, KernelMode};

use crate::CommandOutput;

struct Sample {
    name: String,
    category: String,
    config: Value,
    samples: Vec<f64>,
    metadata: Value,
}

impl Sample {
    fn into_json(self) -> Value {
        let median = median(&self.samples);
        let p95 = percentile(&self.samples, 0.95);
        json!({
            "name": self.name,
            "category": self.category,
            "config": self.config,
            "samples_seconds": self.samples,
            "median_seconds": median,
            "p95_seconds": p95,
            "metadata": self.metadata
        })
    }
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = ((sorted.len() as f64 * p).ceil() as usize).saturating_sub(1);
    sorted[index.min(sorted.len() - 1)]
}

fn timed<F>(warmups: usize, reps: usize, mut f: F) -> Result<Vec<f64>>
where
    F: FnMut() -> Result<()>,
{
    for _ in 0..warmups {
        f()?;
    }
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let start = Instant::now();
        f()?;
        samples.push(start.elapsed().as_secs_f64());
    }
    Ok(samples)
}

fn layered_circuit(n: usize, depth: usize) -> Circuit {
    let mut c = Circuit::new(n, 0);
    for layer in 0..depth {
        for q in 0..n {
            c.add_gate(Gate::H, &[q]).unwrap();
            c.add_rotation(
                Gate::Rz,
                q,
                qrt_core::Expr::constant(0.1 * (layer as f64 + 1.0) + q as f64 * 0.01).unwrap(),
            )
            .unwrap();
        }
        for q in 0..n.saturating_sub(1) {
            c.add_gate(Gate::Cx, &[q, q + 1]).unwrap();
        }
    }
    c
}

fn ghz(n: usize) -> Circuit {
    let mut c = Circuit::new(n, n);
    c.add_gate(Gate::H, &[0]).unwrap();
    for q in 1..n {
        c.add_gate(Gate::Cx, &[q - 1, q]).unwrap();
    }
    c.measure_all().unwrap();
    c
}

pub fn run(json_output: bool, suite: &str, output: &Path) -> Result<CommandOutput> {
    let (state_sizes, stabilizer_sizes, reps): (Vec<usize>, Vec<usize>, usize) = match suite {
        "quick" => (vec![4, 8, 12, 16], vec![16, 32, 64, 100], 10),
        "full" => (vec![4, 8, 12, 16, 20], vec![16, 32, 64, 100, 128], 10),
        other => {
            return Err(RuntimeError::invalid(format!(
                "unknown benchmark suite '{other}'; expected quick or full"
            )))
        }
    };
    let limits = Limits::default();
    let cancel = CancelToken::new();
    let mut samples: Vec<Sample> = Vec::new();

    for &n in &state_sizes {
        let depth = if n >= 16 { 4 } else { 8 };
        let circuit = layered_circuit(n, depth);
        let warmups = if n >= 16 { 1 } else { 3 };
        let timed_reps = if n >= 16 { 3 } else { reps };
        let values = timed(warmups, timed_reps, || {
            let state = unitary_state(&circuit, KernelMode::Optimized, &limits, &cancel)?;
            state.ensure_normalized(1e-9)?;
            Ok(())
        })?;
        samples.push(Sample {
            name: format!("statevector_prepare_{n}q"),
            category: "gate_kernel".to_string(),
            config: json!({"qubits": n, "depth": depth, "kernel": "optimized"}),
            samples: values,
            metadata: json!({"preflight_state_bytes": limits.state_vector_bytes(n)}),
        });
        let values = timed(1, 5, || {
            sample_statevector(
                &{
                    let mut c = circuit.clone();
                    c.clbits = n;
                    c.measure_all()?;
                    c
                },
                (1usize << n.min(16)).min(10_000) as u64,
                42,
                KernelMode::Optimized,
                &limits,
                &cancel,
            )?;
            Ok(())
        })?;
        samples.push(Sample {
            name: format!("statevector_sample_{n}q"),
            category: "sampling".to_string(),
            config: json!({"qubits": n, "shots": (1usize << n.min(16)).min(10_000)}),
            samples: values,
            metadata: json!({"notes": "terminal-measurement fast path when eligible"}),
        });
    }

    for &n in &stabilizer_sizes {
        let circuit = ghz(n);
        let values = timed(1, 5, || {
            sample_stabilizer(&circuit, 10, 7, &limits, &cancel)?;
            Ok(())
        })?;
        samples.push(Sample {
            name: format!("stabilizer_ghz_{n}q"),
            category: "stabilizer".to_string(),
            config: json!({"qubits": n, "shots": 10}),
            samples: values,
            metadata: json!({"notes": "exact Clifford path"}),
        });
    }

    let qasm = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nbit[2] c;\nh q[0];\ncx q[0], q[1];\nc = measure q;\n";
    let circuit = qrt_core::qasm::parse_qasm(qasm)?;
    let runtime = QrtRuntime::new(limits)?;
    let request = {
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots: 1000 });
        req.seed = Some(42);
        req
    };
    let values = timed(1, 10, || {
        let report = runtime.run(&circuit, &request)?;
        report.outcome.validate()?;
        Ok(())
    })?;
    samples.push(Sample {
        name: "end_to_end_bell_run".to_string(),
        category: "end_to_end".to_string(),
        config: json!({"shots": 1000, "seed": 42}),
        samples: values,
        metadata: json!({"includes": "parse was excluded; run includes plan, execute, serialize-ready result"}),
    });

    let planner_values = timed(1, 5, || {
        for _ in 0..20 {
            let _ = runtime.plan(&circuit, &request)?;
        }
        Ok(())
    })?;
    samples.push(Sample {
        name: "planner_20_plans".to_string(),
        category: "planner".to_string(),
        config: json!({"plans": 20}),
        samples: planner_values,
        metadata: json!({"notes": "pure planning; no jobs or dispatches"}),
    });

    let mut expect_circuit = Circuit::new(1, 0);
    expect_circuit.add_gate(Gate::H, &[0])?;
    let adaptive_request = ExecutionRequest::new(DesiredResult::Expectation {
        observable: qrt_core::PauliSum::parse("Z", 1, None)?,
        estimation: EstimationMode::Adaptive {
            epsilon: 0.1,
            confidence: 0.9,
            max_shots: 4096,
            min_shots: 64,
            max_looks: 8,
        },
    });
    let values = timed(1, 10, || {
        let report = runtime.run(&expect_circuit, &adaptive_request)?;
        report.outcome.validate()?;
        Ok(())
    })?;
    samples.push(Sample {
        name: "adaptive_expectation_z".to_string(),
        category: "adaptive".to_string(),
        config: json!({"epsilon": 0.1, "confidence": 0.9, "max_shots": 4096}),
        samples: values,
        metadata: json!({"notes": "Hoeffding prespecified looks; no variance adaptation"}),
    });

    let cpu_count = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(0);
    let report = json!({
        "schema": "qrt-bench/1",
        "suite": suite,
        "generated_utc": qrt_engine::unix_to_rfc3339(qrt_engine::now_unix()),
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "available_parallelism": cpu_count,
            "runtime_version": qrt_core::RUNTIME_VERSION,
            "compiler_version": qrt_engine::COMPILER_VERSION,
            "rng": qrt_sim::RNG_ALGORITHM,
            "asm_kernel": qrt_sim::asm_kernel::enabled(),
            "profile_note": "Run with the harness `bench` profile (release build) for reportable numbers."
        },
        "runs": samples.into_iter().map(|s| s.into_json()).collect::<Vec<_>>(),
        "limitations": [
            "Heuristic planner estimates are not asserted to be accurate by this suite.",
            "No GPU or hardware measurements are included.",
            "Laptop power/thermal state is uncontrolled; cross-run comparisons require care.",
            "Median/p95 for tiny repetition counts are descriptive, not high-confidence estimates."
        ]
    });
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    // Also write a curated summary under artifacts/benchmarks/summary when the
    // default output location is used.
    let summary = Path::new("artifacts/benchmarks/summary").join(format!("{suite}.json"));
    if let Some(parent) = summary.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&summary, serde_json::to_vec_pretty(&report)?);

    let mut human = String::new();
    human.push_str(&format!(
        "benchmark suite {suite} -> {}\n",
        output.display()
    ));
    if let Some(runs) = report["runs"].as_array() {
        for run in runs {
            human.push_str(&format!(
                "{:<28} median {:>10.6}s p95 {:>10.6}s\n",
                run["name"].as_str().unwrap_or("?"),
                run["median_seconds"].as_f64().unwrap_or(0.0),
                run["p95_seconds"].as_f64().unwrap_or(0.0)
            ));
        }
    }
    let _ = json_output;
    Ok(CommandOutput {
        human,
        json: report,
    })
}
