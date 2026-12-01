//! HR06 device/admission/latency/crossover probe on the real local GPU.
//!
//! The Python driver runs this in separate processes with different
//! environment variables (auto opt-in, workspace cap, unavailable Python) so
//! each admission decision is exercised without mutating a running runtime.

use std::sync::Arc;
use std::time::Instant;

use qrt_core::{Circuit, Expr, Gate, Limits};
use qrt_engine::backend::{Backend, ExecuteContext, LocalStateVectorBackend};
use qrt_engine::gpu::{gpu_workspace_bytes, GpuBackend, GpuDeviceFacts};
use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionRequest};
use qrt_engine::QrtRuntime;
use serde_json::{json, Value};

fn layered(qubits: usize, depth: usize, measured: bool) -> Circuit {
    let mut circuit = Circuit::new(qubits, if measured { qubits } else { 0 });
    for layer in 0..depth {
        for qubit in 0..qubits {
            circuit.add_gate(Gate::H, &[qubit]).unwrap();
            let angle = ((layer + 1) % 9) as f64 / 10.0 + (qubit % 5) as f64 / 100.0;
            circuit
                .add_rotation(Gate::Rz, qubit, Expr::constant(angle).unwrap())
                .unwrap();
        }
        for qubit in 0..qubits.saturating_sub(1) {
            circuit.add_gate(Gate::Cx, &[qubit, qubit + 1]).unwrap();
        }
    }
    if measured {
        circuit.measure_all().unwrap();
    }
    circuit
}

fn ghz(qubits: usize) -> Circuit {
    let mut circuit = Circuit::new(qubits, qubits);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    for qubit in 1..qubits {
        circuit.add_gate(Gate::Cx, &[qubit - 1, qubit]).unwrap();
    }
    circuit.measure_all().unwrap();
    circuit
}

fn request(backend: &str, desired: DesiredResult) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(desired);
    request.backend = BackendSelection::Id {
        id: backend.to_string(),
    };
    request.policy.backend_allowlist = vec![backend.to_string()];
    request
}

fn auto_request(desired: DesiredResult) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(desired);
    request.backend = BackendSelection::Auto;
    request
}

fn phase_l2(actual: &[[f64; 2]], expected: &[[f64; 2]]) -> f64 {
    let mut inner = (0.0f64, 0.0f64);
    for (a, b) in actual.iter().zip(expected.iter()) {
        inner.0 += a[0] * b[0] + a[1] * b[1];
        inner.1 += a[1] * b[0] - a[0] * b[1];
    }
    let magnitude = inner.0.hypot(inner.1);
    if magnitude < 1e-15 {
        return f64::INFINITY;
    }
    let (pr, pi) = (inner.0 / magnitude, inner.1 / magnitude);
    let mut sum = 0.0;
    for (a, b) in actual.iter().zip(expected.iter()) {
        let rr = a[0] * pr + a[1] * pi;
        let ri = a[1] * pr - a[0] * pi;
        sum += (rr - b[0]).powi(2) + (ri - b[1]).powi(2);
    }
    sum.sqrt()
}

fn state(outcome: &qrt_core::ExecutionOutcome) -> &Vec<[f64; 2]> {
    match &outcome.result {
        qrt_core::ExecutionResult::StateVector { state_vector } => &state_vector.amplitudes,
        _ => panic!("expected statevector"),
    }
}

fn counts(outcome: &qrt_core::ExecutionOutcome) -> &std::collections::BTreeMap<String, u64> {
    match &outcome.result {
        qrt_core::ExecutionResult::Counts { counts } => &counts.counts,
        _ => panic!("expected counts"),
    }
}

