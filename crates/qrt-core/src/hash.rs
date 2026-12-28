//! Canonical, platform-independent program encoding and SHA-256 hashing.
//!
//! The hash covers semantics only: schema version, qubit/clbit counts, declared
//! parameter names/defaults and the ordered operation stream. Source spans,
//! display name, JSON formatting and map iteration order are excluded.

use sha2::{Digest, Sha256};

use crate::circuit::{Circuit, Gate, Op};
use crate::expr::Expr;

const MAGIC: &[u8] = b"QRT-CANONICAL-IR\x00\x01";

pub fn canonical_bytes(circuit: &Circuit) -> Vec<u8> {
    encode_prefix(circuit, circuit.instructions.len())
}

/// Hash only the requested prefix using the same canonical encoding as a full circuit.
pub fn hash_prefix(circuit: &Circuit, stop: usize) -> Option<String> {
    (stop <= circuit.instructions.len()).then(|| hash_bytes(&encode_prefix(circuit, stop)))
}

fn encode_prefix(circuit: &Circuit, stop: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + stop * 24);
    out.extend_from_slice(MAGIC);
    put_u32(&mut out, circuit.version);
    put_u64(&mut out, circuit.qubits as u64);
    put_u64(&mut out, circuit.clbits as u64);
    put_u64(&mut out, circuit.parameters.len() as u64);
    for (name, def) in &circuit.parameters {
        put_str(&mut out, name);
        match def.default {
            Some(v) => {
                out.push(1);
                put_f64(&mut out, v);
            }
            None => out.push(0),
        }
    }
    put_u64(&mut out, stop as u64);
    for instruction in &circuit.instructions[..stop] {
        encode_op(&mut out, &instruction.op);
    }
    out
}

pub fn hash_circuit(circuit: &Circuit) -> String {
    hash_bytes(&canonical_bytes(circuit))
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn encode_op(out: &mut Vec<u8>, op: &Op) {
    match op {
        Op::Gate {
            gate,
            targets,
            params,
        } => {
            out.push(1);
            out.push(gate_tag(*gate));
            put_u64(out, targets.len() as u64);
            for t in targets {
                put_u64(out, *t as u64);
            }
            put_u64(out, params.len() as u64);
            for expr in params {
                encode_expr(out, expr);
            }
        }
        Op::Measure { qubit, clbit } => {
            out.push(2);
            put_u64(out, *qubit as u64);
            put_u64(out, *clbit as u64);
        }
        Op::Reset { qubit } => {
            out.push(3);
            put_u64(out, *qubit as u64);
        }
        Op::Barrier { qubits } => {
            out.push(4);
            put_u64(out, qubits.len() as u64);
            for q in qubits {
                put_u64(out, *q as u64);
            }
        }
        Op::If { clbit, value, then } => {
            out.push(5);
            put_u64(out, *clbit as u64);
            out.push(u8::from(*value));
            encode_op(out, then);
        }
    }
}

fn encode_expr(out: &mut Vec<u8>, expr: &Expr) {
    match expr {
        Expr::Const { value } => {
            out.push(1);
            put_f64(out, *value);
        }
        Expr::Param { name } => {
            out.push(2);
            put_str(out, name);
        }
        Expr::Neg { arg } => {
            out.push(3);
            encode_expr(out, arg);
        }
        Expr::Add { left, right } => binary(out, 4, left, right),
        Expr::Sub { left, right } => binary(out, 5, left, right),
        Expr::Mul { left, right } => binary(out, 6, left, right),
        Expr::Div { left, right } => binary(out, 7, left, right),
        Expr::Pow { left, right } => binary(out, 8, left, right),
        Expr::Func { func, arg } => {
            out.push(9);
            out.push(match func {
                crate::expr::FnKind::Sin => 1,
                crate::expr::FnKind::Cos => 2,
                crate::expr::FnKind::Tan => 3,
                crate::expr::FnKind::Exp => 4,
                crate::expr::FnKind::Ln => 5,
                crate::expr::FnKind::Sqrt => 6,
            });
            encode_expr(out, arg);
        }
    }
}

fn binary(out: &mut Vec<u8>, tag: u8, left: &Expr, right: &Expr) {
    out.push(tag);
    encode_expr(out, left);
    encode_expr(out, right);
}

fn gate_tag(gate: Gate) -> u8 {
    match gate {
        Gate::Id => 1,
        Gate::X => 2,
        Gate::Y => 3,
        Gate::Z => 4,
        Gate::H => 5,
        Gate::S => 6,
        Gate::Sdg => 7,
        Gate::T => 8,
        Gate::Tdg => 9,
        Gate::Rx => 10,
        Gate::Ry => 11,
        Gate::Rz => 12,
        Gate::Cx => 13,
        Gate::Cz => 14,
        Gate::Swap => 15,
        Gate::Cp => 16,
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f64(out: &mut Vec<u8>, v: f64) {
    // Normalize negative zero so semantically identical values hash equally.
    let v = if v == 0.0 { 0.0 } else { v };
    out.extend_from_slice(&v.to_bits().to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u64(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit::{Circuit, Gate};
    use crate::expr::Expr;

    fn sample() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.name = Some("bell".into());
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        c
    }

    #[test]
    fn hash_is_deterministic() {
        let a = sample();
        let b = sample();
        assert_eq!(hash_circuit(&a), hash_circuit(&b));
        assert_eq!(hash_circuit(&a).len(), 64);
    }

    #[test]
    fn display_name_does_not_change_semantic_hash() {
        let mut a = sample();
        let mut b = sample();
        a.name = Some("one".into());
        b.name = Some("two".into());
        assert_eq!(hash_circuit(&a), hash_circuit(&b));
    }

    #[test]
    fn operation_order_changes_hash() {
        let mut a = sample();
        a.instructions.swap(0, 1);
        assert_ne!(hash_circuit(&sample()), hash_circuit(&a));
    }

    #[test]
    fn version_changes_hash() {
        let mut a = sample();
        a.version = 2;
        assert_ne!(hash_circuit(&sample()), hash_circuit(&a));
    }

    #[test]
    fn negative_zero_constant_hashes_like_zero() {
        let mut a = Circuit::new(1, 0);
        a.add_rotation(Gate::Rz, 0, Expr::constant(0.0).unwrap())
            .unwrap();
        let mut b = Circuit::new(1, 0);
        b.add_rotation(Gate::Rz, 0, Expr::constant(-0.0).unwrap())
            .unwrap();
        assert_eq!(hash_circuit(&a), hash_circuit(&b));
    }
}
