//! Exact Clifford stabilizer simulation using the Aaronson–Gottesman tableau
//! update rules (without destabilizers). The state is represented by `n`
//! commuting stabilizer generators; Clifford conjugation and projective Z
//! measurement update those generators directly.
//!
//! Non-Clifford gates are rejected, never approximated.

use std::collections::BTreeMap;

use qrt_core::{
    format_bitstring, CancelToken, Circuit, Counts, Gate, Limits, Op, Result, RuntimeError,
};

use crate::rng::Rng;
use crate::statevector::KernelMode;

#[derive(Debug, Clone)]
struct StabRow {
    x: Vec<bool>,
    z: Vec<bool>,
    r: bool,
}

#[derive(Debug, Clone)]
pub struct StabilizerState {
    n: usize,
    rows: Vec<StabRow>,
}

impl StabilizerState {
    pub fn new_zero(n: usize) -> Self {
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let x = vec![false; n];
            let mut z = vec![false; n];
            z[i] = true;
            rows.push(StabRow { x, z, r: false });
        }
        Self { n, rows }
    }

    pub fn num_qubits(&self) -> usize {
        self.n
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
        for row in &mut self.rows {
            row.r ^= row.x[a] & row.z[a];
            std::mem::swap(&mut row.x[a], &mut row.z[a]);
        }
    }

    fn s(&mut self, a: usize) {
        for row in &mut self.rows {
            row.r ^= row.x[a] & row.z[a];
            row.z[a] ^= row.x[a];
        }
    }

    fn x(&mut self, a: usize) {
        for row in &mut self.rows {
            row.r ^= row.z[a];
        }
    }

    fn y(&mut self, a: usize) {
        for row in &mut self.rows {
            row.r ^= row.x[a] ^ row.z[a];
        }
    }

    fn z(&mut self, a: usize) {
        for row in &mut self.rows {
            row.r ^= row.x[a];
        }
    }

    fn cx(&mut self, a: usize, b: usize) {
        for row in &mut self.rows {
            row.r ^= row.x[a] & row.z[b] & !(row.x[b] ^ row.z[a]);
            row.x[b] ^= row.x[a];
            row.z[a] ^= row.z[b];
        }
    }

    fn rowsum(&mut self, target: usize, source: usize) {
        let sign = self.rows[source].r;
        let x = self.rows[source].x.clone();
        let z = self.rows[source].z.clone();
        let row = &mut self.rows[target];
        for i in 0..self.n {
            row.x[i] ^= x[i];
            row.z[i] ^= z[i];
        }
        row.r ^= sign;
    }

    /// Measure Z on qubit `a`, updating the stabilizer generators and returning
    /// the random or deterministic outcome.
    pub fn measure_z(&mut self, a: usize, rng: &mut Rng) -> Result<bool> {
        if a >= self.n {
            return Err(RuntimeError::invalid("measurement qubit out of range"));
        }
        let p = self.rows.iter().position(|row| row.x[a]);
        if let Some(p) = p {
            let outcome = rng.next_bool();
            for i in 0..self.n {
                if i != p && self.rows[i].x[a] {
                    self.rowsum(i, p);
                }
            }
            let row = &mut self.rows[p];
            row.x.fill(false);
            row.z.fill(false);
            row.z[a] = true;
            row.r = outcome;
            Ok(outcome)
        } else {
            self.deterministic_measurement(a)
        }
    }

    #[allow(clippy::needless_range_loop)]
    fn deterministic_measurement(&self, a: usize) -> Result<bool> {
        let n = self.n;
        if n == 0 {
            return Err(RuntimeError::invalid(
                "cannot measure an empty stabilizer state",
            ));
        }
        let words = n.div_ceil(64);
        let mut basis: Vec<Option<(Vec<u64>, Vec<u64>)>> = vec![None; 2 * n];
        for (j, row) in self.rows.iter().enumerate() {
            let mut vector = vec![0u64; 2 * words];
            pack_into(&row.x, &mut vector[..words]);
            pack_into(&row.z, &mut vector[words..]);
            let mut combination = vec![0u64; words];
            combination[j / 64] |= 1u64 << (j % 64);
            let mut inserted = false;
            for index in 0..2 * n {
                let (word, mask) = component_bit(index, n, words);
                if vector[word] & mask != 0 {
                    if let Some((pivot_vec, pivot_comb)) = &basis[index] {
                        xor_into(&mut vector, pivot_vec);
                        xor_into(&mut combination, pivot_comb);
                    } else {
                        basis[index] = Some((vector.clone(), combination.clone()));
                        inserted = true;
                        break;
                    }
                }
            }
            if !inserted && vector.iter().any(|w| *w != 0) {
                return Err(RuntimeError::internal(
                    "stabilizer generator reduction produced an inconsistent row",
                ));
            }
        }
        let mut target = vec![0u64; 2 * words];
        let (target_word, target_mask) = component_bit(n + a, n, words);
        target[target_word] |= target_mask;
        let mut combination = vec![0u64; words];
        for index in 0..2 * n {
            let (word, mask) = component_bit(index, n, words);
            if target[word] & mask != 0 {
                match &basis[index] {
                    Some((pivot_vec, pivot_comb)) => {
                        xor_into(&mut target, pivot_vec);
                        xor_into(&mut combination, pivot_comb);
                    }
                    None => return Err(RuntimeError::internal(
                        "stabilizer state is not maximal; deterministic outcome cannot be resolved",
                    )),
                }
            }
        }
        if target.iter().any(|w| *w != 0) {
            return Err(RuntimeError::internal(
                "Z measurement is not contained in the stabilizer group",
            ));
        }
        let mut outcome = false;
        for (j, row) in self.rows.iter().enumerate() {
            if combination[j / 64] & (1u64 << (j % 64)) != 0 {
                outcome ^= row.r;
            }
        }
        Ok(outcome)
    }

    pub fn reset(&mut self, a: usize, rng: &mut Rng) -> Result<()> {
        let outcome = self.measure_z(a, rng)?;
        if outcome {
            self.x(a);
        }
        Ok(())
    }
}

fn pack_into(bits: &[bool], out: &mut [u64]) {
    for (i, bit) in bits.iter().enumerate() {
        if *bit {
            out[i / 64] |= 1u64 << (i % 64);
        }
    }
}

/// Map a dense component index `0..2n` (x bits then z bits) to its packed
/// word/bit location. The two halves are padded to whole u64 words.
fn component_bit(index: usize, n: usize, words: usize) -> (usize, u64) {
    if index < n {
        (index / 64, 1u64 << (index % 64))
    } else {
        let i = index - n;
        (words + i / 64, 1u64 << (i % 64))
    }
}

fn xor_into(target: &mut [u64], source: &[u64]) {
    for (a, b) in target.iter_mut().zip(source) {
        *a ^= *b;
    }
}

/// Sample counts from a Clifford circuit. Measurement, reset and one-bit
/// classical control are executed per shot; terminal sampling optimizations are
/// deliberately not used here unless semantics are proven equivalent.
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
    use qrt_core::Circuit;

    fn limits() -> Limits {
        Limits::default()
    }

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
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
        let mut c = Circuit::new(n, n);
        c.add_gate(Gate::H, &[0]).unwrap();
        for q in 1..n {
            c.add_gate(Gate::Cx, &[q - 1, q]).unwrap();
        }
        c.measure_all().unwrap();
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
    fn non_clifford_is_rejected() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::T, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        let err = sample_stabilizer(&c, 1, 1, &limits(), &CancelToken::new()).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Unsupported);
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
}