fn probe() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let facts: GpuDeviceFacts = match backend.probe_device() {
        Ok(facts) => facts,
        Err(error) => {
            return json!({"scenario": "probe", "pass": false, "error": error.to_string()})
        }
    };
    let mut rows = Vec::new();
    for qubits in [8usize, 16, 20, 22, 24] {
        let circuit = layered(qubits, 2, true);
        let request = request("local-gpu-statevector", DesiredResult::Counts { shots: 64 });
        let verdict = backend.admission(&circuit, &request, &limits);
        rows.push(json!({
            "qubits": qubits,
            "workspace_bytes": gpu_workspace_bytes(qubits),
            "warm_prediction_seconds": backend.latency_model().predict_seconds(
                qubits,
                circuit.instructions.len(),
                64,
                false
            ),
            "admission": verdict,
        }));
    }
    json!({
        "scenario": "probe",
        "pass": facts.device.contains("NVIDIA") && facts.free_memory_bytes > 0,
        "facts": facts,
        "latency_model": backend.latency_model(),
        "rows": rows,
    })
}

fn parity() -> Value {
    let limits = Limits::default();
    let gpu = GpuBackend::new(limits, qrt_engine::now_unix());
    let cpu = LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap();
    let mut statevector_rows = Vec::new();
    for qubits in [12usize, 16, 20] {
        let circuit = layered(qubits, if qubits <= 16 { 4 } else { 2 }, false);
        let gpu_context = ExecuteContext::new(42, "hr06-gpu", "hr06-plan");
        let cpu_context = ExecuteContext::new(42, "hr06-cpu", "hr06-plan");
        let gpu_outcome = gpu
            .execute(
                &circuit,
                &request("local-gpu-statevector", DesiredResult::StateVector),
                &gpu_context,
            )
            .expect("gpu statevector");
        let cpu_outcome = cpu
            .execute(
                &circuit,
                &request("local-statevector", DesiredResult::StateVector),
                &cpu_context,
            )
            .expect("cpu statevector");
        let diff = phase_l2(state(&gpu_outcome), state(&cpu_outcome));
        statevector_rows.push(json!({
            "qubits": qubits,
            "amplitudes": state(&gpu_outcome).len(),
            "phase_l2": diff,
            "pass": diff <= 1e-9,
        }));
    }
    let mut count_rows = Vec::new();
    for qubits in [20usize, 22] {
        let circuit = ghz(qubits);
        let gpu_context = ExecuteContext::new(7, "hr06-gpu-counts", "hr06-plan");
        let gpu_outcome = gpu
            .execute(
                &circuit,
                &request(
                    "local-gpu-statevector",
                    DesiredResult::Counts { shots: 512 },
                ),
                &gpu_context,
            )
            .expect("gpu ghz counts");
        let gpu_counts = counts(&gpu_outcome);
        let valid = gpu_counts
            .keys()
            .all(|key| key == &"0".repeat(qubits) || key == &"1".repeat(qubits))
            && gpu_counts.values().sum::<u64>() == 512;
        let cpu_result = if qubits <= 23 {
            let cpu = LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap();
            let context = ExecuteContext::new(7, "hr06-cpu-counts", "hr06-plan");
            cpu.execute(
                &circuit,
                &request("local-statevector", DesiredResult::Counts { shots: 512 }),
                &context,
            )
            .ok()
        } else {
            None
        };
        let cpu_valid = cpu_result.as_ref().map(|outcome| {
            counts(outcome)
                .keys()
                .all(|key| key == &"0".repeat(qubits) || key == &"1".repeat(qubits))
        });
        count_rows.push(json!({
            "qubits": qubits,
            "gpu_keys": gpu_counts.keys().cloned().collect::<Vec<_>>(),
            "gpu_total": gpu_counts.values().sum::<u64>(),
            "gpu_valid": valid,
            "cpu_supported": cpu_result.is_some(),
            "cpu_valid": cpu_valid,
            "pass": valid && cpu_valid != Some(false),
        }));
    }
    let largest = {
        let qubits = 24usize;
        let circuit = ghz(qubits);
        let context = ExecuteContext::new(9, "hr06-gpu-24", "hr06-plan");
        match gpu.execute(
            &circuit,
            &request("local-gpu-statevector", DesiredResult::Counts { shots: 32 }),
            &context,
        ) {
            Ok(outcome) => {
                let map = counts(&outcome);
                json!({
                    "qubits": qubits,
                    "ok": true,
                    "total": map.values().sum::<u64>(),
                    "keys": map.keys().cloned().collect::<Vec<_>>(),
                    "workspace_bytes": gpu_workspace_bytes(qubits),
                })
            }
            Err(error) => json!({"qubits": qubits, "ok": false, "error": error.to_string()}),
        }
    };
    let pass = statevector_rows
        .iter()
        .all(|row| row.get("pass") == Some(&Value::Bool(true)))
        && count_rows
            .iter()
            .all(|row| row.get("pass") == Some(&Value::Bool(true)))
        && largest.get("ok") == Some(&Value::Bool(true));
    json!({
        "scenario": "parity",
        "pass": pass,
        "statevector": statevector_rows,
        "counts": count_rows,
        "largest_gpu_only": largest,
    })
}

