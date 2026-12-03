//! Terminal sampling, exact expectations, fixed-shot expectations and the
//! bridge between the state-vector simulator and the adaptive estimator.

use std::collections::BTreeMap;

use qrt_core::{
    format_bitstring, CancelToken, Circuit, Counts, Expectation, Gate, Interval, Limits, Op, Pauli,
    PauliSum, PauliTerm, Result, RuntimeError, StateVectorResult,
};

use crate::estimator::{estimate_adaptive, AdaptiveConfig, AdaptiveReport, PauliOutcomeSource};
use crate::rng::Rng;
use crate::statevector::{
    apply_op, gate_matrix_1q, sample_index, unitary_state, KernelMode, StateVector,
};

/// Return the (qubit, clbit) terminal measurement map when every measurement is
/// at the end of the circuit and no reset/conditional exists. Otherwise `None`,
/// which forces exact per-shot trajectory execution.
pub fn terminal_measurement_map(circuit: &Circuit) -> Option<Vec<(usize, usize)>> {
    let mut map = Vec::new();
    let mut seen_measurement = false;
    for instruction in &circuit.instructions {
        match &instruction.op {
            Op::Measure { qubit, clbit } => {
                seen_measurement = true;
                map.push((*qubit, *clbit));
            }
            Op::Barrier { .. } => {}
            Op::Gate { .. } if !seen_measurement => {}
            Op::Gate { .. } | Op::Reset { .. } | Op::If { .. } => return None,
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

/// Prepare the unitary part of a terminal-only circuit, deliberately ignoring
/// the final measurements. Only valid when `terminal_measurement_map` is `Some`.
fn terminal_unitary_state(
    circuit: &Circuit,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<StateVector> {
    let mut state = StateVector::zero(circuit.qubits, limits)?;
    for instruction in &circuit.instructions {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        match &instruction.op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                let angle = if params.is_empty() {
                    None
                } else {
                    Some(params[0].as_const().ok_or_else(|| {
                        RuntimeError::invalid("circuit must be bound before execution")
                    })?)
                };
                state.apply_gate(*gate, targets, angle, kernel, cancel)?;
            }
            Op::Barrier { .. } | Op::Measure { .. } => {}
            Op::Reset { .. } | Op::If { .. } => {
                return Err(RuntimeError::internal(
                    "terminal-only invariant violated while preparing state",
                ))
            }
        }
    }
    Ok(state)
}

fn clbit_key(index: usize, map: &[(usize, usize)], clbits: usize) -> String {
    let mut bits = vec![false; clbits];
    for (qubit, clbit) in map {
        bits[*clbit] = (index >> qubit) & 1 == 1;
    }
    format_bitstring(&bits, clbits)
}

/// Sample computational-basis counts from the native state-vector backend.
pub fn sample_statevector(
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    kernel: KernelMode,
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
    let mut rng = Rng::from_seed(seed);
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();

    if let Some(map) = terminal_measurement_map(circuit) {
        let state = terminal_unitary_state(circuit, kernel, limits, cancel)?;
        let cdf = state.cdf()?;
        for shot in 0..shots {
            if shot % 1024 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
            let index = sample_index(&cdf, &mut rng);
            let key = clbit_key(index, &map, circuit.clbits);
            *counts.entry(key).or_insert(0) += 1;
        }
    } else {
        for _ in 0..shots {
            if cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
            let mut state = StateVector::zero(circuit.qubits, limits)?;
            let mut clbits = vec![false; circuit.clbits];
            for instruction in &circuit.instructions {
                apply_op(
                    &mut state,
                    &instruction.op,
                    &mut clbits,
                    kernel,
                    &mut rng,
                    cancel,
                )?;
            }
            let key = format_bitstring(&clbits, circuit.clbits);
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    Counts::new(circuit.clbits, shots, counts)
}

pub fn state_vector_result(
    circuit: &Circuit,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<StateVectorResult> {
    unitary_state(circuit, kernel, limits, cancel)?.to_result()
}

/// Exact expectation of a weighted Pauli sum from the prepared state vector.
/// The circuit must be unitary-only; estimator inputs never receive silent
/// terminal measurements.
pub fn exact_expectation(
    circuit: &Circuit,
    observable: &PauliSum,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<f64> {
    circuit.validate(limits)?;
    if observable.num_qubits != circuit.qubits {
        return Err(RuntimeError::invalid(format!(
            "observable width {} does not match circuit width {}",
            observable.num_qubits, circuit.qubits
        )));
    }
    let mut state = unitary_state(circuit, kernel, limits, cancel)?;
    let mut total = 0.0f64;
    for term in &observable.terms {
        let support: Vec<(usize, Pauli)> = term.support().collect();
        rotate_forward(&mut state, &support, kernel, cancel)?;
        let mask = support
            .iter()
            .fold(0usize, |acc, (q, _)| acc | (1usize << q));
        let mut parity = 0.0f64;
        for (index, amp) in state.data.iter().enumerate() {
            let sign = if (index & mask).count_ones() % 2 == 0 {
                1.0
            } else {
                -1.0
            };
            parity += amp.norm_sqr() * sign;
        }
        rotate_backward(&mut state, &support, kernel, cancel)?;
        total += term.coefficient * parity;
    }
    if !total.is_finite() {
        return Err(RuntimeError::internal(
            "exact expectation produced a non-finite value",
        ));
    }
    let bound = observable.max_abs_weight_sum() + 1e-12;
    if total.abs() > bound {
        return Err(RuntimeError::internal(format!(
            "exact expectation {total} exceeds physical bound {bound}"
        )));
    }
    Ok(total)
}

fn apply_named(
    state: &mut StateVector,
    qubit: usize,
    gate: Gate,
    kernel: KernelMode,
    cancel: &CancelToken,
) -> Result<()> {
    let matrix = gate_matrix_1q(gate, None)?;
    state.apply_matrix_1q(qubit, &matrix, kernel, cancel)
}

/// Rotate a Pauli term's support to the Z basis: X -> H, Y -> Sdg then H.
fn rotate_forward(
    state: &mut StateVector,
    support: &[(usize, Pauli)],
    kernel: KernelMode,
    cancel: &CancelToken,
) -> Result<()> {
    for (qubit, pauli) in support {
        match pauli {
            Pauli::I | Pauli::Z => {}
            Pauli::X => apply_named(state, *qubit, Gate::H, kernel, cancel)?,
            Pauli::Y => {
                apply_named(state, *qubit, Gate::Sdg, kernel, cancel)?;
                apply_named(state, *qubit, Gate::H, kernel, cancel)?;
            }
        }
    }
    Ok(())
}

/// Undo `rotate_forward` in reverse order: X -> H, Y -> H then S.
fn rotate_backward(
    state: &mut StateVector,
    support: &[(usize, Pauli)],
    kernel: KernelMode,
    cancel: &CancelToken,
) -> Result<()> {
    for (qubit, pauli) in support.iter().rev() {
        match pauli {
            Pauli::I | Pauli::Z => {}
            Pauli::X => apply_named(state, *qubit, Gate::H, kernel, cancel)?,
            Pauli::Y => {
                apply_named(state, *qubit, Gate::H, kernel, cancel)?;
                apply_named(state, *qubit, Gate::S, kernel, cancel)?;
            }
        }
    }
    Ok(())
}

/// Sample independent ±1 outcomes of one Pauli term from the rotated state.
pub fn sample_term_outcomes(
    circuit: &Circuit,
    term: &PauliTerm,
    shots: usize,
    rng: &mut Rng,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<Vec<f64>> {
    if shots == 0 {
        return Err(RuntimeError::invalid("sample count must be positive"));
    }
    let support: Vec<(usize, Pauli)> = term.support().collect();
    if support.is_empty() {
        return Ok(vec![1.0; shots]);
    }
    let mut state = unitary_state(circuit, kernel, limits, cancel)?;
    rotate_forward(&mut state, &support, kernel, cancel)?;
    let mask = support
        .iter()
        .fold(0usize, |acc, (q, _)| acc | (1usize << q));
    let cdf = state.cdf()?;
    let mut out = Vec::with_capacity(shots);
    for shot in 0..shots {
        if shot % 4096 == 0 && cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let index = sample_index(&cdf, rng);
        out.push(if (index & mask).count_ones() % 2 == 0 {
            1.0
        } else {
            -1.0
        });
    }
    Ok(out)
}

/// Fixed-shot Hoeffding baseline for a weighted Pauli sum. This is a separate
/// stopping scheme from the adaptive estimator and is compared at equivalent
/// coverage in research reports.
#[allow(clippy::too_many_arguments)]
pub fn fixed_shot_expectation(
    circuit: &Circuit,
    observable: &PauliSum,
    shots: u64,
    confidence: f64,
    seed: u64,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<Expectation> {
    if observable.num_qubits != circuit.qubits {
        return Err(RuntimeError::invalid(
            "observable width does not match circuit width",
        ));
    }
    if shots == 0 || shots > limits.max_shots {
        return Err(RuntimeError::budget(
            "shot count is outside supported limits",
        ));
    }
    if !(confidence > 0.0 && confidence < 1.0) {
        return Err(RuntimeError::invalid(
            "confidence must be strictly between 0 and 1",
        ));
    }
    let weight_bound = observable.max_abs_weight_sum();
    if weight_bound == 0.0 {
        return Expectation::exact(0.0, observable.terms.len());
    }
    let mut rng = Rng::from_seed(seed);
    let mut mean = 0.0f64;
    for term in &observable.terms {
        let outcomes = sample_term_outcomes(
            circuit,
            term,
            usize::try_from(shots).map_err(|_| RuntimeError::budget("shot count is too large"))?,
            &mut rng,
            kernel,
            limits,
            cancel,
        )?;
        let term_mean = outcomes.iter().sum::<f64>() / shots as f64;
        mean += term.coefficient * term_mean;
    }
    let alpha = 1.0 - confidence;
    let radius = weight_bound * (2.0 * (2.0 / alpha).ln() / shots as f64).sqrt();
    let lower = (mean - radius).max(-weight_bound);
    let upper = (mean + radius).min(weight_bound);
    let interval = Interval::new(lower, upper, confidence)?;
    Expectation::sampled(
        mean,
        interval,
        "hoeffding_fixed_n_weighted_pauli",
        shots,
        observable.terms.len(),
        "Independent shots under a single declared execution distribution; fixed sample size; weighted Pauli outcome bound.",
    )?
    .with_observable_range(
        [-weight_bound, weight_bound],
        observable.terms.iter().map(|term| term.coefficient).collect(),
    )
}

pub struct StatevectorPauliSource<'a> {
    circuit: &'a Circuit,
    observable: &'a PauliSum,
    rng: Rng,
    kernel: KernelMode,
    limits: &'a Limits,
    cancel: &'a CancelToken,
}

impl<'a> StatevectorPauliSource<'a> {
    pub fn new(
        circuit: &'a Circuit,
        observable: &'a PauliSum,
        seed: u64,
        kernel: KernelMode,
        limits: &'a Limits,
        cancel: &'a CancelToken,
    ) -> Self {
        Self {
            circuit,
            observable,
            rng: Rng::from_seed(seed),
            kernel,
            limits,
            cancel,
        }
    }
}

impl PauliOutcomeSource for StatevectorPauliSource<'_> {
    fn num_terms(&self) -> usize {
        self.observable.terms.len()
    }

    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
        let pauli_term = self
            .observable
            .terms
            .get(term)
            .ok_or_else(|| RuntimeError::internal("observable term index out of range"))?;
        sample_term_outcomes(
            self.circuit,
            pauli_term,
            count,
            &mut self.rng,
            self.kernel,
            self.limits,
            self.cancel,
        )
    }
}

pub fn adaptive_expectation_statevector(
    circuit: &Circuit,
    observable: &PauliSum,
    config: &AdaptiveConfig,
    seed: u64,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<AdaptiveReport> {
    if observable.num_qubits != circuit.qubits {
        return Err(RuntimeError::invalid(
            "observable width does not match circuit width",
        ));
    }
    let weights: Vec<f64> = observable.terms.iter().map(|t| t.coefficient).collect();
    let mut source = StatevectorPauliSource::new(circuit, observable, seed, kernel, limits, cancel);
    estimate_adaptive(&mut source, &weights, config)
}

/// Exact terminal outcome probabilities keyed by displayed bitstring. Used by
/// differential tests and diagnostics; requires terminal-only measurements.
pub fn exact_terminal_distribution(
    circuit: &Circuit,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<BTreeMap<String, f64>> {
    let map = terminal_measurement_map(circuit)
        .ok_or_else(|| RuntimeError::invalid("circuit is not terminal-measurement-only"))?;
    let state = terminal_unitary_state(circuit, kernel, limits, cancel)?;
    let probs = state.probabilities()?;
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for (index, prob) in probs.into_iter().enumerate() {
        if prob <= 0.0 {
            continue;
        }
        let key = clbit_key(index, &map, circuit.clbits);
        *out.entry(key).or_insert(0.0) += prob;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Counts, Expr};

    fn limits() -> Limits {
        Limits::default()
    }

    fn bell_with_measurements() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        c
    }

    #[test]
    fn bell_counts_only_correlated() {
        let c = bell_with_measurements();
        let counts = sample_statevector(
            &c,
            2000,
            42,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(counts.counts.len(), 2);
        assert!(counts.counts.contains_key("00"));
        assert!(counts.counts.contains_key("11"));
        let zeros = *counts.counts.get("00").unwrap() as f64;
        let ones = *counts.counts.get("11").unwrap() as f64;
        assert!((zeros - ones).abs() < 120.0);
    }

    #[test]
    fn zero_probability_outcomes_are_absent() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::X, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        let counts = sample_statevector(
            &c,
            10,
            1,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(counts.counts.len(), 1);
        assert_eq!(counts.counts.get("1"), Some(&10));
    }

    #[test]
    fn missing_measurement_is_explicit_error() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::H, &[0]).unwrap();
        let err = sample_statevector(
            &c,
            10,
            1,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap_err();
        assert!(err.message.contains("explicit measurement"));
    }

    #[test]
    fn exact_expectations_match_bell_signs() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        for (label, expected) in [
            ("XX", 1.0),
            ("ZZ", 1.0),
            ("YY", -1.0),
            ("ZI", 0.0),
            ("IZ", 0.0),
            ("XI", 0.0),
        ] {
            let obs = PauliSum::parse(label, 2, None).unwrap();
            let value = exact_expectation(
                &c,
                &obs,
                KernelMode::Reference,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            assert!(
                (value - expected).abs() < 1e-12,
                "{label} expected {expected}, got {value}"
            );
        }
    }

    #[test]
    fn weighted_exact_expectation() {
        let mut c = Circuit::new(1, 0);
        c.add_rotation(
            Gate::Ry,
            0,
            Expr::constant(std::f64::consts::PI / 2.0).unwrap(),
        )
        .unwrap();
        // Ry(pi/2)|0> = |+>, so <X> = 1 and <Y> = <Z> = 0.
        for (label, expected) in [("X", 1.0), ("Y", 0.0), ("Z", 0.0)] {
            let obs = PauliSum::parse(label, 1, None).unwrap();
            let value = exact_expectation(
                &c,
                &obs,
                KernelMode::Reference,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            assert!((value - expected).abs() < 1e-12, "{label}: {value}");
        }
        let obs = PauliSum::parse("0.5*X+0.5*Y", 1, None).unwrap();
        let value = exact_expectation(
            &c,
            &obs,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!((value - 0.5).abs() < 1e-12);
    }

    #[test]
    fn fixed_shot_interval_covers_exact_bell_values() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        let obs = PauliSum::parse("ZZ", 2, None).unwrap();
        let exp = fixed_shot_expectation(
            &c,
            &obs,
            1000,
            0.95,
            9,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        let interval = exp.interval.unwrap();
        assert!(interval.lower <= 1.0 && interval.upper >= 1.0);
        assert_eq!(exp.effective_shots, 1000);
    }

    #[test]
    fn same_seed_reproduces_terminal_and_trajectory_counts() {
        let terminal = bell_with_measurements();
        let first = sample_statevector(
            &terminal,
            5000,
            123,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        let second = sample_statevector(
            &terminal,
            5000,
            123,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(first.counts, second.counts);

        let mut dynamic = Circuit::new(2, 2);
        dynamic.add_gate(Gate::H, &[0]).unwrap();
        dynamic.measure(0, 0).unwrap();
        dynamic
            .push_op(Op::conditional(0, true, Op::gate(Gate::X, &[1], vec![])))
            .unwrap();
        dynamic.measure(1, 1).unwrap();
        let first = sample_statevector(
            &dynamic,
            500,
            7,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        let second = sample_statevector(
            &dynamic,
            500,
            7,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(first.counts, second.counts);
    }

    #[test]
    fn terminal_distribution_matches_sampling() {
        let c = bell_with_measurements();
        let dist =
            exact_terminal_distribution(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                .unwrap();
        assert!((dist["00"] - 0.5).abs() < 1e-12);
        assert!((dist["11"] - 0.5).abs() < 1e-12);
        assert_eq!(dist.len(), 2);
    }

    #[test]
    fn mid_circuit_circuit_uses_trajectory_path() {
        // Measurement followed by a conditional correction forces per-shot
        // execution; q1 must equal the measured q0, so only 00 and 11 appear.
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        c.push_op(Op::conditional(0, true, Op::gate(Gate::X, &[1], vec![])))
            .unwrap();
        c.measure(1, 1).unwrap();
        let counts = sample_statevector(
            &c,
            1000,
            3,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(counts.counts.keys().all(|k| k == "00" || k == "11"));
    }

    #[test]
    fn adaptive_statevector_reports_union_bound_interval() {
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        let obs = PauliSum::parse("Z", 1, None).unwrap();
        let config = AdaptiveConfig {
            epsilon: 0.15,
            confidence: 0.9,
            max_shots: 4096,
            min_shots: 64,
            max_looks: 8,
        };
        let report = adaptive_expectation_statevector(
            &c,
            &obs,
            &config,
            17,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(!report.expectation.exact);
        assert!(report.expectation.interval.is_some());
        assert!(report.expectation.effective_shots > 0);
    }

    #[test]
    fn cancellation_is_observed() {
        let c = bell_with_measurements();
        let token = CancelToken::new();
        token.cancel();
        let err =
            sample_statevector(&c, 10, 1, KernelMode::Reference, &limits(), &token).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Cancelled);
    }

    #[test]
    fn counts_constructor_rejects_invalid_mapping() {
        let mut map = BTreeMap::new();
        map.insert("2".to_string(), 1);
        assert!(Counts::new(1, 1, map).is_err());
    }
}
