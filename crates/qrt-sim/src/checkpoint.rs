//! Deterministic CPU state transfer. The header and amplitudes are separate buffers.
use crate::{statevector::apply_op, KernelMode, Rng, StateVector, C64};
use qrt_core::{
    hash_bytes, hash_circuit, CancelToken, Circuit, Limits, Op, Result, RuntimeError,
    RUNTIME_VERSION,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub format: u32,
    pub runtime: String,
    pub backend: String,
    pub ordering: String,
    pub precision: String,
    pub qubits: usize,
    pub clbits: usize,
    pub position: usize,
    pub prefix: String,
    pub initial: String,
    pub configuration: String,
    pub state_sha256: String,
}
pub struct Checkpoint {
    pub metadata: String,
    pub state: Vec<u8>,
    pub executed: usize,
    pub restored: usize,
}

fn header(c: &Circuit, position: usize, initial: &str, state: &[u8]) -> Header {
    let mut prefix = c.clone();
    prefix.instructions.truncate(position);
    Header {
        format: 1,
        runtime: RUNTIME_VERSION.into(),
        backend: "cpu-statevector".into(),
        ordering: "q0-lsb".into(),
        precision: "complex128-le".into(),
        qubits: c.qubits,
        clbits: c.clbits,
        position,
        prefix: hash_circuit(&prefix),
        initial: initial.into(),
        configuration: "optimized/ideal/bound-ir/classical-zero/no-rng".into(),
        state_sha256: hash_bytes(state),
    }
}

pub fn import_state(qubits: usize, bytes: &[u8], limits: &Limits) -> Result<StateVector> {
    if qubits > limits.max_qubits
        || qubits >= usize::BITS as usize
        || (1u64 << qubits).checked_mul(16) != Some(bytes.len() as u64)
        || bytes.len() as u64 > limits.max_state_bytes
    {
        return Err(RuntimeError::invalid("state shape or budget mismatch"));
    }
    let mut state = StateVector::zero(qubits, limits)?;
    for (z, b) in state.data.iter_mut().zip(bytes.chunks_exact(16)) {
        *z = C64::new(
            f64::from_le_bytes(b[..8].try_into().unwrap()),
            f64::from_le_bytes(b[8..].try_into().unwrap()),
        );
        if !z.re.is_finite() || !z.im.is_finite() {
            return Err(RuntimeError::invalid("nonfinite amplitude"));
        }
    }
    state.ensure_normalized(1e-9)?;
    Ok(state)
}
pub fn export_state(state: &StateVector, limits: &Limits) -> Result<Vec<u8>> {
    if state.num_qubits > limits.max_qubits
        || state.num_qubits >= usize::BITS as usize
        || state.data.len() != 1usize << state.num_qubits
        || state.data.len() as u64 > limits.max_state_bytes / 16
    {
        return Err(RuntimeError::budget("state shape or budget mismatch"));
    }
    state.ensure_normalized(1e-9)?;
    let mut out = Vec::with_capacity(state.data.len() * 16);
    for z in &state.data {
        if !z.re.is_finite() || !z.im.is_finite() {
            return Err(RuntimeError::invalid("nonfinite amplitude"));
        }
        out.extend(z.re.to_le_bytes());
        out.extend(z.im.to_le_bytes());
    }
    Ok(out)
}
/// Execute exactly [previous.position, stop). A custom initial state must be identified on every branch.
pub fn checkpoint(
    c: &Circuit,
    stop: usize,
    previous: Option<(&str, &[u8])>,
    initial: Option<&[u8]>,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<Checkpoint> {
    c.validate(limits)?;
    if stop > c.instructions.len()
        || !c.is_fully_bound()
        || c.instructions[..stop]
            .iter()
            .any(|i| !matches!(i.op, Op::Gate { .. } | Op::Barrier { .. }))
    {
        return Err(RuntimeError::invalid(
            "expected a bound unitary prefix and valid stop position",
        ));
    }
    let estimate = limits
        .state_vector_bytes(c.qubits)
        .ok_or_else(|| RuntimeError::budget("state size overflow"))?;
    let size = (1u64 << c.qubits)
        .checked_mul(16)
        .ok_or_else(|| RuntimeError::budget("state overflow"))?;
    if estimate > limits.max_state_bytes || initial.is_some_and(|b| b.len() as u64 != size) {
        return Err(RuntimeError::budget(
            "checkpoint state exceeds budget or shape mismatch",
        ));
    }
    let identity = initial.map(hash_bytes).unwrap_or_else(|| "zero".into());
    let (mut state, start) = if let Some((text, bytes)) = previous {
        if text.len() > 4096 || bytes.len() as u64 != size {
            return Err(RuntimeError::invalid("invalid checkpoint size"));
        }
        let old: Header = serde_json::from_str(text)?;
        if old.position > stop || old != header(c, old.position, &identity, bytes) {
            return Err(RuntimeError::invalid(
                "incompatible checkpoint or damaged state",
            ));
        }
        (import_state(c.qubits, bytes, limits)?, old.position)
    } else if let Some(bytes) = initial {
        (import_state(c.qubits, bytes, limits)?, 0)
    } else {
        (StateVector::zero(c.qubits, limits)?, 0)
    };
    let mut bits = vec![false; c.clbits];
    let mut rng = Rng::from_seed(0);
    let mut executed = 0;
    for instruction in &c.instructions[start..stop] {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("checkpoint interrupted"));
        }
        apply_op(
            &mut state,
            &instruction.op,
            &mut bits,
            KernelMode::Optimized,
            &mut rng,
            cancel,
        )?;
        executed += 1;
    }
    let bytes = export_state(&state, limits)?;
    Ok(Checkpoint {
        metadata: serde_json::to_string(&header(c, stop, &identity, &bytes))?,
        state: bytes,
        executed,
        restored: start,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::Gate;
    #[test]
    fn branch_and_reject() {
        let mut c = Circuit::new(3, 3);
        for i in 0..1000 {
            c.add_gate([Gate::H, Gate::S, Gate::X][i % 3], &[i % 2])
                .unwrap();
        }
        let l = Limits::default();
        let cancel = CancelToken::new();
        let a = checkpoint(&c, 900, None, None, &l, &cancel).unwrap();
        let resume =
            |c: &Circuit| checkpoint(c, 1000, Some((&a.metadata, &a.state)), None, &l, &cancel);
        assert_eq!(resume(&c).unwrap().executed, 100);
        c.instructions[949].op = Op::gate(Gate::Y, &[2], vec![]);
        let b = resume(&c).unwrap();
        assert_eq!((b.executed, b.restored), (100, 900));
        assert_eq!(
            b.state,
            export_state(
                &crate::unitary_state(&c, KernelMode::Optimized, &l, &cancel).unwrap(),
                &l
            )
            .unwrap()
        );
        c.instructions[4].op = Op::gate(Gate::Z, &[0], vec![]);
        assert!(resume(&c).is_err());
        assert!(checkpoint(
            &c,
            1000,
            None,
            None,
            &Limits {
                max_state_bytes: 4,
                ..l
            },
            &cancel
        )
        .is_err());
    }
}