fn selection() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let facts = match backend.probe_device() {
        Ok(facts) => facts,
        Err(error) => {
            return json!({"scenario": "selection", "pass": false, "error": error.to_string()})
        }
    };
    let runtime = QrtRuntime::new(limits).unwrap();
    let mut rows = Vec::new();
    for qubits in [8usize, 20] {
        let circuit = layered(qubits, 4, true);
        let request = auto_request(DesiredResult::Counts { shots: 64 });
        match runtime.plan(&circuit, &request) {
            Ok(plan) => rows.push(json!({
                "qubits": qubits,
                "selected": plan.backend,
                "method": plan.method.as_str(),
                "estimated_seconds": plan.resource.estimated_cpu_seconds,
                "reserved_memory_bytes": plan.reservation.memory_bytes,
                "alternatives": plan.alternatives.iter().map(|candidate| json!({
                    "backend": candidate.backend,
                    "eligible": candidate.eligible,
                    "estimated_seconds": candidate.estimated_total_seconds,
                    "reason": candidate.rejection_reason,
                })).collect::<Vec<_>>(),
            })),
            Err(error) => rows.push(json!({
                "qubits": qubits,
                "error": error.to_string(),
                "kind": format!("{:?}", error.kind),
            })),
        }
    }
    let mut forced = request("local-gpu-statevector", DesiredResult::Counts { shots: 64 });
    forced.policy.max_memory_bytes = Some(4 * 1024 * 1024 * 1024);
    let forced_row = match runtime.plan(&layered(20, 4, true), &forced) {
        Ok(plan) => json!({
            "selected": plan.backend,
            "method": plan.method.as_str(),
            "estimated_seconds": plan.resource.estimated_cpu_seconds,
            "reserved_memory_bytes": plan.reservation.memory_bytes,
        }),
        Err(error) => json!({"error": error.to_string(), "kind": format!("{:?}", error.kind)}),
    };
    let auto_flag = std::env::var("QRT_GPU_AUTO").ok();
    let auto_pass = auto_flag.as_deref() == Some("1")
        && rows.len() == 2
        && rows
            .iter()
            .all(|row| row.get("selected").and_then(Value::as_str) == Some("local-statevector"));
    let forced_pass =
        forced_row.get("selected").and_then(Value::as_str) == Some("local-gpu-statevector");
    json!({
        "scenario": "selection",
        "pass": auto_pass && forced_pass,
        "auto_kept_cpu": auto_pass,
        "forced_selected_gpu": forced_pass,
        "auto_flag": auto_flag,
        "facts": facts,
        "rows": rows,
        "forced": forced_row,
    })
}

