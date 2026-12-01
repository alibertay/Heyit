//! In-process QRT runner for the HR08 fair comparison.
//!
//! Reads one JSON request per line and writes one JSON result per line. A single
//! `QrtRuntime` is reused for the process lifetime, so GPU warm jobs share the
//! persistent worker. The logical circuit is parsed and prepared once per
//! request; only `execute_direct` is timed, matching the external engines'
//! compile-once/sample-many protocol.

use std::io::{BufRead, Write};
use std::time::Instant;

use qrt_core::{CancelToken, Limits};
use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionRequest};
use qrt_engine::QrtRuntime;
use serde_json::{json, Value};

fn parse_document(line: &str) -> Result<Value, String> {
    serde_json::from_str(line).map_err(|error| format!("invalid request: {error}"))
}

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let limits = Limits::default();
    let runtime = match QrtRuntime::new(limits) {
        Ok(runtime) => runtime,
        Err(error) => {
            let document = json!({"ok": false, "error": error.to_string()});
            let _ = writeln!(stdout, "{document}");
            return;
        }
    };
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) if !line.trim().is_empty() => line,
            _ => continue,
        };
        let request = match parse_document(&line) {
            Ok(request) => request,
            Err(error) => {
                let _ = writeln!(stdout, "{}", json!({"ok": false, "error": error}));
                let _ = stdout.flush();
                continue;
            }
        };
        let id = request.get("id").and_then(Value::as_str).unwrap_or("job");
        let qasm = request.get("qasm").and_then(Value::as_str).unwrap_or("");
        let backend = request
            .get("backend")
            .and_then(Value::as_str)
            .unwrap_or("local-statevector");
        let shots = request.get("shots").and_then(Value::as_u64).unwrap_or(1024);
        let seed = request.get("seed").and_then(Value::as_u64).unwrap_or(42);
        let reps = request.get("reps").and_then(Value::as_u64).unwrap_or(5) as usize;
        let warmups = request.get("warmups").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mode = request
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("counts");
        let build_request = || -> qrt_core::Result<ExecutionRequest> {
            let mut request = ExecutionRequest::new(if mode == "statevector" {
                DesiredResult::StateVector
            } else {
                DesiredResult::Counts { shots }
            });
            request.backend = BackendSelection::Id {
                id: backend.to_string(),
            };
            request.policy.backend_allowlist = vec![backend.to_string()];
            request.policy.max_memory_bytes = Some(4 * 1024 * 1024 * 1024);
            request.seed = Some(seed);
            Ok(request)
        };
        let circuit = match qrt_core::qasm::parse_qasm_with_limits(qasm, &limits) {
            Ok(circuit) => circuit,
            Err(error) => {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"id": id, "ok": false, "error": error.to_string()})
                );
                let _ = stdout.flush();
                continue;
            }
        };
        let request = match build_request() {
            Ok(request) => request,
            Err(error) => {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"id": id, "ok": false, "error": error.to_string()})
                );
                let _ = stdout.flush();
                continue;
            }
        };
        let prepare_started = Instant::now();
        let prepared = match runtime.prepare_job(&circuit, &request) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"id": id, "ok": false, "error": error.to_string()})
                );
                let _ = stdout.flush();
                continue;
            }
        };
        let prepare_seconds = prepare_started.elapsed().as_secs_f64();
        for _ in 0..warmups {
            if let Err(error) = runtime.execute_direct(&prepared, CancelToken::new()) {
                let _ = writeln!(
                    stdout,
                    "{}",
                    json!({"id": id, "ok": false, "error": error.to_string()})
                );
                let _ = stdout.flush();
                break;
            }
        }
        let mut timings = Vec::with_capacity(reps);
        let mut last = None;
        let mut error_text = None;
        for _ in 0..reps {
            let started = Instant::now();
            match runtime.execute_direct(&prepared, CancelToken::new()) {
                Ok(outcome) => {
                    timings.push(started.elapsed().as_secs_f64());
                    last = Some(outcome);
                }
                Err(error) => {
                    error_text = Some(error.to_string());
                    break;
                }
            }
        }
        let (counts_total, counts, amplitudes) = match last.as_ref() {
            Some(outcome) => match &outcome.result {
                qrt_core::ExecutionResult::Counts { counts } => (
                    Some(counts.counts.values().sum::<u64>()),
                    Some(counts.counts.clone()),
                    None,
                ),
                qrt_core::ExecutionResult::StateVector { state_vector } => {
                    (None, None, Some(state_vector.amplitudes.clone()))
                }
                _ => (None, None, None),
            },
            None => (None, None, None),
        };
        let document = json!({
            "id": id,
            "ok": error_text.is_none() && !timings.is_empty(),
            "backend": backend,
            "selected_backend": prepared.plan.backend,
            "method": prepared.plan.method.as_str(),
            "plan_hash": prepared.plan_hash,
            "prepare_seconds": prepare_seconds,
            "reps": reps,
            "warmups": warmups,
            "timings_seconds": timings,
            "counts_total": counts_total,
            "counts": counts,
            "amplitudes": amplitudes,
            "error": error_text,
        });
        let _ = writeln!(stdout, "{document}");
        let _ = stdout.flush();
    }
}
