//! HR05 real-GPU integration probe for the persistent framed-IPC worker.
//!
//! Scenarios are intentionally separate so the Python driver can choose the
//! environment (timeouts, queue bounds, idle timeout) and collect raw JSON.
//! The probe uses the public `Backend` trait exactly like the runtime does.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use qrt_core::{CancelToken, Circuit, ExecutionOutcome, ExecutionResult, Expr, Gate, Limits};
use qrt_engine::backend::{Backend, ExecuteContext, LocalStateVectorBackend};
use qrt_engine::gpu::GpuBackend;
use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionRequest};
use serde_json::{json, Value};

fn layered_circuit(qubits: usize, depth: usize, measured: bool) -> Circuit {
    let mut circuit = Circuit::new(qubits, if measured { qubits } else { 0 });
    for layer in 0..depth {
        for qubit in 0..qubits {
            circuit.add_gate(Gate::H, &[qubit]).unwrap();
            let angle = ((layer + 1) % 9) as f64 / 10.0 + (qubit % 7) as f64 / 100.0;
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

fn ghz_circuit(qubits: usize) -> Circuit {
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

fn execute(
    backend: &GpuBackend,
    circuit: &Circuit,
    desired: DesiredResult,
    seed: u64,
) -> qrt_core::Result<ExecutionOutcome> {
    let request = request("local-gpu-statevector", desired);
    let context = ExecuteContext::new(seed, format!("hr05-{seed}"), "hr05-plan");
    backend.execute(circuit, &request, &context)
}

fn notes_value(outcome: &ExecutionOutcome, key: &str) -> Option<String> {
    outcome
        .provenance
        .notes
        .iter()
        .find(|note| note.starts_with(key))
        .cloned()
}

fn worker_pid_from_notes(outcome: &ExecutionOutcome) -> Option<u64> {
    let note = notes_value(outcome, "GPU worker pid=")?;
    note.trim_start_matches("GPU worker pid=").parse().ok()
}

fn context_from_notes(outcome: &ExecutionOutcome) -> Option<String> {
    notes_value(outcome, "GPU worker context_id=").map(|note| {
        note.trim_start_matches("GPU worker context_id=")
            .to_string()
    })
}

fn counts(outcome: &ExecutionOutcome) -> Option<&BTreeMap<String, u64>> {
    match &outcome.result {
        ExecutionResult::Counts { counts } => Some(&counts.counts),
        _ => None,
    }
}

fn state(outcome: &ExecutionOutcome) -> Option<&Vec<[f64; 2]>> {
    match &outcome.result {
        ExecutionResult::StateVector { state_vector } => Some(&state_vector.amplitudes),
        _ => None,
    }
}

fn phase_l2(actual: &[[f64; 2]], expected: &[[f64; 2]]) -> f64 {
    let mut inner = (0.0f64, 0.0f64);
    for (a, b) in actual.iter().zip(expected.iter()) {
        let (ar, ai) = (a[0], a[1]);
        let (br, bi) = (b[0], b[1]);
        inner.0 += ar * br + ai * bi;
        inner.1 += ai * br - ar * bi;
    }
    let magnitude = inner.0.hypot(inner.1);
    if magnitude < 1e-15 {
        return f64::INFINITY;
    }
    let (pr, pi) = (inner.0 / magnitude, inner.1 / magnitude);
    let mut sum = 0.0;
    for (a, b) in actual.iter().zip(expected.iter()) {
        let rotated_r = a[0] * pr + a[1] * pi;
        let rotated_i = a[1] * pr - a[0] * pi;
        sum += (rotated_r - b[0]).powi(2) + (rotated_i - b[1]).powi(2);
    }
    sum.sqrt()
}

fn kill_pid(pid: u64) -> bool {
    if cfg!(windows) {
        std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    } else {
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn pid_alive(pid: u64) -> bool {
    if cfg!(windows) {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        output
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    } else {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}

fn sequential() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let a = layered_circuit(8, 4, false);
    let b = layered_circuit(8, 6, false);
    let first = execute(&backend, &a, DesiredResult::StateVector, 11).expect("first statevector");
    let second = execute(&backend, &b, DesiredResult::StateVector, 11).expect("second statevector");
    let third = execute(&backend, &a, DesiredResult::StateVector, 11).expect("third statevector");
    let pid1 = worker_pid_from_notes(&first);
    let pid2 = worker_pid_from_notes(&second);
    let pid3 = worker_pid_from_notes(&third);
    let context1 = context_from_notes(&first);
    let context2 = context_from_notes(&second);
    let context3 = context_from_notes(&third);
    let same_state: f64 = {
        let left = state(&first).unwrap();
        let right = state(&third).unwrap();
        phase_l2(left, right)
    };
    let diff_state: f64 = {
        let left = state(&first).unwrap();
        let right = state(&second).unwrap();
        phase_l2(left, right)
    };
    let cpu = LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap();
    let cpu_request = request("local-statevector", DesiredResult::StateVector);
    let cpu_context = ExecuteContext::new(11, "hr05-cpu", "hr05-plan");
    let cpu_outcome = cpu.execute(&a, &cpu_request, &cpu_context).unwrap();
    let parity = phase_l2(state(&first).unwrap(), state(&cpu_outcome).unwrap());
    let pass = pid1.is_some()
        && pid1 == pid2
        && pid1 == pid3
        && context1 == context2
        && context1 == context3
        && same_state < 1e-12
        && diff_state > 1e-6
        && parity < 1e-9;
    json!({
        "scenario": "sequential",
        "pass": pass,
        "pids": [pid1, pid2, pid3],
        "contexts": [context1, context2, context3],
        "same_circuit_repeat_l2": same_state,
        "different_circuit_l2": diff_state,
        "cpu_parity_l2": parity,
        "device": notes_value(&first, "GPU device="),
    })
}

fn concurrent() -> Value {
    let limits = Limits::default();
    let backend = Arc::new(GpuBackend::new(limits, qrt_engine::now_unix()));
    let mut handles = Vec::new();
    for index in 0..4usize {
        let backend = backend.clone();
        handles.push(thread::spawn(move || {
            let circuit = layered_circuit(10, 3 + index, true);
            let outcome = execute(
                &backend,
                &circuit,
                DesiredResult::Counts { shots: 128 },
                100 + index as u64,
            );
            match outcome {
                Ok(outcome) => {
                    let total = counts(&outcome).map(|map| map.values().sum::<u64>());
                    (
                        true,
                        worker_pid_from_notes(&outcome),
                        context_from_notes(&outcome),
                        total,
                    )
                }
                Err(error) => (false, None, Some(error.to_string()), None),
            }
        }));
    }
    let mut pids = Vec::new();
    let mut contexts = Vec::new();
    let mut errors = Vec::new();
    let mut totals = Vec::new();
    for handle in handles {
        let (ok, pid, context, total) = handle.join().unwrap();
        if ok {
            pids.push(pid);
            contexts.push(context);
            totals.push(total);
        } else {
            errors.push(context);
        }
    }
    let unique_pids: std::collections::BTreeSet<_> = pids.iter().collect();
    let unique_contexts: std::collections::BTreeSet<_> = contexts.iter().collect();
    let pass = errors.is_empty()
        && unique_pids.len() == 1
        && unique_contexts.len() == 1
        && totals.iter().all(|total| *total == Some(128));
    json!({
        "scenario": "concurrent",
        "pass": pass,
        "pids": pids,
        "contexts": contexts,
        "shot_totals": totals,
        "errors": errors,
    })
}

fn cancellation() -> Value {
    let limits = Limits::default();
    let mut large = Circuit::new(22, 22);
    // A long but bounded kernel gives the parent time to observe cancellation.
    for index in 0..1500usize {
        large.add_gate(Gate::H, &[index % 22]).unwrap();
    }
    large.measure_all().unwrap();
    let backend = Arc::new(GpuBackend::new(limits, qrt_engine::now_unix()));
    let cancel = CancelToken::new();
    let first_context = ExecuteContext::new(7, "hr05-cancel", "hr05-plan");
    let mut first_context = first_context;
    first_context.cancel = cancel.clone();
    let request = request("local-gpu-statevector", DesiredResult::Counts { shots: 64 });
    let backend_thread = backend.clone();
    let worker = thread::spawn(move || backend_thread.execute(&large, &request, &first_context));
    thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    let cancelled = worker.join().unwrap();
    let cancel_kind = cancelled
        .as_ref()
        .err()
        .map(|error| format!("{:?}", error.kind));
    let follow = execute(
        &backend,
        &ghz_circuit(10),
        DesiredResult::Counts { shots: 64 },
        7,
    );
    let follow_ok = follow.is_ok();
    let pass = !follow_ok
        || cancel_kind
            .as_deref()
            .map(|kind| kind == "Cancelled" || kind == "BackendUnavailable" || kind == "Timeout")
            .unwrap_or(false);
    json!({
        "scenario": "cancellation",
        "pass": pass,
        "cancel_error_kind": cancel_kind,
        "follow_up_ok": follow_ok,
        "follow_up_error": follow.as_ref().err().map(|error| error.to_string()),
        "note": "CUDA kernels are not preempted; the parent kills and restarts the worker.",
    })
}

fn kill_restart() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = ghz_circuit(8);
    let first = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 21)
        .expect("first gpu job");
    let pid1 = worker_pid_from_notes(&first);
    let killed = pid1.map(kill_pid).unwrap_or(false);
    thread::sleep(Duration::from_millis(200));
    let second = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 21);
    let second_ok = second.is_ok();
    let pid2 = second.as_ref().ok().and_then(worker_pid_from_notes);
    let first_error = second
        .as_ref()
        .err()
        .map(|error| format!("{:?}", error.kind));
    let third = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 21);
    let pid3 = third.as_ref().ok().and_then(worker_pid_from_notes);
    let pass = killed && pid1 != pid3 && third.is_ok();
    json!({
        "scenario": "kill_restart",
        "pass": pass,
        "killed": killed,
        "pid_before": pid1,
        "pid_after_failure": pid2,
        "pid_after_restart": pid3,
        "second_ok": second_ok,
        "second_error_kind": first_error,
        "third_ok": third.is_ok(),
        "third_error": third.as_ref().err().map(|error| error.to_string()),
    })
}

fn idle_restart() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = ghz_circuit(8);
    let first = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 31)
        .expect("first idle job");
    let pid1 = worker_pid_from_notes(&first);
    thread::sleep(Duration::from_millis(2500));
    let second = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 31)
        .expect("second idle job");
    let pid2 = worker_pid_from_notes(&second);
    let pass = pid1.is_some() && pid2.is_some() && pid1 != pid2;
    json!({
        "scenario": "idle_restart",
        "pass": pass,
        "pid_before": pid1,
        "pid_after": pid2,
    })
}

