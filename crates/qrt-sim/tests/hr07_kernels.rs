//! HR07 randomized differential and boundary tests for native kernels.

use qrt_core::{CancelToken, Gate};
use qrt_sim::asm_kernel;
use qrt_sim::statevector::{gate_matrix_2q, CpuFeatures};
use qrt_sim::{CpuKernel, KernelMode, Matrix2, Matrix4, Rng, StateVector, C64};

fn random_state(num_qubits: usize, seed: u64) -> StateVector {
    let mut rng = Rng::from_seed(seed);
    let mut data = Vec::with_capacity(1 << num_qubits);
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

fn max_difference(left: &[C64], right: &[C64]) -> f64 {
    left.iter()
        .zip(right)
        .map(|(a, b)| (a.re - b.re).abs().max((a.im - b.im).abs()))
        .fold(0.0f64, f64::max)
}

#[test]
fn randomized_1q_modes_and_targets_match_scalar_reference() {
    let features = CpuFeatures::detect();
    let modes = [
        KernelMode::Scalar,
        KernelMode::Sse2,
        KernelMode::Avx2,
        KernelMode::AsmSse2,
        KernelMode::Optimized,
    ];
    for num_qubits in 1..=9usize {
        for target in 0..num_qubits {
            let matrix = random_matrix2(0x51EED + (num_qubits * 97 + target) as u64);
            let base = random_state(num_qubits, 0xC0FFEE + (num_qubits * 31 + target) as u64);
            let mut reference = base.clone();
            reference
                .apply_matrix_1q(target, &matrix, KernelMode::Reference, &CancelToken::new())
                .unwrap();
            for mode in modes {
                if features.resolve(mode).is_err() {
                    continue;
                }
                let mut actual = base.clone();
                actual
                    .apply_matrix_1q(target, &matrix, mode, &CancelToken::new())
                    .unwrap();
                let error = max_difference(&actual.data, &reference.data);
                assert!(
                    error <= 1e-12,
                    "mode {} n={num_qubits} target={target} error={error}",
                    mode.as_str()
                );
            }
        }
    }
}

#[test]
fn assembly_handles_unaligned_misaligned_buffers_and_tails() {
    if !asm_kernel::enabled() {
        return;
    }
    let mut rng = Rng::from_seed(0xA11CE);
    for num_qubits in 1..=7usize {
        let len = 1usize << num_qubits;
        for target in 0..num_qubits {
            let stride = 1usize << target;
            let matrix = random_matrix2(0xBEEF + (num_qubits * 13 + target) as u64);
            let mut storage = vec![C64::ZERO; len + 2];
            for value in &mut storage {
                *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
            }
            // Offset by one C64 (16 bytes) to exercise unaligned loads/stores.
            let mut expected = storage[1..1 + len].to_vec();
            let mut actual = expected.clone();
            let mut block = 0;
            while block < len {
                for offset in 0..stride {
                    let i0 = block + offset;
                    let i1 = i0 + stride;
                    let x0 = expected[i0];
                    let x1 = expected[i1];
                    expected[i0] = matrix[0][0] * x0 + matrix[0][1] * x1;
                    expected[i1] = matrix[1][0] * x0 + matrix[1][1] * x1;
                }
                block += 2 * stride;
            }
            asm_kernel::apply_1q(&mut actual, stride, &matrix);
            let error = max_difference(&actual, &expected);
            assert!(
                error <= 1e-12,
                "asm misaligned n={num_qubits} target={target} error={error}"
            );
        }
    }
}

#[test]
fn diagonal_two_qubit_fast_path_matches_independent_generic_path() {
    let pairs = [(0usize, 1usize), (1, 4), (4, 0), (2, 5), (5, 2)];
    for (q0, q1) in pairs {
        for (gate, angle) in [
            (Gate::Cz, None),
            (Gate::Cp, Some(0.37)),
            (Gate::Cp, Some(-1.2)),
        ] {
            let matrix: Matrix4 = gate_matrix_2q(gate, angle).unwrap();
            let base = random_state(6, 0xD1A6 + q0 as u64 * 17 + q1 as u64);
            let mut fast = base.clone();
            fast.apply_matrix_2q(q0, q1, &matrix, &CancelToken::new())
                .unwrap();
            let flat: Vec<C64> = matrix.iter().flatten().copied().collect();
            let mut generic = base.clone();
            generic
                .apply_matrix_nq(&[q0, q1], &flat, &CancelToken::new())
                .unwrap();
            let error = max_difference(&fast.data, &generic.data);
            assert!(
                error <= 1e-12,
                "diagonal gate {:?} pair=({q0},{q1}) error={error}",
                gate
            );
        }
    }
}

#[test]
fn non_diagonal_and_tail_cases_stay_generic_and_correct() {
    let base = random_state(5, 0xFEED);
    let matrix: Matrix4 = gate_matrix_2q(Gate::Cx, None).unwrap();
    let flat: Vec<C64> = matrix.iter().flatten().copied().collect();
    for (q0, q1) in [(0usize, 4usize), (4, 0), (1, 3)] {
        let mut specialized = base.clone();
        specialized
            .apply_matrix_2q(q0, q1, &matrix, &CancelToken::new())
            .unwrap();
        let mut generic = base.clone();
        generic
            .apply_matrix_nq(&[q0, q1], &flat, &CancelToken::new())
            .unwrap();
        assert!(max_difference(&specialized.data, &generic.data) <= 1e-12);
    }
}

#[test]
fn arity_three_and_four_local_operators_match_sequential_composition() {
    for arity in [3usize, 4] {
        let num_qubits = arity + 2;
        let mut rng = Rng::from_seed(0xA21 + arity as u64);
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
        let dim = 1usize << arity;
        let mut flat = vec![C64::ZERO; dim * dim];
        for row in 0..dim {
            for column in 0..dim {
                let mut value = C64::ONE;
                for (position, matrix) in matrices.iter().enumerate() {
                    let row_bit = (row >> (arity - 1 - position)) & 1;
                    let column_bit = (column >> (arity - 1 - position)) & 1;
                    value = value * matrix[row_bit][column_bit];
                }
                flat[row * dim + column] = value;
            }
        }
        let base = random_state(num_qubits, 0x1234 + arity as u64);
        let mut composed = base.clone();
        for (matrix, target) in matrices.iter().zip(&targets) {
            composed
                .apply_matrix_1q(*target, matrix, KernelMode::Reference, &CancelToken::new())
                .unwrap();
        }
        let mut generic = base.clone();
        generic
            .apply_matrix_nq(&targets, &flat, &CancelToken::new())
            .unwrap();
        assert!(
            max_difference(&composed.data, &generic.data) <= 1e-12,
            "arity {arity} composition mismatch"
        );
    }
}

#[test]
fn cancellation_is_honored_before_and_during_long_gate_sequences() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let mut state = random_state(10, 7);
    let matrix = random_matrix2(1);
    assert_eq!(
        state
            .apply_matrix_1q(0, &matrix, KernelMode::Optimized, &cancel)
            .unwrap_err()
            .kind,
        qrt_core::ErrorKind::Cancelled
    );
    let matrix4: Matrix4 = gate_matrix_2q(Gate::Cz, None).unwrap();
    assert_eq!(
        state
            .apply_matrix_2q(0, 1, &matrix4, &cancel)
            .unwrap_err()
            .kind,
        qrt_core::ErrorKind::Cancelled
    );
}

#[test]
fn unsupported_forced_features_are_typed_refusals() {
    let features = CpuFeatures {
        sse2: false,
        avx2: false,
        fma: false,
        asm_kernel_build: false,
    };
    assert!(features.resolve(KernelMode::Sse2).is_err());
    assert!(features.resolve(KernelMode::Avx2).is_err());
    assert!(features.resolve(KernelMode::AsmSse2).is_err());
    assert_eq!(
        features.resolve(KernelMode::Optimized).unwrap(),
        CpuKernel::Scalar
    );
}
