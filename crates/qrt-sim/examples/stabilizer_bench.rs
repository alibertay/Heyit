//! Stabilizer benchmark harness used by the N04 evidence script.
//!
//! It builds Clifford GHZ circuits directly through the Rust API so 500- and
//! 1000-qubit cases are not blocked by the CLI's default IR qubit cap.

use std::time::Instant;

use qrt_core::{CancelToken, Circuit, Gate, Limits};
use qrt_sim::{sample_stabilizer, RNG_ALGORITHM};

fn parse_usize(args: &[String], name: &str, default: usize) -> usize {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let qubits = parse_usize(&args, "--qubits", 100);
    let shots = parse_usize(&args, "--shots", 20) as u64;
    let repeats = parse_usize(&args, "--repeats", 3).max(1);
    let seed = parse_usize(&args, "--seed", 42) as u64;

    let limits = Limits {
        max_qubits: qubits.max(1),
        max_clbits: qubits.max(1),
        max_shots: shots.max(1),
        ..Limits::default()
    };
    let mut circuit = Circuit::new(qubits, qubits);
    circuit.add_gate(Gate::H, &[0]).expect("H");
    for q in 1..qubits {
        circuit.add_gate(Gate::Cx, &[q - 1, q]).expect("CX");
    }
    circuit.measure_all().expect("measure");
    circuit.validate(&limits).expect("validate");

    let cancel = CancelToken::new();
    let mut timings = Vec::with_capacity(repeats);
    let mut distinct_outcomes = 0usize;
    for _ in 0..repeats {
        let start = Instant::now();
        let counts = sample_stabilizer(&circuit, shots, seed, &limits, &cancel).expect("sample");
        timings.push(start.elapsed().as_secs_f64() * 1000.0);
        distinct_outcomes = counts.counts.len();
        let total: u64 = counts.counts.values().sum();
        assert_eq!(total, shots, "shot accounting");
    }
    let mut sorted = timings.clone();
    sorted.sort_by(f64::total_cmp);
    let median_ms = sorted[sorted.len() / 2];
    let report = serde_json::json!({
        "schema": "qrt-stabilizer-bench/1",
        "qubits": qubits,
        "shots": shots,
        "seed": seed,
        "repeats": repeats,
        "timings_ms": timings,
        "median_ms": median_ms,
        "distinct_outcomes": distinct_outcomes,
        "rng": RNG_ALGORITHM,
        "limits": {
            "max_qubits": limits.max_qubits,
            "max_clbits": limits.max_clbits,
            "max_shots": limits.max_shots,
        },
    });
    println!("{}", serde_json::to_string(&report).expect("json"));
}
