//! Exact Clifford stabilizer simulation using an Aaronson–Gottesman tableau
//! with both destabilizers and stabilizers. Rows are packed into `u64` words so
//! each Pauli row update is word-parallel; measurement follows the standard
//! tableau rules, including the deterministic-sign resolver, so no Gaussian
//! elimination over the whole group is needed per measurement.
//!
//! Non-Clifford gates are rejected, never approximated.

use std::collections::BTreeMap;

use qrt_core::{
    format_bitstring, CancelToken, Circuit, Counts, Gate, Limits, Op, Result, RuntimeError,
};

use crate::rng::Rng;
use crate::sampling::terminal_measurement_map;
use crate::statevector::KernelMode;

const WORD_BITS: usize = 64;

#[derive(Debug, Clone)]
pub struct StabilizerState {
    n: usize,
    words: usize,
    rows: usize,
    x: Vec<u64>,
    z: Vec<u64>,
    r: Vec<bool>,
}

impl StabilizerState {
    pub fn new_zero(n: usize) -> Self {
        let words = n.div_ceil(WORD_BITS);
        let rows = n.saturating_mul(2);
        let mut state = Self {
            n,
            words,
            rows,
            x: vec![0u64; rows.saturating_mul(words)],
            z: vec![0u64; rows.saturating_mul(words)],
            r: vec![false; rows],
        };
        for qubit in 0..n {
            // Destabilizer row `i` starts as X_i; stabilizer row `n+i` as Z_i.
            state.set_x_bit(qubit, qubit, true);
            state.set_z_bit(n + qubit, qubit, true);
        }
        state
    }

    pub fn num_qubits(&self) -> usize {
        self.n
    }

    #[inline]
    fn x_bit(&self, row: usize, qubit: usize) -> bool {
        self.x[row * self.words + qubit / WORD_BITS] & (1u64 << (qubit % WORD_BITS)) != 0
    }

    #[inline]
    fn z_bit(&self, row: usize, qubit: usize) -> bool {
        self.z[row * self.words + qubit / WORD_BITS] & (1u64 << (qubit % WORD_BITS)) != 0
    }

    #[inline]
    fn set_x_bit(&mut self, row: usize, qubit: usize, value: bool) {
        let word = row * self.words + qubit / WORD_BITS;
        let mask = 1u64 << (qubit % WORD_BITS);
        if value {
            self.x[word] |= mask;
        } else {
            self.x[word] &= !mask;
        }
    }

    #[inline]
    fn set_z_bit(&mut self, row: usize, qubit: usize, value: bool) {
        let word = row * self.words + qubit / WORD_BITS;
        let mask = 1u64 << (qubit % WORD_BITS);
        if value {
            self.z[word] |= mask;
        } else {
            self.z[word] &= !mask;
        }
    }

    #[inline]
    fn toggle_x_bit(&mut self, row: usize, qubit: usize) {
        self.x[row * self.words + qubit / WORD_BITS] ^= 1u64 << (qubit % WORD_BITS);
    }

    #[inline]
    fn toggle_z_bit(&mut self, row: usize, qubit: usize) {
        self.z[row * self.words + qubit / WORD_BITS] ^= 1u64 << (qubit % WORD_BITS);
    }

    /// Exact Pauli phase of a row in `i^p X^x Z^z` form (p in 0..4).
    fn row_phase(&self, row: usize) -> u8 {
        let mut overlap = 0u32;
        for word in 0..self.words {
            overlap +=
                (self.x[row * self.words + word] & self.z[row * self.words + word]).count_ones();
        }
        ((overlap % 4) as u8 + if self.r[row] { 2 } else { 0 }) % 4
    }

    fn set_row_phase(&mut self, row: usize, phase: u8) {
        let mut overlap = 0u32;
        for word in 0..self.words {
            overlap +=
                (self.x[row * self.words + word] & self.z[row * self.words + word]).count_ones();
        }
        let delta = (phase + 4 - ((overlap % 4) as u8)) % 4;
        self.r[row] = delta == 2;
    }