fn shutdown() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = ghz_circuit(8);
    let outcome = execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 41)
        .expect("shutdown gpu job");
    let pid = worker_pid_from_notes(&outcome);
    backend.shutdown_worker();
    thread::sleep(Duration::from_millis(200));
    let alive = pid.map(pid_alive).unwrap_or(true);
    let pass = pid.is_some() && !alive && backend.worker_pid().is_none();
    json!({
        "scenario": "shutdown",
        "pass": pass,
        "pid": pid,
        "pid_alive_after_shutdown": alive,
        "worker_pid_after_shutdown": backend.worker_pid(),
    })
}

fn single_run() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let circuit = ghz_circuit(8);
    match execute(&backend, &circuit, DesiredResult::Counts { shots: 64 }, 51) {
        Ok(outcome) => json!({
            "scenario": "single_run",
            "pass": true,
            "pid": worker_pid_from_notes(&outcome),
            "context": context_from_notes(&outcome),
            "counts_total": counts(&outcome).map(|map| map.values().sum::<u64>()),
        }),
        Err(error) => json!({
            "scenario": "single_run",
            "pass": false,
            "error_kind": format!("{:?}", error.kind),
            "error": error.to_string(),
        }),
    }
}

fn two_runs() -> Value {
    let limits = Limits::default();
    let backend = GpuBackend::new(limits, qrt_engine::now_unix());
    let first = execute(
        &backend,
        &ghz_circuit(8),
        DesiredResult::Counts { shots: 32 },
        61,
    );
    let second = execute(
        &backend,
        &ghz_circuit(8),
        DesiredResult::Counts { shots: 32 },
        61,
    );
    let describe = |result: &qrt_core::Result<ExecutionOutcome>| match result {
        Ok(outcome) => json!({
            "ok": true,
            "pid": worker_pid_from_notes(outcome),
            "counts_total": counts(outcome).map(|map| map.values().sum::<u64>()),
        }),
        Err(error) => json!({
            "ok": false,
            "kind": format!("{:?}", error.kind),
            "error": error.to_string(),
        }),
    };
    json!({
        "scenario": "two_runs",
        "pass": true,
        "first": describe(&first),
        "second": describe(&second),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let scenario = args
        .iter()
        .position(|value| value == "--scenario")
        .and_then(|index| args.get(index + 1))
        .cloned()
        .unwrap_or_else(|| "sequential".to_string());
    let started = Instant::now();
    let report = match scenario.as_str() {
        "sequential" => sequential(),
        "concurrent" => concurrent(),
        "cancellation" => cancellation(),
        "kill_restart" => kill_restart(),
        "idle_restart" => idle_restart(),
        "shutdown" => shutdown(),
        "single_run" => single_run(),
        "two_runs" => two_runs(),
        other => {
            println!(
                "{}",
                json!({"ok": false, "error": format!("unknown scenario {other}")})
            );
            std::process::exit(2);
        }
    };
    let pass = report.get("pass").and_then(Value::as_bool) == Some(true);
    let document = json!({
        "schema": "qrt-hr05-worker-probe/1",
        "ok": pass,
        "scenario": scenario,
        "duration_seconds": started.elapsed().as_secs_f64(),
        "environment": {
            "idle_seconds": std::env::var("QRT_GPU_IDLE_SECS").ok(),
            "max_queue": std::env::var("QRT_GPU_MAX_QUEUE").ok(),
            "request_timeout_ms": std::env::var("QRT_GPU_REQUEST_TIMEOUT_MS").ok(),
            "oneshot": std::env::var("QRT_GPU_ONESHOT").ok(),
            "worker": std::env::var("QRT_GPU_WORKER").ok(),
        },
        "result": report,
    });
    println!("{}", serde_json::to_string_pretty(&document).unwrap());
    std::process::exit(if pass { 0 } else { 1 });
}
