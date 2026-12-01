//! HR07 native kernel/owner-assembly profile and paired before/after checks.
//!
//! Nothing here replaces the owner assembly or the scalar reference. The
//! "generic" two-qubit loop is the pre-existing 4x4 update, retained for a
//! paired comparison against the measured diagonal fast path.

use std::time::Instant;

use qrt_core::{CancelToken, Circuit, Expr, Gate, Limits};
use qrt_engine::compiler::optimize;
use qrt_sim::stabilizer::StabilizerState;
use qrt_sim::{
    cpu_dispatch_report, sample_stabilizer, sample_statevector, thread_settings, unitary_state,
    CpuFeatures, KernelMode, Matrix2, Matrix4, Rng, StateVector, C64,
};
use serde_json::{json, Value};

fn parse_arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn random_state(num_qubits: usize, seed: u64) -> StateVector {
    let mut rng = Rng::from_seed(seed);
    let mut data = Vec::with_capacity(1usize << num_qubits);
    for _ in 0..(1usize << num_qubits) {
        data.push(C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5));
    }
    StateVector { num_qubits, data }
}

fn random_matrix2(seed: u64) -> Matrix2 {
    let mut rng = Rng::from_seed(seed);
    let mut matrix = [[C64::ZERO; 2]; 2];
    for row in &mut matrix {
        for value in row {
            *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
        }
    }
    matrix
}

fn random_matrix4(seed: u64) -> Matrix4 {
    let mut rng = Rng::from_seed(seed);
    let mut matrix = [[C64::ZERO; 4]; 4];
    for row in &mut matrix {
        for value in row {
            *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
        }
    }
    matrix
}