    fn xor_row(&mut self, target: usize, source: usize) {
        if target == source || self.words == 0 {
            return;
        }
        let target_phase = self.row_phase(target);
        let source_phase = self.row_phase(source);
        let mut cross = 0u32;
        for word in 0..self.words {
            cross += (self.z[target * self.words + word] & self.x[source * self.words + word])
                .count_ones();
        }
        let new_phase = (target_phase + source_phase + 2 * ((cross % 2) as u8)) % 4;
        xor_matrix_rows(&mut self.x, target, source, self.words);
        xor_matrix_rows(&mut self.z, target, source, self.words);
        self.set_row_phase(target, new_phase);
    }

    fn copy_row(&mut self, target: usize, source: usize) {
        if target == source || self.words == 0 {
            return;
        }
        let start = source * self.words;
        let end = start + self.words;
        self.x.copy_within(start..end, target * self.words);
        self.z.copy_within(start..end, target * self.words);
        self.r[target] = self.r[source];
    }

    pub fn apply_gate(&mut self, gate: Gate, targets: &[usize]) -> Result<()> {
        if !gate.is_clifford() {
            return Err(RuntimeError::unsupported(format!(
                "gate {} is not in the certified Clifford set",
                gate.name()
            )));
        }
        if targets.len() != gate.arity() {
            return Err(RuntimeError::invalid("gate arity does not match targets"));
        }
        for t in targets {
            if *t >= self.n {
                return Err(RuntimeError::invalid("gate target out of range"));
            }
        }
        match gate {
            Gate::Id => {}
            Gate::H => self.h(targets[0]),
            Gate::S => self.s(targets[0]),
            Gate::Sdg => {
                for _ in 0..3 {
                    self.s(targets[0]);
                }
            }
            Gate::X => self.x(targets[0]),
            Gate::Y => self.y(targets[0]),
            Gate::Z => self.z(targets[0]),
            Gate::Cx => self.cx(targets[0], targets[1]),
            Gate::Cz => {
                self.h(targets[1]);
                self.cx(targets[0], targets[1]);
                self.h(targets[1]);
            }
            Gate::Swap => {
                self.cx(targets[0], targets[1]);
                self.cx(targets[1], targets[0]);
                self.cx(targets[0], targets[1]);
            }
            Gate::T | Gate::Tdg | Gate::Rx | Gate::Ry | Gate::Rz | Gate::Cp => {
                return Err(RuntimeError::unsupported(
                    "non-Clifford gate reached the stabilizer backend",
                ))
            }
        }
        Ok(())
    }

    fn h(&mut self, a: usize) {
        for row in 0..self.rows {
            let xa = self.x_bit(row, a);
            let za = self.z_bit(row, a);
            if xa && za {
                self.r[row] ^= true;
            }
            self.set_x_bit(row, a, za);
            self.set_z_bit(row, a, xa);
        }
    }

    fn s(&mut self, a: usize) {
        for row in 0..self.rows {
            let xa = self.x_bit(row, a);
            let za = self.z_bit(row, a);
            if xa && za {
                self.r[row] ^= true;
            }
            if xa {
                self.toggle_z_bit(row, a);
            }
        }
    }

    fn x(&mut self, a: usize) {
        for row in 0..self.rows {
            if self.z_bit(row, a) {
                self.r[row] ^= true;
            }
        }
    }

    fn y(&mut self, a: usize) {
        for row in 0..self.rows {
            if self.x_bit(row, a) ^ self.z_bit(row, a) {
                self.r[row] ^= true;
            }
        }
    }

    fn z(&mut self, a: usize) {
        for row in 0..self.rows {
            if self.x_bit(row, a) {
                self.r[row] ^= true;
            }
        }
    }

    fn cx(&mut self, a: usize, b: usize) {
        for row in 0..self.rows {
            let xa = self.x_bit(row, a);
            let xb = self.x_bit(row, b);
            let za = self.z_bit(row, a);
            let zb = self.z_bit(row, b);
            if xa && zb && !(xb ^ za) {
                self.r[row] ^= true;
            }
            if xa {
                self.toggle_x_bit(row, b);
            }
            if zb {
                self.toggle_z_bit(row, a);
            }
        }
    }

