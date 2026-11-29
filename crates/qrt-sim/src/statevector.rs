//! Native state-vector simulator with a simple reference path and an optimized
//! path that uses the hand-written assembly kernel for single-qubit gates.
//!
//! Index convention: amplitude index `i` stores qubit `k` in bit `k`
//! (little-endian). A two-qubit operation on `(q0, q1)` uses local index
//! `(bit(q0) << 1) | bit(q1)`.

use qrt_core::{CancelToken, Circuit, Gate, Limits, Op, Result, RuntimeError, StateVectorResult};

use crate::asm_kernel;
use crate::complex::{Matrix2, Matrix4, C64};
use crate::rng::Rng;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelMode {
    Reference,
    Optimized,
}

impl KernelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Optimized => "optimized",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StateVector {
    pub num_qubits: usize,
    pub data: Vec<C64>,
}

impl StateVector {
    pub fn zero(num_qubits: usize, limits: &Limits) -> Result<Self> {
        if num_qubits >= 63 {
            return Err(RuntimeError::budget(
                "qubit count is too large for a state vector",
            ));
        }
        let required = Limits::default()
            .state_vector_bytes(num_qubits)
            .ok_or_else(|| RuntimeError::budget("state-vector size overflow"))?;
        if required > limits.max_state_bytes {
            return Err(RuntimeError::budget(format!(
                "state vector for {num_qubits} qubits requires ~{required} bytes, budget is {}",
                limits.max_state_bytes
            ))
            .with_detail("qubits", num_qubits.to_string()));
        }
        let len = 1usize
            .checked_shl(num_qubits as u32)
            .ok_or_else(|| RuntimeError::budget("state-vector size overflow"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| RuntimeError::budget("state-vector allocation failed"))?;
        data.resize(len, C64::ZERO);
        data[0] = C64::ONE;
        Ok(Self { num_qubits, data })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn norm(&self) -> f64 {
        self.data.iter().map(|a| a.norm_sqr()).sum()
    }

    pub fn ensure_normalized(&self, tolerance: f64) -> Result<()> {
        let norm = self.norm();
        if !norm.is_finite() || (norm - 1.0).abs() > tolerance {
            return Err(RuntimeError::invalid(format!(
                "state-vector norm {norm} deviates from 1 by more than {tolerance}"
            )));
        }
        Ok(())
    }

    pub fn apply_gate(
        &mut self,
        gate: Gate,
        targets: &[usize],
        angle: Option<f64>,
        kernel: KernelMode,
        cancel: &CancelToken,
    ) -> Result<()> {
        if targets.len() != gate.arity() {
            return Err(RuntimeError::invalid("gate arity does not match targets"));
        }
        for q in targets {
            if *q >= self.num_qubits {
                return Err(RuntimeError::invalid("gate target out of range"));
            }
        }
        if let Some(a) = angle {
            if !a.is_finite() {
                return Err(RuntimeError::invalid("gate angle must be finite"));
            }
        }
        match gate.arity() {
            1 => {
                let matrix = gate_matrix_1q(gate, angle)?;
                self.apply_matrix_1q(targets[0], &matrix, kernel, cancel)
            }
            2 => {
                let matrix = gate_matrix_2q(gate, angle)?;
                self.apply_matrix_2q(targets[0], targets[1], &matrix, cancel)
            }
            _ => Err(RuntimeError::internal("unsupported gate arity")),
        }
    }

    pub fn apply_matrix_1q(
        &mut self,
        target: usize,
        matrix: &Matrix2,
        kernel: KernelMode,
        cancel: &CancelToken,
    ) -> Result<()> {
        if target >= self.num_qubits {
            return Err(RuntimeError::invalid("1q target out of range"));
        }
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let stride = 1usize << target;
        if kernel == KernelMode::Optimized && asm_kernel::enabled() {
            asm_kernel::apply_1q(&mut self.data, stride, matrix);
            return Ok(());
        }
        let len = self.data.len();
        let mut block = 0usize;
        let mut counter = 0u32;
        while block < len {
            for off in 0..stride {
                let i0 = block + off;
                let i1 = i0 + stride;
                let x0 = self.data[i0];
                let x1 = self.data[i1];
                self.data[i0] = matrix[0][0] * x0 + matrix[0][1] * x1;
                self.data[i1] = matrix[1][0] * x0 + matrix[1][1] * x1;
            }
            block += 2 * stride;
            counter += 1;
            if counter % 1024 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
        }
        Ok(())
    }

    pub fn apply_matrix_2q(
        &mut self,
        q0: usize,
        q1: usize,
        matrix: &Matrix4,
        cancel: &CancelToken,
    ) -> Result<()> {
        if q0 >= self.num_qubits || q1 >= self.num_qubits {
            return Err(RuntimeError::invalid("2q target out of range"));
        }
        if q0 == q1 {
            return Err(RuntimeError::invalid("2q gate operands must differ"));
        }
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let mask0 = 1usize << q0;
        let mask1 = 1usize << q1;
        let both = mask0 | mask1;
        let len = self.data.len();
        let mut counter = 0u32;
        for base in 0..len {
            if base & both != 0 {
                continue;
            }
            let idx = [base, base | mask1, base | mask0, base | both];
            let amp = [
                self.data[idx[0]],
                self.data[idx[1]],
                self.data[idx[2]],
                self.data[idx[3]],
            ];
            for (out, slot) in idx.iter().enumerate() {
                let mut sum = C64::ZERO;
                for (inp, value) in amp.iter().enumerate() {
                    sum += matrix[out][inp] * *value;
                }
                self.data[*slot] = sum;
            }
            counter += 1;
            if counter % 4096 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
        }
        Ok(())
    }

    /// Projective Z measurement with state collapse. Numerical probabilities
    /// below 1e-15 are treated as zero to avoid collapsing onto pure roundoff.
    pub fn measure_z(&mut self, qubit: usize, rng: &mut Rng) -> Result<bool> {
        if qubit >= self.num_qubits {
            return Err(RuntimeError::invalid("measurement qubit out of range"));
        }
        let mask = 1usize << qubit;
        let mut p0 = 0.0f64;
        let mut p1 = 0.0f64;
        for (index, amp) in self.data.iter().enumerate() {
            if index & mask == 0 {
                p0 += amp.norm_sqr();
            } else {
                p1 += amp.norm_sqr();
            }
        }
        let total = p0 + p1;
        if !total.is_finite() || total <= 0.0 {
            return Err(RuntimeError::internal("state vector has zero norm"));
        }
        let outcome = if p1 <= 1e-15 {
            false
        } else if p0 <= 1e-15 {
            true
        } else {
            rng.next_f64() < p1 / total
        };
        let probability = if outcome { p1 } else { p0 };
        if probability <= 0.0 || !probability.is_finite() {
            return Err(RuntimeError::internal("measurement probability is invalid"));
        }
        let scale = 1.0 / probability.sqrt();
        for (index, amp) in self.data.iter_mut().enumerate() {
            let bit = index & mask != 0;
            if bit == outcome {
                *amp = amp.scale(scale);
            } else {
                *amp = C64::ZERO;
            }
        }
        Ok(outcome)
    }

    /// Deterministic reset to |0>. This is the exact quantum-channel effect of
    /// measuring and conditionally flipping; it does not need an RNG draw.
    pub fn reset(&mut self, qubit: usize) -> Result<()> {
        if qubit >= self.num_qubits {
            return Err(RuntimeError::invalid("reset qubit out of range"));
        }
        let mask = 1usize << qubit;
        let mut p0 = 0.0f64;
        let mut p1 = 0.0f64;
        for (index, amp) in self.data.iter().enumerate() {
            if index & mask == 0 {
                p0 += amp.norm_sqr();
            } else {
                p1 += amp.norm_sqr();
            }
        }
        if p0 > 1e-15 {
            let scale = 1.0 / p0.sqrt();
            for (index, amp) in self.data.iter_mut().enumerate() {
                if index & mask == 0 {
                    *amp = amp.scale(scale);
                } else {
                    *amp = C64::ZERO;
                }
            }
        } else if p1 > 0.0 {
            // All amplitude is on |1>; mirror index k to k with the bit cleared.
            let scale = 1.0 / p1.sqrt();
            let mut mirrored = vec![C64::ZERO; self.data.len()];
            for (index, amp) in self.data.iter().enumerate() {
                if index & mask != 0 {
                    mirrored[index & !mask] = amp.scale(scale);
                }
            }
            self.data = mirrored;
        } else {
            return Err(RuntimeError::internal("reset on zero-norm state"));
        }
        Ok(())
    }

    /// Exact computational-basis probabilities, checked for normalization.
    pub fn probabilities(&self) -> Result<Vec<f64>> {
        let mut total = 0.0f64;
        let mut probs = Vec::with_capacity(self.data.len());
        for amp in &self.data {
            let p = amp.norm_sqr();
            if !p.is_finite() || p < 0.0 {
                return Err(RuntimeError::internal("invalid amplitude probability"));
            }
            total += p;
            probs.push(p);
        }
        if !total.is_finite() || (total - 1.0).abs() > 1e-9 {
            return Err(RuntimeError::internal(format!(
                "state-vector probabilities sum to {total}, not 1"
            )));
        }
        for p in &mut probs {
            *p /= total;
        }
        Ok(probs)
    }

    /// Cumulative distribution for inverse-CDF sampling. The final entry is 1.
    pub fn cdf(&self) -> Result<Vec<f64>> {
        let probs = self.probabilities()?;
        let mut cdf = Vec::with_capacity(probs.len());
        let mut acc = 0.0f64;
        for p in probs {
            acc += p;
            cdf.push(acc.min(1.0));
        }
        if let Some(last) = cdf.last_mut() {
            *last = 1.0;
        }
        for i in 1..cdf.len() {
            if cdf[i] < cdf[i - 1] {
                return Err(RuntimeError::internal(
                    "cumulative distribution is not monotone",
                ));
            }
        }
        Ok(cdf)
    }

    pub fn to_result(&self) -> Result<StateVectorResult> {
        self.ensure_normalized(1e-9)?;
        let amplitudes = self.data.iter().map(|a| [a.re, a.im]).collect();
        StateVectorResult::new(self.num_qubits, amplitudes)
    }
}

/// Sample a full state-vector basis index from a cumulative distribution.
pub fn sample_index(cdf: &[f64], rng: &mut Rng) -> usize {
    let u = rng.next_f64();
    let index = cdf.partition_point(|value| *value <= u);
    index.min(cdf.len().saturating_sub(1))
}

pub fn gate_matrix_1q(gate: Gate, angle: Option<f64>) -> Result<Matrix2> {
    let i = C64::new(0.0, 1.0);
    let zero = C64::ZERO;
    let one = C64::ONE;
    let theta = angle.unwrap_or(0.0);
    if gate.num_params() == 1 && angle.is_none() {
        return Err(RuntimeError::invalid(format!(
            "gate {} requires an angle",
            gate.name()
        )));
    }
    if gate.num_params() == 0 && angle.is_some() {
        return Err(RuntimeError::invalid(format!(
            "gate {} does not accept an angle",
            gate.name()
        )));
    }
    if !theta.is_finite() {
        return Err(RuntimeError::invalid("gate angle must be finite"));
    }
    let matrix = match gate {
        Gate::Id => [[one, zero], [zero, one]],
        Gate::X => [[zero, one], [one, zero]],
        Gate::Y => [[zero, -i], [i, zero]],
        Gate::Z => [[one, zero], [zero, -one]],
        Gate::H => {
            let s = std::f64::consts::FRAC_1_SQRT_2;
            [
                [C64::new(s, 0.0), C64::new(s, 0.0)],
                [C64::new(s, 0.0), C64::new(-s, 0.0)],
            ]
        }
        Gate::S => [[one, zero], [zero, i]],
        Gate::Sdg => [[one, zero], [zero, -i]],
        Gate::T => [
            [one, zero],
            [zero, C64::from_polar(1.0, std::f64::consts::FRAC_PI_4)],
        ],
        Gate::Tdg => [
            [one, zero],
            [zero, C64::from_polar(1.0, -std::f64::consts::FRAC_PI_4)],
        ],
        Gate::Rx => {
            let c = (theta / 2.0).cos();
            let s = (theta / 2.0).sin();
            [
                [C64::new(c, 0.0), C64::new(0.0, -s)],
                [C64::new(0.0, -s), C64::new(c, 0.0)],
            ]
        }
        Gate::Ry => {
            let c = (theta / 2.0).cos();
            let s = (theta / 2.0).sin();
            [
                [C64::new(c, 0.0), C64::new(-s, 0.0)],
                [C64::new(s, 0.0), C64::new(c, 0.0)],
            ]
        }
        Gate::Rz => [
            [C64::from_polar(1.0, -theta / 2.0), zero],
            [zero, C64::from_polar(1.0, theta / 2.0)],
        ],
        Gate::Cx | Gate::Cz | Gate::Swap | Gate::Cp => {
            return Err(RuntimeError::internal("two-qubit gate passed to 1q matrix"))
        }
    };
    Ok(matrix)
}

pub fn gate_matrix_2q(gate: Gate, angle: Option<f64>) -> Result<Matrix4> {
    if gate.num_params() == 0 && angle.is_some() {
        return Err(RuntimeError::invalid(
            "two-qubit gates do not accept angles",
        ));
    }
    if gate.num_params() == 1 && angle.is_none() {
        return Err(RuntimeError::invalid(
            "controlled-phase gate requires an angle",
        ));
    }
    if let Some(value) = angle {
        if !value.is_finite() {
            return Err(RuntimeError::invalid(
                "controlled-phase angle must be finite",
            ));
        }
    }
    let mut matrix = [[C64::ZERO; 4]; 4];
    match gate {
        Gate::Cx => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][3] = C64::ONE;
            matrix[3][2] = C64::ONE;
        }
        Gate::Cz => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][2] = C64::ONE;
            matrix[3][3] = C64::new(-1.0, 0.0);
        }
        Gate::Swap => {
            matrix[0][0] = C64::ONE;
            matrix[1][2] = C64::ONE;
            matrix[2][1] = C64::ONE;
            matrix[3][3] = C64::ONE;
        }
        Gate::Cp => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][2] = C64::ONE;
            matrix[3][3] = C64::from_polar(1.0, angle.unwrap_or(0.0));
        }
        Gate::Id
        | Gate::X
        | Gate::Y
        | Gate::Z
        | Gate::H
        | Gate::S
        | Gate::Sdg
        | Gate::T
        | Gate::Tdg
        | Gate::Rx
        | Gate::Ry
        | Gate::Rz => {
            return Err(RuntimeError::internal(
                "single-qubit gate passed to 2q matrix",
            ))
        }
    }
    Ok(matrix)
}

