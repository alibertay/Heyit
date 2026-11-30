//! CPU dispatch differential checker and state-vector scaling benchmark.
//!
//! This example is intentionally dependency-light so the N02/N03 evidence
//! scripts can run it without NumPy or Python bindings.

use std::time::Instant;

use qrt_core::{CancelToken, Limits};
use qrt_sim::{
    cpu_dispatch_report, thread_settings, CpuFeatures, KernelMode, Matrix2, Rng, StateVector, C64,
};

fn parse_arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn random_state(num_qubits: usize, seed: u64) -> StateVector {
    let mut rng = Rng::from_seed(seed);
    let len = 1usize << num_qubits;
    let mut data = Vec::with_capacity(len);
    for _ in 0..len {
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

fn tensor_product(matrices: &[Matrix2]) -> Vec<C64> {
    let arity = matrices.len();
    let dim = 1usize << arity;
    let mut out = vec![C64::ZERO; dim * dim];
    for row in 0..dim {
        for column in 0..dim {
            let mut value = C64::ONE;
            for (index, matrix) in matrices.iter().enumerate() {
                let row_bit = (row >> (arity - 1 - index)) & 1;
                let column_bit = (column >> (arity - 1 - index)) & 1;
                value = value * matrix[row_bit][column_bit];
            }
            out[row * dim + column] = value;
        }
    }
    out
}

fn max_abs_difference(left: &[C64], right: &[C64]) -> f64 {
    left.iter()
        .zip(right)
        .map(|(a, b)| (a.re - b.re).abs().max((a.im - b.im).abs()))
        .fold(0.0f64, f64::max)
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

fn dispatch_check() -> serde_json::Value {
    let features = CpuFeatures::detect();
    let modes = [
        KernelMode::Scalar,
        KernelMode::Sse2,
        KernelMode::Avx2,
        KernelMode::AsmSse2,
        KernelMode::Optimized,
    ];
    let mut checked_modes = Vec::new();
    for mode in modes {
        if features.resolve(mode).is_ok() {
            checked_modes.push(mode.as_str());
        }
    }
    let mut cases = 0usize;
    let mut max_error = 0.0f64;
    for num_qubits in 1..=9usize {
        for target in 0..num_qubits {
            let matrix = random_matrix2(0x5EED_0000 + (num_qubits << 8) as u64 + target as u64);
            let base = random_state(
                num_qubits,
                0xC0FF_EE00 + (num_qubits << 4) as u64 + target as u64,
            );
            let mut reference = base.clone();
            reference
                .apply_matrix_1q(target, &matrix, KernelMode::Reference, &CancelToken::new())
                .expect("reference 1q");
            for mode in modes {
                if features.resolve(mode).is_err() {
                    continue;
                }
                let mut state = base.clone();
                state
                    .apply_matrix_1q(target, &matrix, mode, &CancelToken::new())
                    .expect("dispatched 1q");
                max_error = max_error.max(max_abs_difference(&state.data, &reference.data));
                cases += 1;
            }
        }
    }
    for (arity, seed) in [(2usize, 11u64), (3, 23), (4, 37)] {
        let num_qubits = arity + 2;
        let mut rng = Rng::from_seed(seed);
        let mut matrices = Vec::new();
        for _ in 0..arity {
            let mut matrix = [[C64::ZERO; 2]; 2];
            for row in &mut matrix {
                for value in row {
                    *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
                }
            }
            matrices.push(matrix);
        }
        let targets: Vec<usize> = (0..arity).map(|index| (index + 1) % num_qubits).collect();
        let base = random_state(num_qubits, seed + 100);
        let mut composed = base.clone();
        for (matrix, target) in matrices.iter().zip(&targets) {
            composed
                .apply_matrix_1q(*target, matrix, KernelMode::Reference, &CancelToken::new())
                .expect("composed 1q");
        }
        let mut generic = base.clone();
        generic
            .apply_matrix_nq(&targets, &tensor_product(&matrices), &CancelToken::new())
            .expect("local operator");
        max_error = max_error.max(max_abs_difference(&generic.data, &composed.data));
        cases += 1;
    }
    for (q0, q1) in [(0usize, 1usize), (1, 4), (4, 0), (2, 5)] {
        let mut rng = Rng::from_seed(0xBEEF + q0 as u64 * 10 + q1 as u64);
        let mut matrix = [[C64::ZERO; 4]; 4];
        for row in &mut matrix {
            for value in row {
                *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
            }
        }
        let flat: Vec<C64> = matrix.iter().flatten().copied().collect();
        let base = random_state(6, 0x1234 + q0 as u64 * 10 + q1 as u64);
        let mut specialized = base.clone();
        specialized
            .apply_matrix_2q(q0, q1, &matrix, &CancelToken::new())
            .expect("specialized 2q");
        let mut generic = base.clone();
        generic
            .apply_matrix_nq(&[q0, q1], &flat, &CancelToken::new())
            .expect("generic 2q");
        max_error = max_error.max(max_abs_difference(&generic.data, &specialized.data));
        cases += 1;
    }
    let no_features = CpuFeatures {
        sse2: false,
        avx2: false,
        fma: false,
        asm_kernel_build: false,
    };
    let refusal = [
        no_features.resolve(KernelMode::Sse2).is_err(),
        no_features.resolve(KernelMode::Avx2).is_err(),
        no_features.resolve(KernelMode::AsmSse2).is_err(),
        no_features.resolve(KernelMode::Optimized).unwrap() == qrt_sim::CpuKernel::Scalar,
    ];
    serde_json::json!({
        "schema": "qrt-cpu-dispatch/1",
        "dispatch": cpu_dispatch_report(),
        "checked_modes": checked_modes,
        "differential_cases": cases,
        "max_abs_error": max_error,
        "f64_tolerance": 1e-12,
        "forced_dispatch_refusal": {
            "sse2_refused": refusal[0],
            "avx2_refused": refusal[1],
            "asm_refused": refusal[2],
            "optimized_falls_back_to_scalar": refusal[3],
        },
        "pass": max_error <= 1e-12 && refusal.iter().all(|value| *value),
    })
}

fn benchmark(args: &[String]) -> Result<serde_json::Value, String> {
    let qubits: usize = parse_arg(args, "--qubits", 20usize);
    if qubits == 0 || qubits >= 31 {
        return Err("--qubits must be in 1..=30 for this benchmark".to_string());
    }
    let repeats: usize = parse_arg(args, "--repeats", 5usize).max(1);
    let seed: u64 = parse_arg(args, "--seed", 42u64);
    let gate = arg_value(args, "--gate").unwrap_or_else(|| "1q".to_string());
    let kernel_name = arg_value(args, "--kernel").unwrap_or_else(|| "optimized".to_string());
    let kernel =
        KernelMode::parse(&kernel_name).ok_or_else(|| format!("unknown kernel {kernel_name:?}"))?;
    let settings = thread_settings().map_err(|error| error.message)?;
    let limits = Limits {
        max_qubits: qubits.max(1),
        max_state_bytes: 2 * 1024 * 1024 * 1024,
        ..Limits::default()
    };
    let mut state = StateVector::zero(qubits, &limits).map_err(|error| error.message)?;
    let mut rng = Rng::from_seed(seed);
    for amplitude in &mut state.data {
        *amplitude = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
    }
    let matrix1 = [
        [
            C64::new(std::f64::consts::FRAC_1_SQRT_2, 0.0),
            C64::new(std::f64::consts::FRAC_1_SQRT_2, 0.0),
        ],
        [
            C64::new(std::f64::consts::FRAC_1_SQRT_2, 0.0),
            C64::new(-std::f64::consts::FRAC_1_SQRT_2, 0.0),
        ],
    ];
    let mut matrix2 = [[C64::ZERO; 4]; 4];
    matrix2[0][0] = C64::ONE;
    matrix2[1][1] = C64::ONE;
    matrix2[2][3] = C64::ONE;
    matrix2[3][2] = C64::ONE;
    let cancel = CancelToken::new();
    let apply = |state: &mut StateVector| -> Result<(), String> {
        match gate.as_str() {
            "1q" => state
                .apply_matrix_1q(0, &matrix1, kernel, &cancel)
                .map_err(|error| error.message),
            "2q" => state
                .apply_matrix_2q(0, 1, &matrix2, &cancel)
                .map_err(|error| error.message),
            other => Err(format!("unknown --gate {other:?}")),
        }
    };
    // One untimed warmup so the first serial run is not systematically cold.
    apply(&mut state)?;
    let mut timings = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let start = Instant::now();
        apply(&mut state)?;
        timings.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let mut sorted = timings.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    Ok(serde_json::json!({
        "schema": "qrt-cpu-bench/1",
        "qubits": qubits,
        "amplitudes": 1usize << qubits,
        "gate": gate,
        "kernel": kernel.as_str(),
        "seed": seed,
        "repeats": repeats,
        "timings_ms": timings,
        "median_ms": median,
        "min_ms": sorted.first().copied().unwrap_or(0.0),
        "checksum": checksum(&state.data),
        "thread_settings": settings,
        "parallel_min_amplitudes_1q": qrt_sim::PARALLEL_MIN_AMPLITUDES_1Q,
        "parallel_min_amplitudes_2q": qrt_sim::PARALLEL_MIN_AMPLITUDES_2Q,
        "dispatch": cpu_dispatch_report(),
    }))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = arg_value(&args, "--mode").unwrap_or_else(|| "bench".to_string());
    let result = match mode.as_str() {
        "dispatch" => Ok(dispatch_check()),
        "features" => Ok(serde_json::json!({
            "schema": "qrt-cpu-features/1",
            "dispatch": cpu_dispatch_report(),
        })),
        "bench" => benchmark(&args),
        other => Err(format!("unknown --mode {other:?}")),
    };
    match result {
        Ok(value) => {
            println!("{}", serde_json::to_string(&value).expect("json"));
            if value.get("pass").and_then(|pass| pass.as_bool()) == Some(false) {
                std::process::exit(1);
            }
        }
        Err(error) => {
            println!("{}", serde_json::json!({"ok": false, "error": error}));
            std::process::exit(2);
        }
    }
}
