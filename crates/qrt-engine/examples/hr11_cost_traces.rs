//! HR11 local cost-trace measurement. Emits actual warm in-process timing rows
//! for the HR03 workload families plus typed backend profiles and a synthetic
//! price-fixture arithmetic check. No provider or live QPU work is performed.

use std::time::Instant;

use qrt_core::{Circuit, Gate, Limits, PauliSum};
use qrt_engine::adaptive_eval::DatasetSplit;
use qrt_engine::request::{BackendSelection, DesiredResult, EstimationMode, ExecutionRequest};
use qrt_engine::{
    BackendCapabilities, CostSource, CostTrace, CostTraceSet, QrtRuntime, COST_TRACE_SCHEMA_VERSION,
};
use serde_json::json;

fn ghz(n: usize) -> Circuit {
    let mut circuit = Circuit::new(n, n);
    circuit.add_gate(Gate::H, &[0]).expect("gate");
    for q in 1..n {
        circuit.add_gate(Gate::Cx, &[q - 1, q]).expect("gate");
    }
    circuit.measure_all().expect("measure");
    circuit
}

fn bell_unitary() -> Circuit {
    let mut circuit = Circuit::new(2, 0);
    circuit.add_gate(Gate::H, &[0]).expect("gate");
    circuit.add_gate(Gate::Cx, &[0, 1]).expect("gate");
    circuit
}

struct Workload {
    family: &'static str,
    method: &'static str,
    backend: &'static str,
    qubits: u32,
    gates: u32,
    terms: u32,
    shots: u64,
    circuit: Circuit,
    request: ExecutionRequest,
    repetitions: usize,
}

fn counts_request(shots: u64, backend: &str, allow_approximation: bool) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.seed = Some(20261130);
    request.backend = BackendSelection::Id {
        id: backend.to_string(),
    };
    request.policy.allow_approximation = allow_approximation;
    request
}

fn workloads() -> Vec<Workload> {
    let mut rows = Vec::new();
    for (family, qubits, shots, repetitions) in [
        ("bell-counts-2q-1000", 2usize, 1000u64, 48usize),
        ("ghz-counts-8q-500", 8, 500, 48),
        ("ghz-counts-12q-500", 12, 500, 48),
        ("ghz-counts-16q-500", 16, 500, 48),
        ("ghz-counts-20q-100", 20, 100, 32),
    ] {
        rows.push(Workload {
            family,
            method: "optimized-statevector",
            backend: "local-statevector",
            qubits: qubits as u32,
            gates: qubits.saturating_sub(1) as u32,
            terms: 1,
            shots,
            circuit: ghz(qubits),
            request: counts_request(shots, "local-statevector", false),
            repetitions,
        });
    }
    for (family, qubits, repetitions) in [
        ("stabilizer-ghz-16q-10", 16usize, 48usize),
        ("stabilizer-ghz-32q-10", 32, 48),
    ] {
        rows.push(Workload {
            family,
            method: "stabilizer",
            backend: "local-stabilizer",
            qubits: qubits as u32,
            gates: qubits.saturating_sub(1) as u32,
            terms: 1,
            shots: 10,
            circuit: ghz(qubits),
            request: counts_request(10, "local-stabilizer", false),
            repetitions,
        });
    }
    let mut exact = ExecutionRequest::new(DesiredResult::Expectation {
        observable: PauliSum::parse("ZZ", 2, None).expect("observable"),
        estimation: EstimationMode::Exact,
    });
    exact.seed = Some(20261130);
    exact.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    rows.push(Workload {
        family: "estimate-exact-bell-zz",
        method: "optimized-statevector",
        backend: "local-statevector",
        qubits: 2,
        gates: 2,
        terms: 1,
        shots: 1,
        circuit: bell_unitary(),
        request: exact,
        repetitions: 48,
    });
    let mut adaptive = ExecutionRequest::new(DesiredResult::Expectation {
        observable: PauliSum::parse("ZZ", 2, None).expect("observable"),
        estimation: EstimationMode::Adaptive {
            epsilon: 0.2,
            confidence: 0.95,
            max_shots: 512,
            min_shots: 64,
            max_looks: 8,
        },
    });
    adaptive.seed = Some(20261130);
    adaptive.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    rows.push(Workload {
        family: "estimate-adaptive-bell-zz-512",
        method: "optimized-statevector",
        backend: "local-statevector",
        qubits: 2,
        gates: 2,
        terms: 1,
        shots: 512,
        circuit: bell_unitary(),
        request: adaptive,
        repetitions: 48,
    });
    let mut noise_request = counts_request(100, "local-aer-noise", true);
    noise_request
        .backend_options
        .insert("noise_model".to_string(), "depolarizing".to_string());
    noise_request
        .backend_options
        .insert("p".to_string(), "0.1".to_string());
    rows.push(Workload {
        family: "noise-bell-2q-100",
        method: "aer-noise",
        backend: "local-aer-noise",
        qubits: 2,
        gates: 2,
        terms: 1,
        shots: 100,
        circuit: ghz(2),
        request: noise_request,
        repetitions: 32,
    });
    rows.push(Workload {
        family: "mps-ghz-4q-100",
        method: "aer-mps",
        backend: "local-aer-mps",
        qubits: 4,
        gates: 3,
        terms: 1,
        shots: 100,
        circuit: ghz(4),
        request: counts_request(100, "local-aer-mps", true),
        repetitions: 32,
    });
    rows.push(Workload {
        family: "gpu-counts-8q-100",
        method: "cuda-statevector",
        backend: "local-gpu-statevector",
        qubits: 8,
        gates: 7,
        terms: 1,
        shots: 100,
        circuit: ghz(8),
        request: counts_request(100, "local-gpu-statevector", false),
        repetitions: 32,
    });
    rows
}