fn checksum(data: &[C64]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for amplitude in data {
        for value in [amplitude.re, amplitude.im] {
            for byte in value.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash
}

fn median_ms(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn generic_2q(data: &mut [C64], q0: usize, q1: usize, matrix: &Matrix4) {
    let mask0 = 1usize << q0;
    let mask1 = 1usize << q1;
    let both = mask0 | mask1;
    let high = q0.max(q1);
    let scan_limit = 1usize << high;
    let low_mask = mask0.min(mask1);
    let period = scan_limit << 1;
    let len = data.len();
    let mut period_base = 0usize;
    while period_base < len {
        for inner in 0..scan_limit {
            if inner & low_mask != 0 {
                continue;
            }
            let base = period_base + inner;
            let i0 = base;
            let i1 = base | mask1;
            let i2 = base | mask0;
            let i3 = base | both;
            let x0 = data[i0];
            let x1 = data[i1];
            let x2 = data[i2];
            let x3 = data[i3];
            data[i0] =
                matrix[0][0] * x0 + matrix[0][1] * x1 + matrix[0][2] * x2 + matrix[0][3] * x3;
            data[i1] =
                matrix[1][0] * x0 + matrix[1][1] * x1 + matrix[1][2] * x2 + matrix[1][3] * x3;
            data[i2] =
                matrix[2][0] * x0 + matrix[2][1] * x1 + matrix[2][2] * x2 + matrix[2][3] * x3;
            data[i3] =
                matrix[3][0] * x0 + matrix[3][1] * x1 + matrix[3][2] * x2 + matrix[3][3] * x3;
        }
        period_base += period;
    }
}

fn layered(qubits: usize, depth: usize) -> Circuit {
    let mut circuit = Circuit::new(qubits, qubits);
    for layer in 0..depth {
        for qubit in 0..qubits {
            circuit.add_gate(Gate::H, &[qubit]).unwrap();
            circuit
                .add_rotation(
                    Gate::Rz,
                    qubit,
                    Expr::constant(((layer + 1) % 7) as f64 / 10.0).unwrap(),
                )
                .unwrap();
        }
        for qubit in 0..qubits - 1 {
            circuit.add_gate(Gate::Cx, &[qubit, qubit + 1]).unwrap();
        }
    }
    circuit.measure_all().unwrap();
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

fn profile_one_qubit() -> Vec<Value> {
    let features = CpuFeatures::detect();
    let modes = [
        KernelMode::Scalar,
        KernelMode::Sse2,
        KernelMode::Avx2,
        KernelMode::AsmSse2,
        KernelMode::Optimized,
    ];
    let mut rows = Vec::new();
    for qubits in [12usize, 16, 18, 20, 21, 22] {
        let targets = [0usize, qubits / 2, qubits - 1];
        for target in targets {
            let matrix = random_matrix2(0x710 + (qubits * 7 + target) as u64);
            for mode in modes {
                if features.resolve(mode).is_err() {
                    continue;
                }
                let mut state = random_state(qubits, 0x1000 + qubits as u64 * 3 + target as u64);
                let cancel = CancelToken::new();
                state
                    .apply_matrix_1q(target, &matrix, mode, &cancel)
                    .unwrap();
                let mut timings = Vec::new();
                for _ in 0..5 {
                    let started = Instant::now();
                    state
                        .apply_matrix_1q(target, &matrix, mode, &cancel)
                        .unwrap();
                    timings.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                let median = median_ms(timings.clone());
                let bytes = 2 * (1usize << qubits) * 16;
                rows.push(json!({
                    "qubits": qubits,
                    "target": target,
                    "stride": 1usize << target,
                    "mode": mode.as_str(),
                    "median_ms": median,
                    "samples_ms": timings,
                    "bytes_touched": bytes,
                    "gb_per_second": if median > 0.0 { bytes as f64 / (median / 1000.0) / 1e9 } else { 0.0 },
                    "checksum": checksum(&state.data),
                }));
            }
        }
    }
    rows
}

fn profile_two_qubit() -> Vec<Value> {
    let mut rows = Vec::new();
    for qubits in [16usize, 18, 20, 21, 22] {
        let pairs = [
            (0usize, 1usize),
            (qubits / 2, qubits / 2 + 1),
            (qubits - 2, qubits - 1),
        ];
        for (q0, q1) in pairs {
            for (gate, label, matrix) in [
                (
                    Gate::Cx,
                    "cx",
                    random_matrix4(0xC0 + q0 as u64 * 3 + q1 as u64),
                ),
                (
                    Gate::Cz,
                    "cz",
                    [
                        [C64::ONE, C64::ZERO, C64::ZERO, C64::ZERO],
                        [C64::ZERO, C64::ONE, C64::ZERO, C64::ZERO],
                        [C64::ZERO, C64::ZERO, C64::ONE, C64::ZERO],
                        [C64::ZERO, C64::ZERO, C64::ZERO, -C64::ONE],
                    ],
                ),
                (Gate::Cp, "cp", {
                    let phase = C64::from_polar(1.0, 0.37);
                    [
                        [C64::ONE, C64::ZERO, C64::ZERO, C64::ZERO],
                        [C64::ZERO, C64::ONE, C64::ZERO, C64::ZERO],
                        [C64::ZERO, C64::ZERO, C64::ONE, C64::ZERO],
                        [C64::ZERO, C64::ZERO, C64::ZERO, phase],
                    ]
                }),
            ] {
                let base = random_state(qubits, 0x2000 + qubits as u64 * 11 + q0 as u64);
                let cancel = CancelToken::new();
                let mut generic = base.clone();
                generic_2q(&mut generic.data, q0, q1, &matrix);
                let mut fast = base.clone();
                fast.apply_matrix_2q(q0, q1, &matrix, &cancel).unwrap();
                let parity = generic
                    .data
                    .iter()
                    .zip(fast.data.iter())
                    .map(|(a, b)| (a.re - b.re).abs().max((a.im - b.im).abs()))
                    .fold(0.0f64, f64::max);
                let mut generic_times = Vec::new();
                for _ in 0..3 {
                    let mut state = base.clone();
                    let started = Instant::now();
                    generic_2q(&mut state.data, q0, q1, &matrix);
                    generic_times.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                let mut fast_times = Vec::new();
                for _ in 0..3 {
                    let mut state = base.clone();
                    let started = Instant::now();
                    state.apply_matrix_2q(q0, q1, &matrix, &cancel).unwrap();
                    fast_times.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                let generic_ms = median_ms(generic_times.clone());
                let fast_ms = median_ms(fast_times.clone());
                rows.push(json!({
                    "qubits": qubits,
                    "q0": q0,
                    "q1": q1,
                    "gate": gate.name(),
                    "label": label,
                    "diagonal": label != "cx",
                    "generic": {"median_ms": generic_ms, "samples_ms": generic_times},
                    "specialized": {"median_ms": fast_ms, "samples_ms": fast_times},
                    "speedup": if fast_ms > 0.0 { generic_ms / fast_ms } else { 0.0 },
                    "parity_max_abs": parity,
                    "parity_ok": parity <= 1e-12,
                }));
            }
        }
    }
    rows
}

fn profile_arity() -> Vec<Value> {
    let mut rows = Vec::new();
    for qubits in [18usize, 20] {
        for arity in [2usize, 3, 4] {
            let dim = 1usize << arity;
            let mut rng = Rng::from_seed(0x3000 + arity as u64);
            let mut matrix = vec![C64::ZERO; dim * dim];
            for value in &mut matrix {
                *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
            }
            let targets: Vec<usize> = (0..arity).map(|index| (index * 3 + 1) % qubits).collect();
            let mut state = random_state(qubits, 0x4000 + arity as u64);
            let cancel = CancelToken::new();
            state.apply_matrix_nq(&targets, &matrix, &cancel).unwrap();
            let mut timings = Vec::new();
            for _ in 0..3 {
                let started = Instant::now();
                state.apply_matrix_nq(&targets, &matrix, &cancel).unwrap();
                timings.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            rows.push(json!({
                "qubits": qubits,
                "arity": arity,
                "targets": targets,
                "median_ms": median_ms(timings.clone()),
                "samples_ms": timings,
            }));
        }
    }
    rows
}

fn profile_fusion() -> Value {
    let limits = Limits::default();
    let mut circuit = Circuit::new(16, 16);
    for qubit in 0..16 {
        for step in 0..8 {
            circuit
                .add_rotation(
                    Gate::Rz,
                    qubit,
                    Expr::constant(((step + 1) % 5) as f64 / 17.0).unwrap(),
                )
                .unwrap();
        }
    }
    circuit.measure_all().unwrap();
    let cancel = CancelToken::new();
    let unoptimized_started = Instant::now();
    let unoptimized =
        sample_statevector(&circuit, 256, 42, KernelMode::Optimized, &limits, &cancel).unwrap();
    let unoptimized_seconds = unoptimized_started.elapsed().as_secs_f64();
    let compile_started = Instant::now();
    let compiled = optimize(&circuit, &limits).unwrap();
    let compile_seconds = compile_started.elapsed().as_secs_f64();
    let optimized_started = Instant::now();
    let optimized = sample_statevector(
        &compiled.circuit,
        256,
        42,
        KernelMode::Optimized,
        &limits,
        &cancel,
    )
    .unwrap();
    let optimized_seconds = optimized_started.elapsed().as_secs_f64();
    json!({
        "qubits": 16,
        "depth": 4,
        "gates_before": circuit.instructions.len(),
        "gates_after": compiled.circuit.instructions.len(),
        "compile_steps": compiled.steps.len(),
        "compile_seconds": compile_seconds,
        "unoptimized_seconds": unoptimized_seconds,
        "optimized_seconds": optimized_seconds,
        "speedup_vs_unoptimized": if optimized_seconds > 0.0 { unoptimized_seconds / optimized_seconds } else { 0.0 },
        "counts_total_before": unoptimized.counts.values().sum::<u64>(),
        "counts_total_after": optimized.counts.values().sum::<u64>(),
    })
}

fn profile_stabilizer() -> Value {
    let mut rows = Vec::new();
    for qubits in [50usize, 100, 200] {
        let mut state = StabilizerState::new_zero(qubits);
        let started = Instant::now();
        state.apply_gate(Gate::H, &[0]).unwrap();
        for qubit in 1..qubits {
            state.apply_gate(Gate::Cx, &[qubit - 1, qubit]).unwrap();
        }
        let gate_seconds = started.elapsed().as_secs_f64();
        let sample_started = Instant::now();
        let counts = sample_stabilizer(
            &ghz(qubits),
            100,
            42,
            &Limits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        let sample_seconds = sample_started.elapsed().as_secs_f64();
        rows.push(json!({
            "qubits": qubits,
            "gate_seconds": gate_seconds,
            "sample_100_shots_seconds": sample_seconds,
            "counts_total": counts.counts.values().sum::<u64>(),
            "counts_keys": counts.counts.keys().cloned().collect::<Vec<_>>(),
        }));
    }
    json!(rows)
}

fn profile_sampling() -> Value {
    let limits = Limits::default();
    let cancel = CancelToken::new();
    let mut rows = Vec::new();
    for qubits in [16usize, 18, 20] {
        let circuit = layered(qubits, 2);
        let mut unitary = Circuit::new(qubits, 0);
        for layer in 0..2 {
            for qubit in 0..qubits {
                unitary.add_gate(Gate::H, &[qubit]).unwrap();
                unitary
                    .add_rotation(
                        Gate::Rz,
                        qubit,
                        Expr::constant(((layer + 1) % 7) as f64 / 10.0).unwrap(),
                    )
                    .unwrap();
            }
            for qubit in 0..qubits - 1 {
                unitary.add_gate(Gate::Cx, &[qubit, qubit + 1]).unwrap();
            }
        }
        let prep_started = Instant::now();
        let _ = unitary_state(&unitary, KernelMode::Optimized, &limits, &cancel).unwrap();
        let prep_seconds = prep_started.elapsed().as_secs_f64();
        let total_started = Instant::now();
        let counts =
            sample_statevector(&circuit, 1000, 42, KernelMode::Optimized, &limits, &cancel)
                .unwrap();
        let total_seconds = total_started.elapsed().as_secs_f64();
        rows.push(json!({
            "qubits": qubits,
            "shots": 1000,
            "state_prep_seconds": prep_seconds,
            "total_sample_seconds": total_seconds,
            "tail_sampling_estimate_seconds": (total_seconds - prep_seconds).max(0.0),
            "counts_total": counts.counts.values().sum::<u64>(),
        }));
    }
    json!(rows)
}

fn profile_misaligned() -> Value {
    if !qrt_sim::asm_kernel::enabled() {
        return json!({"available": false, "reason": "assembly feature disabled"});
    }
    let mut rng = Rng::from_seed(0xABC);
    let qubits = 20usize;
    let len = 1usize << qubits;
    let mut storage = vec![C64::ZERO; len + 2];
    for value in &mut storage {
        *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
    }
    let matrix = random_matrix2(0xDEF);
    let mut times = Vec::new();
    for _ in 0..3 {
        let started = Instant::now();
        qrt_sim::asm_kernel::apply_1q(&mut storage[1..1 + len], 1, &matrix);
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    json!({
        "available": true,
        "qubits": qubits,
        "stride": 1,
        "offset_bytes": 16,
        "median_ms": median_ms(times.clone()),
        "samples_ms": times,
        "checksum": checksum(&storage[1..1 + len]),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args
        .iter()
        .position(|value| value == "--mode")
        .and_then(|index| args.get(index + 1))
        .cloned()
        .unwrap_or_else(|| "profile".to_string());
    let repeats = parse_arg(&args, "--repeats", 5usize);
    let features = cpu_dispatch_report();
    let threads = thread_settings().ok();
    let document = match mode.as_str() {
        "profile" => json!({
            "schema": "qrt-hr07-native-profile/1",
            "mode": mode,
            "repeats": repeats,
            "dispatch": features,
            "threads": threads,
            "one_qubit": profile_one_qubit(),
            "two_qubit": profile_two_qubit(),
            "arity": profile_arity(),
            "fusion": profile_fusion(),
            "stabilizer": profile_stabilizer(),
            "sampling": profile_sampling(),
            "misaligned_assembly": profile_misaligned(),
        }),
        "features" => json!({
            "schema": "qrt-hr07-features/1",
            "dispatch": features,
            "threads": threads,
        }),
        other => {
            println!(
                "{}",
                json!({"ok": false, "error": format!("unknown mode {other}")})
            );
            std::process::exit(2);
        }
    };
    println!("{}", serde_json::to_string(&document).unwrap());
}
