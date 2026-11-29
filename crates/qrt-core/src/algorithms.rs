//! Small, independently testable quantum algorithm constructors built from the
//! typed IR. These are circuits, not hidden simulator shortcuts.

use crate::circuit::{Circuit, Gate};
use crate::error::Result;
use crate::expr::Expr;
use crate::limits::Limits;

/// General n-qubit QFT for the little-endian integer convention used by QRT.
/// The returned circuit has no classical bits and applies the DFT matrix
/// `F[y,x] = exp(2*pi*i*x*y/2^n)/sqrt(2^n)` up to a documented global phase.
pub fn qft_circuit(num_qubits: usize) -> Result<Circuit> {
    if num_qubits == 0 || num_qubits > 28 {
        return Err(crate::error::RuntimeError::invalid(
            "QFT requires 1..=28 qubits",
        ));
    }
    let mut circuit = Circuit::new(num_qubits, 0);
    for j in (0..num_qubits).rev() {
        circuit.add_gate(Gate::H, &[j])?;
        for k in (0..j).rev() {
            let angle = std::f64::consts::PI / 2f64.powi((j - k) as i32);
            circuit.add_gate_expr(Gate::Cp, &[j, k], vec![Expr::constant(angle)?])?;
        }
    }
    for i in 0..num_qubits / 2 {
        circuit.add_gate(Gate::Swap, &[i, num_qubits - 1 - i])?;
    }
    circuit.validate(&Limits::default())?;
    Ok(circuit)
}

/// Exact inverse of [`qft_circuit`].
pub fn inverse_qft_circuit(num_qubits: usize) -> Result<Circuit> {
    if num_qubits == 0 || num_qubits > 28 {
        return Err(crate::error::RuntimeError::invalid(
            "inverse QFT requires 1..=28 qubits",
        ));
    }
    let mut circuit = Circuit::new(num_qubits, 0);
    for i in (0..num_qubits / 2).rev() {
        circuit.add_gate(Gate::Swap, &[i, num_qubits - 1 - i])?;
    }
    for j in 0..num_qubits {
        for k in 0..j {
            let angle = -(std::f64::consts::PI / 2f64.powi((j - k) as i32));
            circuit.add_gate_expr(Gate::Cp, &[j, k], vec![Expr::constant(angle)?])?;
        }
        circuit.add_gate(Gate::H, &[j])?;
    }
    circuit.validate(&Limits::default())?;
    Ok(circuit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qft_shape_is_bounded() {
        for n in 1..=8 {
            let qft = qft_circuit(n).unwrap();
            let inverse = inverse_qft_circuit(n).unwrap();
            qft.validate(&Limits::default()).unwrap();
            inverse.validate(&Limits::default()).unwrap();
            assert!(qft.instructions.len() >= n);
            assert!(inverse.instructions.len() == qft.instructions.len());
        }
        assert!(qft_circuit(0).is_err());
        assert!(qft_circuit(29).is_err());
    }
}