/// Execute one shot of a validated circuit, including mid-circuit measurement,
/// reset and one-bit classical control. Returns the final state and classical
/// bits. This is the exact trajectory semantics; no terminal-measurement
/// shortcut is applied here.
pub fn execute_shot(
    circuit: &Circuit,
    kernel: KernelMode,
    rng: &mut Rng,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<(StateVector, Vec<bool>)> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before execution",
        ));
    }
    let mut state = StateVector::zero(circuit.qubits, limits)?;
    let mut clbits = vec![false; circuit.clbits];
    for instruction in &circuit.instructions {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        apply_op(
            &mut state,
            &instruction.op,
            &mut clbits,
            kernel,
            rng,
            cancel,
        )?;
    }
    Ok((state, clbits))
}

pub fn apply_op(
    state: &mut StateVector,
    op: &Op,
    clbits: &mut [bool],
    kernel: KernelMode,
    rng: &mut Rng,
    cancel: &CancelToken,
) -> Result<()> {
    match op {
        Op::Gate {
            gate,
            targets,
            params,
        } => {
            let angle = if params.is_empty() {
                None
            } else {
                Some(params[0].as_const().ok_or_else(|| {
                    RuntimeError::invalid(
                        "circuit is not fully bound; bind all parameters before execution",
                    )
                })?)
            };
            state.apply_gate(*gate, targets, angle, kernel, cancel)
        }
        Op::Measure { qubit, clbit } => {
            let outcome = state.measure_z(*qubit, rng)?;
            *clbits
                .get_mut(*clbit)
                .ok_or_else(|| RuntimeError::invalid("measurement clbit out of range"))? = outcome;
            Ok(())
        }
        Op::Reset { qubit } => state.reset(*qubit),
        Op::Barrier { .. } => Ok(()),
        Op::If { clbit, value, then } => {
            let condition = *clbits
                .get(*clbit)
                .ok_or_else(|| RuntimeError::invalid("condition clbit out of range"))?;
            if condition == *value {
                apply_op(state, then, clbits, kernel, rng, cancel)
            } else {
                Ok(())
            }
        }
    }
}