    /// Measure Z on qubit `a`, updating the tableau and returning the outcome.
    pub fn measure_z(&mut self, a: usize, rng: &mut Rng) -> Result<bool> {
        if a >= self.n {
            return Err(RuntimeError::invalid("measurement qubit out of range"));
        }
        let pivot_stabilizer = (0..self.n).find(|index| self.x_bit(self.n + index, a));
        if let Some(index) = pivot_stabilizer {
            let outcome = rng.next_bool();
            let pivot = self.n + index;
            for row in 0..self.rows {
                if row != pivot && self.x_bit(row, a) {
                    self.xor_row(row, pivot);
                }
            }
            // The old stabilizer becomes the new destabilizer paired with Z_a.
            self.copy_row(index, pivot);
            let start = pivot * self.words;
            let end = start + self.words;
            self.x[start..end].fill(0);
            self.z[start..end].fill(0);
            self.set_z_bit(pivot, a, true);
            self.r[pivot] = outcome;
            Ok(outcome)
        } else {
            self.deterministic_measurement(a)
        }
    }

    /// Resolve a deterministic Z measurement sign by multiplying the stabilizer
    /// rows selected by the destabilizer X column. `Z_a` is in the group iff no
    /// stabilizer row has X on `a`; the selected rows then reproduce it exactly.
    fn deterministic_measurement(&self, a: usize) -> Result<bool> {
        if self.n == 0 {
            return Err(RuntimeError::invalid(
                "cannot measure an empty stabilizer state",
            ));
        }
        let mut accumulator_x = vec![0u64; self.words];
        let mut accumulator_z = vec![0u64; self.words];
        let mut accumulator_phase = 0u8;
        for row in 0..self.n {
            if !self.x_bit(row, a) {
                continue;
            }
            let stabilizer = self.n + row;
            let source_phase = self.row_phase(stabilizer);
            let mut cross = 0u32;
            for (word, acc_z) in accumulator_z.iter().enumerate() {
                cross += (*acc_z & self.x[stabilizer * self.words + word]).count_ones();
            }
            accumulator_phase = (accumulator_phase + source_phase + 2 * ((cross % 2) as u8)) % 4;
            for word in 0..self.words {
                accumulator_x[word] ^= self.x[stabilizer * self.words + word];
                accumulator_z[word] ^= self.z[stabilizer * self.words + word];
            }
        }
        let mut expected_z = vec![0u64; self.words];
        expected_z[a / WORD_BITS] = 1u64 << (a % WORD_BITS);
        if accumulator_x.iter().any(|word| *word != 0) || accumulator_z != expected_z {
            return Err(RuntimeError::internal(
                "deterministic measurement resolver did not produce Z_a",
            ));
        }
        Ok(accumulator_phase == 2)
    }

    pub fn reset(&mut self, a: usize, rng: &mut Rng) -> Result<()> {
        let outcome = self.measure_z(a, rng)?;
        if outcome {
            self.x(a);
        }
        Ok(())
    }
}

fn xor_matrix_rows(matrix: &mut [u64], target: usize, source: usize, words: usize) {
    let target_start = target * words;
    let source_start = source * words;
    if target_start < source_start {
        let (left, right) = matrix.split_at_mut(source_start);
        xor_bits(
            &mut left[target_start..target_start + words],
            &right[..words],
        );
    } else {
        let (left, right) = matrix.split_at_mut(target_start);
        xor_bits(
            &mut right[..words],
            &left[source_start..source_start + words],
        );
    }
}

fn xor_bits(target: &mut [u64], source: &[u64]) {
    for (left, right) in target.iter_mut().zip(source) {
        *left ^= *right;
    }
}