fn split_for(index: usize, total: usize) -> DatasetSplit {
    let train_end = (total * 50 / 100).max(3);
    let validation_end = (total * 80 / 100).max(train_end + 3);
    if index < train_end {
        DatasetSplit::Train
    } else if index < validation_end {
        DatasetSplit::Validation
    } else {
        DatasetSplit::Holdout
    }
}

fn main() {
    let limits = Limits::default();
    let runtime = QrtRuntime::new(limits).expect("runtime");
    let now = qrt_engine::now_unix();
    let mut traces = Vec::new();
    let mut skipped = Vec::new();
    let mut workload_summaries = Vec::new();
    for workload in workloads() {
        match runtime.run(&workload.circuit, &workload.request) {
            Ok(report) => {
                report.outcome.validate().expect("valid outcome");
            }
            Err(error) => {
                skipped.push(json!({
                    "family": workload.family,
                    "backend": workload.backend,
                    "reason": error.message,
                    "kind": format!("{:?}", error.kind),
                }));
                continue;
            }
        }
        let mut samples = Vec::with_capacity(workload.repetitions);
        for _ in 0..workload.repetitions {
            let started = Instant::now();
            match runtime.run(&workload.circuit, &workload.request) {
                Ok(report) => {
                    report.outcome.validate().expect("valid outcome");
                    samples.push(started.elapsed().as_secs_f64());
                }
                Err(error) => {
                    skipped.push(json!({
                        "family": workload.family,
                        "backend": workload.backend,
                        "reason": error.message,
                        "kind": format!("{:?}", error.kind),
                    }));
                    break;
                }
            }
        }
        if samples.len() != workload.repetitions {
            continue;
        }
        let total = samples.len();
        for (index, seconds) in samples.iter().enumerate() {
            traces.push(CostTrace {
                workload_family: workload.family.to_string(),
                backend: workload.backend.to_string(),
                method: workload.method.to_string(),
                qubits: workload.qubits,
                gates: workload.gates,
                terms: workload.terms,
                shots: workload.shots,
                measured_seconds: *seconds,
                measured_cost_microusd: Some(0),
                source: CostSource::ActualLocal,
                split: split_for(index, total),
                timestamp_unix: now,
            });
        }
        let mut sorted = samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        workload_summaries.push(json!({
            "family": workload.family,
            "backend": workload.backend,
            "method": workload.method,
            "samples": total,
            "p50_seconds": sorted[total / 2],
            "min_seconds": sorted[0],
            "max_seconds": sorted[total - 1],
        }));
    }

    let profiles = runtime.registry().backend_profiles(1000, now);
    let candidate_analysis = qrt_engine::analyze(&ghz(8), &limits).expect("candidate analysis");
    let candidate_features = profiles
        .iter()
        .map(|profile| profile.capabilities.candidate_features(&candidate_analysis))
        .collect::<Vec<_>>();
    let mut fixture = BackendCapabilities::mock_with_id("fixture-price", 100, 7, 0.5, 8, 10_000);
    fixture.cost.fixed_microusd = Some(1000);
    fixture.cost.per_shot_microusd = Some(3);
    fixture.cost.minimum_microusd = Some(2000);
    fixture.cost.shot_granularity = Some(100);
    let fixture_quotes = [101u64, 1000u64, 0u64]
        .into_iter()
        .map(|shots| {
            json!({
                "shots": shots,
                "quote": fixture.price_quote(shots),
                "fresh": fixture.price_is_fresh(now),
            })
        })
        .collect::<Vec<_>>();
    let mut unknown = fixture.clone();
    unknown.cost.per_shot_microusd = None;
    let unknown_quote = json!({
        "quote": unknown.price_quote(1000),
        "note": "unknown per-shot component must stay unknown, never zero",
    });

    let trace_set = CostTraceSet {
        schema_version: COST_TRACE_SCHEMA_VERSION,
        generated_utc: qrt_engine::unix_to_rfc3339(now),
        provenance: "Warm in-process QRT runtime job wall times on the local host. Planner cache enabled, same frozen request per family. No provider, cloud, paid resource or QPU was used. Local provider fee is explicit zero; electricity/equipment cost is excluded. GPU/Aer rows exist only when the local bridge executed.".to_string(),
        environment: json!({
            "runtime_version": qrt_core::RUNTIME_VERSION,
            "compiler_version": qrt_engine::COMPILER_VERSION,
            "rng": qrt_sim::RNG_ALGORITHM,
            "asm_kernel": qrt_sim::asm_kernel::enabled(),
            "available_parallelism": std::thread::available_parallelism().map(|v| v.get()).unwrap_or(0),
            "seed": 20261130,
            "scope": "warm_in_process_job_wall",
            "split_rule": "per-family repetition split: first 50% train, next 30% validation/calibration, remaining 20% holdout",
        }),
        skipped,
        traces,
    };
    let output = json!({
        "schema": "qrt-hr11-traces/1",
        "generated_utc": qrt_engine::unix_to_rfc3339(now),
        "trace_set": trace_set,
        "workloads": workload_summaries,
        "profiles": profiles,
        "candidate_features": candidate_features,
        "price_fixtures": {
            "fixture": fixture,
            "quotes": fixture_quotes,
            "unknown": unknown_quote,
        },
        "limitations": [
            "Warm in-process measurements on one uncontrolled Windows laptop; not a provider queue or hardware latency model.",
            "Provider fixture metadata is offline/synthetic and is not live QPU calibration.",
            "GPU rows are local CuPy/CUDA execution when available, not a hardware-fidelity claim.",
            "Per-family repetition splits share a workload family; distribution shift is reported rather than hidden."
        ]
    });
    println!("{}", serde_json::to_string_pretty(&output).expect("json"));
}