fn insufficient() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = layered(20, 2, true);
    let request = request("local-gpu-statevector", DesiredResult::Counts { shots: 16 });
    let verdict = backend.admission(&circuit, &request, &limits);
    let executed = backend.execute(
        &circuit,
        &request,
        &ExecuteContext::new(1, "hr06-insufficient", "hr06-plan"),
    );
    let error = executed.err().map(|error| {
        json!({
            "kind": format!("{:?}", error.kind),
            "message": error.message,
        })
    });
    json!({
        "scenario": "insufficient",
        "pass": verdict.supported && verdict.available && !verdict.admitted
            && error.as_ref().and_then(|e| e.get("kind")).and_then(Value::as_str) == Some("Budget"),
        "admission": verdict,
        "error": error,
        "workspace_exceeds_cap": verdict.workspace_bytes
            .zip(verdict.max_workspace_bytes)
            .map(|(workspace, cap)| workspace > cap),
    })
}

fn unavailable() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = layered(8, 2, true);
    let request = request("local-gpu-statevector", DesiredResult::Counts { shots: 16 });
    let executed = backend.execute(
        &circuit,
        &request,
        &ExecuteContext::new(1, "hr06-unavailable", "hr06-plan"),
    );
    let error = executed.err().map(|error| {
        json!({
            "kind": format!("{:?}", error.kind),
            "message": error.message,
        })
    });
    json!({
        "scenario": "unavailable",
        "pass": error.as_ref().and_then(|e| e.get("kind")).and_then(Value::as_str)
            == Some("BackendUnavailable"),
        "availability": backend.availability(),
        "error": error,
    })
}