fn sample_counts(circuit: &Circuit, shots: u64, seed: u64, cancel: &CancelToken) -> Result<Counts> {
    let mut rng = Rng::from_seed(seed);
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    if let Some(_terminal) = terminal_measurement_map(circuit) {
        // The unitary Clifford state is identical for every shot. Terminal
        // measurements commute in distribution, so clone the prepared tableau
        // instead of replaying the whole circuit per shot. RNG consumption is
        // unchanged: gates consume no randomness and measurement order is kept.
        let mut base = StabilizerState::new_zero(circuit.qubits);
        for instruction in &circuit.instructions {
            match &instruction.op {
                Op::Gate { gate, targets, .. } => base.apply_gate(*gate, targets)?,
                Op::Barrier { .. } => {}
                Op::Measure { .. } => {}
                Op::Reset { .. } | Op::If { .. } => {
                    return Err(RuntimeError::internal(
                        "terminal sampling invariant violated while preparing tableau",
                    ))
                }
            }
        }
        for _ in 0..shots {
            if cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
            let mut state = base.clone();
            let mut clbits = vec![false; circuit.clbits];
            for instruction in &circuit.instructions {
                if let Op::Measure { qubit, clbit } = &instruction.op {
                    let outcome = state.measure_z(*qubit, &mut rng)?;
                    *clbits
                        .get_mut(*clbit)
                        .ok_or_else(|| RuntimeError::invalid("measurement clbit out of range"))? =
                        outcome;
                }
            }
            let key = format_bitstring(&clbits, circuit.clbits);
            *counts.entry(key).or_insert(0) += 1;
        }
    } else {
        for _ in 0..shots {
            if cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
            let mut state = StabilizerState::new_zero(circuit.qubits);
            let mut clbits = vec![false; circuit.clbits];
            for instruction in &circuit.instructions {
                apply_stabilizer_op(&mut state, &instruction.op, &mut clbits, &mut rng)?;
            }
            let key = format_bitstring(&clbits, circuit.clbits);
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    Counts::new(circuit.clbits, shots, counts)
}

#[cfg(test)]
fn sample_trajectory_replay(
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    cancel: &CancelToken,
) -> Result<Counts> {
    let mut rng = Rng::from_seed(seed);
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for _ in 0..shots {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let mut state = StabilizerState::new_zero(circuit.qubits);
        let mut clbits = vec![false; circuit.clbits];
        for instruction in &circuit.instructions {
            apply_stabilizer_op(&mut state, &instruction.op, &mut clbits, &mut rng)?;
        }
        let key = format_bitstring(&clbits, circuit.clbits);
        *counts.entry(key).or_insert(0) += 1;
    }
    Counts::new(circuit.clbits, shots, counts)
}

/// Sample counts from a Clifford circuit. Measurement, reset and one-bit
/// classical control are executed per shot; terminal-only measurement circuits
/// use the proven-equivalent tableau-clone fast path.
pub fn sample_stabilizer(
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<Counts> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before execution",
        ));
    }
    if shots == 0 || shots > limits.max_shots {
        return Err(RuntimeError::budget(format!(
            "shots {shots} outside supported range 1..={}",
            limits.max_shots
        )));
    }
    if circuit.qubits == 0 || circuit.clbits == 0 {
        return Err(RuntimeError::invalid(
            "sampling requires at least one qubit and one classical bit",
        ));
    }
    if !circuit.has_measurements() {
        return Err(RuntimeError::invalid(
            "sampling requires explicit measurement operations (or an explicit measure_all)",
        ));
    }
    for instruction in &circuit.instructions {
        ensure_clifford_op(&instruction.op)?;
    }
    sample_counts(circuit, shots, seed, cancel)
}

fn ensure_clifford_op(op: &Op) -> Result<()> {
    match op {
        Op::Gate { gate, .. } => {
            if gate.is_clifford() {
                Ok(())
            } else {
                Err(RuntimeError::unsupported(format!(
                    "gate {} is not supported by the certified Clifford backend",
                    gate.name()
                )))
            }
        }
        Op::If { then, .. } => ensure_clifford_op(then),
        _ => Ok(()),
    }
}

fn apply_stabilizer_op(
    state: &mut StabilizerState,
    op: &Op,
    clbits: &mut [bool],
    rng: &mut Rng,
) -> Result<()> {
    match op {
        Op::Gate { gate, targets, .. } => state.apply_gate(*gate, targets),
        Op::Measure { qubit, clbit } => {
            let outcome = state.measure_z(*qubit, rng)?;
            *clbits
                .get_mut(*clbit)
                .ok_or_else(|| RuntimeError::invalid("measurement clbit out of range"))? = outcome;
            Ok(())
        }
        Op::Reset { qubit } => state.reset(*qubit, rng),
        Op::Barrier { .. } => Ok(()),
        Op::If { clbit, value, then } => {
            let condition = *clbits
                .get(*clbit)
                .ok_or_else(|| RuntimeError::invalid("condition clbit out of range"))?;
            if condition == *value {
                apply_stabilizer_op(state, then, clbits, rng)
            } else {
                Ok(())
            }
        }
    }
}