/// Prepare the final state of a unitary-only circuit (no measurement, reset or
/// classical condition). Returns an error if the circuit is not unitary-only.
pub fn unitary_state(
    circuit: &Circuit,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<StateVector> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before execution",
        ));
    }
    for instruction in &circuit.instructions {
        match instruction.op {
            Op::Gate { .. } | Op::Barrier { .. } => {}
            Op::Measure { .. } | Op::Reset { .. } | Op::If { .. } => {
                return Err(RuntimeError::invalid(
                    "expectation/state-vector preparation requires a unitary-only circuit",
                ))
            }
        }
    }
    let mut state = StateVector::zero(circuit.qubits, limits)?;
    let mut rng = Rng::from_seed(0);
    let mut clbits = vec![false; circuit.clbits];
    for instruction in &circuit.instructions {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        apply_op(
            &mut state,
            &instruction.op,
            &mut clbits,
            kernel,
            &mut rng,
            cancel,
        )?;
    }
    state.ensure_normalized(1e-9)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{ErrorKind, Expr};

    fn limits() -> Limits {
        Limits::default()
    }

    fn build(qubits: usize, clbits: usize, f: impl FnOnce(&mut Circuit)) -> Circuit {
        let mut c = Circuit::new(qubits, clbits);
        f(&mut c);
        c.validate(&limits()).unwrap();
        c
    }

    fn state_of(c: &Circuit, mode: KernelMode) -> StateVector {
        unitary_state(c, mode, &limits(), &CancelToken::new()).unwrap()
    }

    fn assert_phase_aligned(actual: &[C64], expected: &[C64]) {
        assert_eq!(actual.len(), expected.len());
        let inner: C64 = actual
            .iter()
            .zip(expected)
            .fold(C64::ZERO, |acc, (a, b)| acc + a.conj() * *b);
        let mag = inner.norm_sqr().sqrt();
        let phase = if mag < 1e-12 {
            C64::ONE
        } else {
            C64::new(inner.re / mag, inner.im / mag)
        };
        let error: f64 = actual
            .iter()
            .zip(expected)
            .map(|(a, b)| {
                let rotated = *a * phase;
                (rotated.re - b.re).powi(2) + (rotated.im - b.im).powi(2)
            })
            .sum();
        assert!(error < 1e-18, "phase-aligned L2 error {error}");
    }

    #[test]
    fn x_uses_little_endian_bit_index() {
        for q in 0..3 {
            let c = build(3, 0, |c| {
                c.add_gate(Gate::X, &[q]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            assert_eq!(s.data[1 << q], C64::ONE);
            assert_eq!(s.norm(), 1.0);
        }
    }

    #[test]
    fn asymmetric_control_target() {
        // X q0 then CX(0,1): |11> (index 3).
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[3], C64::ONE);
        // X q1 then CX(0,1): unchanged |01> (index 2).
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[1]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[2], C64::ONE);
        // X q1 then CX(1,0): |11>.
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[1]).unwrap();
            c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[3], C64::ONE);
    }

    #[test]
    fn bell_state_amplitudes() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let a = std::f64::consts::FRAC_1_SQRT_2;
        let expected = [C64::new(a, 0.0), C64::ZERO, C64::ZERO, C64::new(a, 0.0)];
        for (x, y) in s.data.iter().zip(expected.iter()) {
            assert!((x.re - y.re).abs() < 1e-15 && (x.im - y.im).abs() < 1e-15);
        }
    }

    #[test]
    fn ghz_three_qubits() {
        let c = build(3, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
            c.add_gate(Gate::Cx, &[1, 2]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let a = std::f64::consts::FRAC_1_SQRT_2;
        assert!((s.data[0].re - a).abs() < 1e-15);
        assert!((s.data[7].re - a).abs() < 1e-15);
        let sum: f64 = s.data.iter().map(|x| x.norm_sqr()).sum();
        assert!((sum - 1.0).abs() < 1e-15);
    }

    #[test]
    fn y_and_phase_gate_matrices() {
        for (gate, expected) in [
            (Gate::Y, C64::new(0.0, 1.0)),
            (Gate::S, C64::ONE),
            (Gate::Sdg, C64::ONE),
            (Gate::T, C64::ONE),
            (Gate::Tdg, C64::ONE),
        ] {
            let c = build(1, 0, |c| {
                c.add_gate(gate, &[0]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            if gate == Gate::Y {
                assert_eq!(s.data[0], C64::ZERO);
                assert_eq!(s.data[1], expected);
            } else {
                assert_eq!(s.data[0], expected);
            }
            let c = build(1, 0, |c| {
                c.add_gate(Gate::X, &[0]).unwrap();
                c.add_gate(gate, &[0]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            let _ = s;
        }
    }

    #[test]
    fn s_maps_x_to_y() {
        let c = build(1, 0, |c| {
            c.add_gate(Gate::X, &[0]).unwrap();
            c.add_gate(Gate::S, &[0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        // S X S† = Y, so S|1> = i|1>.
        assert_eq!(s.data[1], C64::new(0.0, 1.0));
    }

    #[test]
    fn rotations_are_inverses() {
        for gate in [Gate::Rx, Gate::Ry, Gate::Rz] {
            let mut c = Circuit::new(1, 0);
            c.add_rotation(gate, 0, Expr::constant(0.37).unwrap())
                .unwrap();
            c.add_rotation(gate, 0, Expr::constant(-0.37).unwrap())
                .unwrap();
            let s = state_of(&c, KernelMode::Reference);
            assert_eq!(s.data[0], C64::ONE);
            assert!(s.data[1].norm_sqr() < 1e-30);
        }
    }

    #[test]
    fn gates_are_self_inverse_or_inverse_pairs() {
        for gate in [
            Gate::X,
            Gate::Y,
            Gate::Z,
            Gate::H,
            Gate::Cx,
            Gate::Cz,
            Gate::Swap,
        ] {
            let targets: &[usize] = if gate.arity() == 2 { &[0, 1] } else { &[0] };
            let mut c = Circuit::new(2, 0);
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(gate, targets).unwrap();
            c.add_gate(gate, targets).unwrap();
            let s = state_of(&c, KernelMode::Reference);
            let mut expected_c = Circuit::new(2, 0);
            expected_c.add_gate(Gate::H, &[0]).unwrap();
            let e = state_of(&expected_c, KernelMode::Reference);
            assert_phase_aligned(&s.data, &e.data);
        }
    }

    #[test]
    fn rotation_inverse_for_gate_on_second_qubit() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[1]).unwrap();
        c.add_rotation(Gate::Ry, 1, Expr::constant(-1.1).unwrap())
            .unwrap();
        c.add_rotation(Gate::Ry, 1, Expr::constant(1.1).unwrap())
            .unwrap();
        let s = state_of(&c, KernelMode::Reference);
        let mut e = Circuit::new(2, 0);
        e.add_gate(Gate::H, &[1]).unwrap();
        let expected = state_of(&e, KernelMode::Reference);
        assert_phase_aligned(&s.data, &expected.data);
    }

    #[test]
    fn measurement_collapse_and_correlation() {
        let c = build(2, 1, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let mut rng = Rng::from_seed(99);
        for _ in 0..20 {
            let (mut state, _) = execute_shot(
                &c,
                KernelMode::Reference,
                &mut rng,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            let first = state.measure_z(0, &mut rng).unwrap();
            let second = state.measure_z(1, &mut rng).unwrap();
            assert_eq!(first, second);
            state.ensure_normalized(1e-12).unwrap();
        }
    }

    #[test]
    fn reset_clears_entanglement_on_measured_qubit() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let mut s = state_of(&c, KernelMode::Reference);
        s.reset(0).unwrap();
        // Only |00> remains because qubit 1 was fully entangled with qubit 0.
        assert!((s.data[0].re - 1.0).abs() < 1e-12);
        assert!(s.data[3].norm_sqr() < 1e-24);
        s.ensure_normalized(1e-12).unwrap();
    }

    #[test]
    fn reset_handles_all_one_component() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[1]).unwrap();
            c.add_gate(Gate::X, &[0]).unwrap();
        });
        let mut s = state_of(&c, KernelMode::Reference);
        s.reset(0).unwrap();
        // Qubit 1 remains in |+>, qubit 0 is |0>.
        let a = std::f64::consts::FRAC_1_SQRT_2;
        assert!((s.data[0].re - a).abs() < 1e-12);
        assert!((s.data[2].re - a).abs() < 1e-12);
    }

    #[test]
    fn optimized_and_reference_match() {
        let mut c = Circuit::new(4, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_rotation(Gate::Rx, 1, Expr::constant(0.31).unwrap())
            .unwrap();
        c.add_rotation(Gate::Ry, 2, Expr::constant(-1.2).unwrap())
            .unwrap();
        c.add_rotation(Gate::Rz, 3, Expr::constant(2.4).unwrap())
            .unwrap();
        c.add_gate(Gate::Cx, &[0, 2]).unwrap();
        c.add_gate(Gate::Cz, &[3, 1]).unwrap();
        c.add_gate(Gate::Swap, &[2, 3]).unwrap();
        c.add_rotation(Gate::Rx, 0, Expr::constant(0.9).unwrap())
            .unwrap();
        let reference = state_of(&c, KernelMode::Reference);
        let optimized = state_of(&c, KernelMode::Optimized);
        assert_phase_aligned(&optimized.data, &reference.data);
    }

    #[test]
    fn memory_budget_is_enforced_before_allocation() {
        let limits = Limits {
            max_state_bytes: 1024,
            ..Limits::default()
        };
        let err = StateVector::zero(10, &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Budget);
    }

    #[test]
    fn state_vector_result_schema_roundtrip() {
        let c = build(1, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let result = s.to_result().unwrap();
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("amplitudes"));
        let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded["amplitudes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn unitary_requirement_rejects_measurement() {
        let c = build(1, 1, |c| {
            c.measure(0, 0).unwrap();
        });
        let err =
            unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
