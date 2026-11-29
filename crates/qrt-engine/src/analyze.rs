//! Circuit analysis: exact counts, dependency depth, Clifford eligibility,
//! measurement/control structure and method candidates.

use serde::{Deserialize, Serialize};

use qrt_core::{Circuit, Limits, Op, Result, RuntimeError};

pub const ANALYSIS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    pub schema_version: u32,
    pub qubits: usize,
    pub clbits: usize,
    pub instructions: usize,
    pub gates: usize,
    pub single_qubit_gates: usize,
    pub two_qubit_gates: usize,
    pub measurements: usize,
    pub resets: usize,
    pub barriers: usize,
    pub conditionals: usize,
    pub depth: usize,
    pub clifford: bool,
    pub parameterized: bool,
    pub parameters: Vec<String>,
    pub has_mid_circuit_measurement: bool,
    pub measured_qubits: usize,
    pub measured_clbits: usize,
    pub estimated_state_bytes: Option<u64>,
    pub estimated_tableau_bytes: Option<u64>,
    pub method_candidates: Vec<String>,
}

/// Compute exact and conservative structural statistics. Depth treats a barrier
/// as a synchronization point for its listed qubits and a conditional operation
/// as depending on the referenced classical bit.
pub fn analyze(circuit: &Circuit, limits: &Limits) -> Result<Analysis> {
    circuit.validate(limits)?;
    let mut conditionals = 0usize;
    let mut clifford = true;
    let mut measured = vec![false; circuit.qubits];
    let mut measured_clbit = vec![false; circuit.clbits];
    let mut qubit_time = vec![0usize; circuit.qubits];
    let mut clbit_time = vec![0usize; circuit.clbits];
    let mut depth = 0usize;

    fn bump(values: &mut [usize], indices: &[usize], level: usize) {
        for i in indices {
            if *i < values.len() {
                values[*i] = values[*i].max(level);
            }
        }
    }

    fn gate_depth(op: &Op, qubit_time: &mut [usize], _clbit_time: &[usize]) -> usize {
        match op {
            Op::Gate { targets, .. } => {
                let base = targets.iter().map(|t| qubit_time[*t]).max().unwrap_or(0);
                let level = base + 1;
                bump(qubit_time, targets, level);
                level
            }
            Op::Measure { qubit, clbit } => {
                let level = qubit_time[*qubit] + 1;
                qubit_time[*qubit] = level;
                let _ = clbit;
                level
            }
            Op::Reset { qubit } => {
                let level = qubit_time[*qubit] + 1;
                qubit_time[*qubit] = level;
                level
            }
            Op::Barrier { qubits } => {
                let base = qubits.iter().map(|q| qubit_time[*q]).max().unwrap_or(0);
                let level = base + 1;
                bump(qubit_time, qubits, level);
                level
            }
            Op::If { .. } => 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn visit(
        op: &Op,
        qubit_time: &mut [usize],
        clbit_time: &mut [usize],
        depth: &mut usize,
        counts: &mut (usize, usize, usize, usize, usize, usize),
        measured: &mut [bool],
        measured_clbit: &mut [bool],
        clifford: &mut bool,
    ) {
        match op {
            Op::Gate { gate, .. } => {
                *clifford &= gate.is_clifford();
                counts.0 += 1;
                if gate.arity() == 1 {
                    counts.1 += 1;
                } else {
                    counts.2 += 1;
                }
                let level = gate_depth(op, qubit_time, clbit_time);
                *depth = (*depth).max(level);
            }
            Op::Measure { qubit, clbit } => {
                counts.3 += 1;
                let level = qubit_time[*qubit] + 1;
                qubit_time[*qubit] = level;
                if *clbit < clbit_time.len() {
                    clbit_time[*clbit] = level;
                }
                measured[*qubit] = true;
                measured_clbit[*clbit] = true;
                *depth = (*depth).max(level);
            }
            Op::Reset { qubit } => {
                counts.4 += 1;
                let level = qubit_time[*qubit] + 1;
                qubit_time[*qubit] = level;
                *depth = (*depth).max(level);
            }
            Op::Barrier { qubits } => {
                counts.5 += 1;
                let base = qubits.iter().map(|q| qubit_time[*q]).max().unwrap_or(0);
                let level = base + 1;
                bump(qubit_time, qubits, level);
                *depth = (*depth).max(level);
            }
            Op::If {
                clbit,
                value: _,
                then,
            } => {
                let condition_level = clbit_time.get(*clbit).copied().unwrap_or(0);
                match then.as_ref() {
                    Op::Gate { gate, targets, .. } => {
                        *clifford &= gate.is_clifford();
                        counts.0 += 1;
                        if gate.arity() == 1 {
                            counts.1 += 1;
                        } else {
                            counts.2 += 1;
                        }
                        let base = targets
                            .iter()
                            .map(|t| qubit_time[*t])
                            .max()
                            .unwrap_or(0)
                            .max(condition_level);
                        let level = base + 1;
                        bump(qubit_time, targets, level);
                        *depth = (*depth).max(level);
                    }
                    Op::Measure { qubit, clbit } => {
                        counts.3 += 1;
                        let level = qubit_time[*qubit].max(condition_level) + 1;
                        qubit_time[*qubit] = level;
                        if *clbit < clbit_time.len() {
                            clbit_time[*clbit] = level;
                        }
                        measured[*qubit] = true;
                        measured_clbit[*clbit] = true;
                        *depth = (*depth).max(level);
                    }
                    Op::Reset { qubit } => {
                        counts.4 += 1;
                        let level = qubit_time[*qubit].max(condition_level) + 1;
                        qubit_time[*qubit] = level;
                        *depth = (*depth).max(level);
                    }
                    Op::Barrier { .. } | Op::If { .. } => {}
                }
            }
        }
    }

    let mut counts = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for instruction in &circuit.instructions {
        if matches!(instruction.op, Op::If { .. }) {
            conditionals += 1;
        }
        visit(
            &instruction.op,
            &mut qubit_time,
            &mut clbit_time,
            &mut depth,
            &mut counts,
            &mut measured,
            &mut measured_clbit,
            &mut clifford,
        );
    }
    let measured_qubits = measured.iter().filter(|m| **m).count();
    let measured_clbits = measured_clbit.iter().filter(|m| **m).count();
    let estimated_state_bytes = limits.state_vector_bytes(circuit.qubits);
    let estimated_tableau_bytes = circuit
        .qubits
        .checked_mul(circuit.qubits)
        .and_then(|v| v.checked_mul(2)?.checked_add(circuit.qubits * 8))
        .map(|v| v as u64);
    let has_mid_circuit_measurement = if counts.3 == 0 {
        false
    } else {
        qrt_sim::terminal_measurement_map(circuit).is_none()
    };
    let mut methods = Vec::new();
    if clifford {
        methods.push("stabilizer".to_string());
    }
    methods.push("statevector".to_string());

    Ok(Analysis {
        schema_version: ANALYSIS_SCHEMA_VERSION,
        qubits: circuit.qubits,
        clbits: circuit.clbits,
        instructions: circuit.instructions.len(),
        gates: counts.0,
        single_qubit_gates: counts.1,
        two_qubit_gates: counts.2,
        measurements: counts.3,
        resets: counts.4,
        barriers: counts.5,
        conditionals,
        depth,
        clifford,
        parameterized: !circuit.parameters.is_empty(),
        parameters: circuit.parameters.keys().cloned().collect(),
        has_mid_circuit_measurement,
        measured_qubits,
        measured_clbits,
        estimated_state_bytes,
        estimated_tableau_bytes,
        method_candidates: methods,
    })
}

/// Reject circuits that mix unsupported semantic edge cases for a given method.
pub fn require_clifford(circuit: &Circuit) -> Result<()> {
    for instruction in &circuit.instructions {
        let gate = match &instruction.op {
            Op::Gate { gate, .. } => Some(*gate),
            Op::If { then, .. } => match then.as_ref() {
                Op::Gate { gate, .. } => Some(*gate),
                _ => None,
            },
            _ => None,
        };
        if let Some(gate) = gate {
            if !gate.is_clifford() {
                return Err(RuntimeError::unsupported(format!(
                    "gate {} is not Clifford; the stabilizer method cannot represent this circuit",
                    gate.name()
                )));
            }
        }
    }
    Ok(())
}

/// True when only Clifford gates appear (measurement/reset/control allowed).
pub fn is_clifford_circuit(circuit: &Circuit) -> bool {
    require_clifford(circuit).is_ok()
        && !circuit.instructions.iter().any(|i| match &i.op {
            Op::Gate { gate, .. } => !gate.is_clifford(),
            Op::If { then, .. } => match then.as_ref() {
                Op::Gate { gate, .. } => !gate.is_clifford(),
                _ => false,
            },
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Circuit, Gate};

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn parallel_and_sequential_depth() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::H, &[1]).unwrap();
        let a = analyze(&c, &limits()).unwrap();
        assert_eq!(a.depth, 1);
        assert_eq!(a.single_qubit_gates, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        let a = analyze(&c, &limits()).unwrap();
        assert_eq!(a.depth, 2);
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        let a = analyze(&c, &limits()).unwrap();
        assert_eq!(a.depth, 3);
        assert_eq!(a.two_qubit_gates, 1);
    }

    #[test]
    fn measurement_and_condition_depth() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.measure(0, 0).unwrap();
        c.push_op(Op::conditional(0, true, Op::gate(Gate::X, &[1], vec![])))
            .unwrap();
        c.measure(1, 1).unwrap();
        let a = analyze(&c, &limits()).unwrap();
        assert_eq!(a.measurements, 2);
        assert_eq!(a.conditionals, 1);
        assert!(a.has_mid_circuit_measurement);
        assert_eq!(a.depth, 4);
        assert_eq!(a.measured_qubits, 2);
        assert_eq!(a.measured_clbits, 2);
    }

    #[test]
    fn clifford_classification_is_conservative() {
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::S, &[0]).unwrap();
        assert!(analyze(&c, &limits()).unwrap().clifford);
        c.add_gate(Gate::T, &[0]).unwrap();
        assert!(!analyze(&c, &limits()).unwrap().clifford);
        assert!(require_clifford(&c).is_err());
    }

    #[test]
    fn parameterized_flag() {
        let mut c = Circuit::new(1, 0);
        c.declare_parameter("theta").unwrap();
        c.add_rotation(Gate::Ry, 0, qrt_core::Expr::param("theta").unwrap())
            .unwrap();
        let a = analyze(&c, &limits()).unwrap();
        assert!(a.parameterized);
        assert_eq!(a.parameters, vec!["theta".to_string()]);
    }
}