/// Sampling entry point that ignores the kernel mode (present for a uniform
/// backend interface; the stabilizer path has no state-vector kernel).
pub fn sample_clifford(
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    limits: &Limits,
    cancel: &CancelToken,
    _kernel: KernelMode,
) -> Result<Counts> {
    sample_stabilizer(circuit, shots, seed, limits, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Circuit, ErrorKind};

    fn limits() -> Limits {
        Limits::default()
    }

    fn wide_limits(n: usize) -> Limits {
        Limits {
            max_qubits: n,
            max_clbits: n,
            ..Limits::default()
        }
    }

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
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

    #[test]
    fn deterministic_single_qubit_measurement() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::X, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        let counts = sample_stabilizer(&c, 5, 1, &limits(), &CancelToken::new()).unwrap();
        assert_eq!(counts.counts.get("1"), Some(&5));
    }

    #[test]
    fn bell_counts_are_correlated() {
        let counts = sample_stabilizer(&bell(), 500, 7, &limits(), &CancelToken::new()).unwrap();
        assert_eq!(counts.counts.len(), 2);
        assert!(counts.counts.contains_key("00"));
        assert!(counts.counts.contains_key("11"));
        let total: u64 = counts.counts.values().sum();
        assert_eq!(total, 500);
        for count in counts.counts.values() {
            assert!(*count > 150 && *count < 350);
        }
    }

    #[test]
    fn ghz_hundred_qubits_is_analytically_verifiable() {
        let n = 100;
        let c = ghz(n);
        let counts = sample_stabilizer(&c, 4, 11, &limits(), &CancelToken::new()).unwrap();
        let zeros = "0".repeat(n);
        let ones = "1".repeat(n);
        for key in counts.counts.keys() {
            assert!(
                key == &zeros || key == &ones,
                "unexpected GHZ outcome {key}"
            );
        }
    }

    #[test]
    fn ghz_500_and_1000_qubits_are_tractable() {
        for n in [500usize, 1000] {
            let c = ghz(n);
            let counts =
                sample_stabilizer(&c, 2, 17, &wide_limits(n), &CancelToken::new()).unwrap();
            let zeros = "0".repeat(n);
            let ones = "1".repeat(n);
            assert_eq!(counts.counts.values().sum::<u64>(), 2);
            for key in counts.counts.keys() {
                assert!(
                    key == &zeros || key == &ones,
                    "unexpected {n}-qubit GHZ outcome"
                );
            }
        }
    }

    #[test]
    fn non_clifford_is_rejected() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::T, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        let err = sample_stabilizer(&c, 1, 1, &limits(), &CancelToken::new()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn reset_and_conditional_control() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::X, &[0]).unwrap();
        c.reset(0).unwrap();
        c.measure(0, 0).unwrap();
        c.add_gate(Gate::X, &[1]).unwrap();
        let conditional =
            qrt_core::Op::conditional(0, true, qrt_core::Op::gate(Gate::Z, &[1], vec![]));
        c.push_op(conditional).unwrap();
        c.measure(1, 1).unwrap();
        let counts = sample_stabilizer(&c, 20, 5, &limits(), &CancelToken::new()).unwrap();
        assert_eq!(counts.counts.get("10"), Some(&20));
    }

    #[test]
    fn sg_adg_and_swap_update_phases() {
        // Build a small random Clifford circuit and compare against statevector
        // terminal probabilities on the exact distribution. Frequencies are a
        // statistical check of the update rules including sign handling.
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::S, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.add_gate(Gate::Sdg, &[1]).unwrap();
        c.add_gate(Gate::H, &[1]).unwrap();
        c.add_gate(Gate::Swap, &[0, 1]).unwrap();
        c.add_gate(Gate::Cz, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        let st = crate::statevector::unitary_state(
            &{
                let mut u = c.clone();
                u.instructions.retain(|i| matches!(i.op, Op::Gate { .. }));
                u.clbits = 0;
                u
            },
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        let probs = st.probabilities().unwrap();
        let counts = sample_stabilizer(&c, 4096, 21, &limits(), &CancelToken::new()).unwrap();
        let mut tvd = 0.0f64;
        for (bits_index, prob) in probs.iter().enumerate() {
            let key = format!("{}{}", (bits_index >> 1) & 1, bits_index & 1);
            let observed = counts.counts.get(&key).copied().unwrap_or(0) as f64 / 4096.0;
            tvd += (observed - prob).abs();
        }
        tvd *= 0.5;
        assert!(tvd < 0.06, "empirical TVD {tvd} too large");
    }

    #[test]
    fn nontrivial_clifford_signs_are_deterministic() {
        // Each circuit prepares a computational basis state with a non-trivial
        // Clifford phase history; the measurement outcome is analytic.
        let circuits: [(&str, Circuit, &str); 6] = [
            (
                "X S",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::X, &[0]).unwrap();
                    c.add_gate(Gate::S, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "1",
            ),
            (
                "X Sdg",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::X, &[0]).unwrap();
                    c.add_gate(Gate::Sdg, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "1",
            ),
            (
                "Y",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::Y, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "1",
            ),
            (
                "X Y",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::X, &[0]).unwrap();
                    c.add_gate(Gate::Y, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "0",
            ),
            (
                "H Z H",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::H, &[0]).unwrap();
                    c.add_gate(Gate::Z, &[0]).unwrap();
                    c.add_gate(Gate::H, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "1",
            ),
            (
                "H S S H",
                {
                    let mut c = Circuit::new(1, 1);
                    c.add_gate(Gate::H, &[0]).unwrap();
                    c.add_gate(Gate::S, &[0]).unwrap();
                    c.add_gate(Gate::S, &[0]).unwrap();
                    c.add_gate(Gate::H, &[0]).unwrap();
                    c.measure(0, 0).unwrap();
                    c
                },
                "1",
            ),
        ];
        for (label, circuit, expected) in circuits {
            let counts =
                sample_stabilizer(&circuit, 64, 3, &limits(), &CancelToken::new()).unwrap();
            assert_eq!(
                counts.counts.get(expected),
                Some(&64),
                "{label} expected deterministic outcome {expected}, got {:?}",
                counts.counts
            );
        }
    }

    #[test]
    fn terminal_fast_path_matches_trajectory_replay_exactly() {
        let mut random = Circuit::new(4, 4);
        random.add_gate(Gate::H, &[0]).unwrap();
        random.add_gate(Gate::S, &[2]).unwrap();
        random.add_gate(Gate::Cx, &[0, 3]).unwrap();
        random.add_gate(Gate::Cz, &[2, 1]).unwrap();
        random.add_gate(Gate::Swap, &[0, 1]).unwrap();
        random.add_gate(Gate::Sdg, &[3]).unwrap();
        random.add_gate(Gate::Y, &[1]).unwrap();
        random.measure_all().unwrap();
        let circuits = [bell(), ghz(7), random];
        for (index, circuit) in circuits.iter().enumerate() {
            for seed in [0u64, 1, 42, 999] {
                let fast =
                    sample_stabilizer(circuit, 256, seed, &limits(), &CancelToken::new()).unwrap();
                let replay =
                    sample_trajectory_replay(circuit, 256, seed, &CancelToken::new()).unwrap();
                assert_eq!(
                    fast.counts, replay.counts,
                    "terminal fast path differs for circuit {index} seed {seed}"
                );
            }
        }
    }

    #[test]
    fn cancellation_is_observed_for_stabilizer_sampling() {
        let token = CancelToken::new();
        token.cancel();
        let err = sample_stabilizer(&bell(), 10, 1, &limits(), &token).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Cancelled);
    }
}

#[cfg(test)]
mod hr232_regressions {
    use super::*;

    #[test]
    fn descending_cx_then_h_s_keeps_measurement_mapping() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        c.add_gate(Gate::H, &[1]).unwrap();
        c.add_gate(Gate::S, &[1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        let limits = Limits::default();
        let counts = sample_stabilizer(&c, 2000, 9, &limits, &CancelToken::new()).unwrap();
        assert!(
            counts
                .counts
                .keys()
                .all(|bits| bits == "00" || bits == "10"),
            "unexpected counts: {:?}",
            counts.counts
        );
    }

    #[test]
    fn deterministic_second_measurement_matches_bell_parity() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::Z, &[1]).unwrap();
        c.add_gate(Gate::Swap, &[1, 0]).unwrap();
        c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        c.add_gate(Gate::X, &[1]).unwrap();
        c.add_gate(Gate::H, &[1]).unwrap();
        c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        let limits = Limits::default();
        let counts = sample_stabilizer(&c, 2000, 9, &limits, &CancelToken::new()).unwrap();
        assert!(
            counts
                .counts
                .keys()
                .all(|bits| bits == "00" || bits == "11"),
            "unexpected counts: {:?}",
            counts.counts
        );
    }
}