fn warm_repeated() -> Value {
    let limits = Limits::default();
    let backend = Arc::new(GpuBackend::new(limits, qrt_engine::now_unix()));
    let circuit = Arc::new(layered(20, 4, true));
    let mut samples = Vec::new();
    for index in 0..12usize {
        let backend = backend.clone();
        let circuit = circuit.clone();
        let started = Instant::now();
        let context = ExecuteContext::new(100 + index as u64, format!("hr06-warm-{index}"), "hr06");
        let outcome = backend.execute(
            &circuit,
            &request(
                "local-gpu-statevector",
                DesiredResult::Counts { shots: 100 },
            ),
            &context,
        );
        samples.push(json!({
            "index": index,
            "ok": outcome.is_ok(),
            "seconds": started.elapsed().as_secs_f64(),
            "error": outcome.err().map(|error| error.to_string()),
        }));
    }
    let good: Vec<f64> = samples
        .iter()
        .filter_map(|sample| sample.get("seconds").and_then(Value::as_f64))
        .collect();
    let first = good.first().copied().unwrap_or(0.0);
    let warm: Vec<f64> = good.iter().skip(1).copied().collect();
    let median = if warm.is_empty() {
        0.0
    } else {
        let mut sorted = warm.clone();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    };
    let p95_index = if warm.is_empty() {
        0
    } else {
        ((warm.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(warm.len() - 1)
    };
    let mut sorted = warm.clone();
    sorted.sort_by(f64::total_cmp);
    let p95 = sorted.get(p95_index).copied().unwrap_or(0.0);
    json!({
        "scenario": "warm_repeated",
        "pass": samples.iter().all(|sample| sample.get("ok") == Some(&Value::Bool(true))),
        "first_seconds": first,
        "warm_median_seconds": median,
        "warm_p95_seconds": p95,
        "warm_samples": warm,
        "first_to_warm_speedup": if median > 0.0 { first / median } else { 0.0 },
        "samples": samples,
    })
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn crossover() -> Value {
    let limits = Limits::default();
    let gpu = GpuBackend::new(limits, qrt_engine::now_unix());
    let cpu = LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap();
    let mut rows = Vec::new();
    for qubits in [8usize, 12, 16, 20, 22] {
        let depth = match qubits {
            8 | 12 => 4,
            16 => 3,
            _ => 2,
        };
        let circuit = layered(qubits, depth, true);
        let desired = DesiredResult::Counts { shots: 100 };
        let gpu_request = request("local-gpu-statevector", desired.clone());
        let cpu_request = request("local-statevector", desired);
        // Warm both paths, then alternate paired samples to reduce drift.
        let _ = gpu.execute(
            &circuit,
            &gpu_request,
            &ExecuteContext::new(1, "hr06-crossover-warm-gpu", "hr06"),
        );
        let _ = cpu.execute(
            &circuit,
            &cpu_request,
            &ExecuteContext::new(1, "hr06-crossover-warm-cpu", "hr06"),
        );
        let mut gpu_times = Vec::new();
        let mut cpu_times = Vec::new();
        for index in 0..5usize {
            let started = Instant::now();
            let gpu_result = gpu.execute(
                &circuit,
                &gpu_request,
                &ExecuteContext::new(10 + index as u64, format!("hr06-gpu-{index}"), "hr06"),
            );
            gpu_times.push(started.elapsed().as_secs_f64());
            let started = Instant::now();
            let cpu_result = cpu.execute(
                &circuit,
                &cpu_request,
                &ExecuteContext::new(10 + index as u64, format!("hr06-cpu-{index}"), "hr06"),
            );
            cpu_times.push(started.elapsed().as_secs_f64());
            if gpu_result.is_err() || cpu_result.is_err() {
                break;
            }
        }
        let gpu_p50 = median(&mut gpu_times.clone());
        let cpu_p50 = median(&mut cpu_times.clone());
        rows.push(json!({
            "qubits": qubits,
            "depth": depth,
            "gpu_samples": gpu_times,
            "cpu_samples": cpu_times,
            "gpu_p50_seconds": gpu_p50,
            "cpu_p50_seconds": cpu_p50,
            "gpu_over_cpu": if cpu_p50 > 0.0 { gpu_p50 / cpu_p50 } else { 0.0 },
            "gpu_wins": gpu_p50 < cpu_p50,
        }));
    }
    let crossover = rows
        .iter()
        .find(|row| row.get("gpu_wins") == Some(&Value::Bool(true)))
        .and_then(|row| row.get("qubits").and_then(Value::as_u64));
    json!({
        "scenario": "crossover",
        "pass": rows.iter().all(|row| {
            row.get("gpu_p50_seconds").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                && row.get("cpu_p50_seconds").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
        }),
        "rows": rows,
        "measured_crossover_qubits": crossover,
        "note": "Warm persistent GPU vs warm in-process native CPU, same compiled circuit and shots. No crossover is invented when none is measured.",
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let scenario = args
        .iter()
        .position(|value| value == "--scenario")
        .and_then(|index| args.get(index + 1))
        .cloned()
        .unwrap_or_else(|| "probe".to_string());
    let value = match scenario.as_str() {
        "probe" => probe(),
        "parity" => parity(),
        "selection" => selection(),
        "insufficient" => insufficient(),
        "unavailable" => unavailable(),
        "warm_repeated" => warm_repeated(),
        "crossover" => crossover(),
        other => json!({"scenario": other, "pass": false, "error": "unknown scenario"}),
    };
    let pass = value.get("pass").and_then(Value::as_bool) == Some(true);
    let document = json!({
        "schema": "qrt-hr06-admission/1",
        "ok": pass,
        "scenario": scenario,
        "environment": {
            "auto": std::env::var("QRT_GPU_AUTO").ok(),
            "max_workspace_mb": std::env::var("QRT_GPU_MAX_WORKSPACE_MB").ok(),
            "python": std::env::var("QRT_GPU_PYTHON").ok(),
            "idle_seconds": std::env::var("QRT_GPU_IDLE_SECS").ok(),
        },
        "result": value,
    });
    println!("{}", serde_json::to_string_pretty(&document).unwrap());
    std::process::exit(if pass { 0 } else { 1 });
}
