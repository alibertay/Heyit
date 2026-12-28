//! Deterministic CPU state transfer. The header and amplitudes are separate buffers.
use crate::trajectory::{Noise, Trajectory};
use crate::{statevector::apply_op, KernelMode, Rng, StateVector, C64};
use qrt_core::{
    hash::hash_prefix, hash_bytes, CancelToken, Circuit, Limits, Op, Result, RuntimeError,
    RUNTIME_VERSION,
};
use serde::{Deserialize, Serialize};
use std::time::Instant;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trajectory: Option<Trajectory>,
}
pub struct Checkpoint {
    pub metadata: String,
    pub state: Vec<u8>,
    pub executed: usize,
    pub restored: usize,
    pub timing_ns: [u128; 5],
}

fn header(c: &Circuit, position: usize, initial: &str, state: &[u8]) -> Header {
    Header {
        format: 1,
        runtime: RUNTIME_VERSION.into(),
        backend: "cpu-statevector".into(),
        ordering: "q0-lsb".into(),
        precision: "complex128-le".into(),
        qubits: c.qubits,
        clbits: c.clbits,
        position,
        prefix: hash_prefix(c, position).expect("validated checkpoint position"),
        initial: initial.into(),
        configuration: "optimized/ideal/bound-ir/classical-zero/no-rng".into(),
        state_sha256: hash_bytes(state),
        trajectory: None,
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
    let mut data = Vec::new();
    data.try_reserve_exact(bytes.len() / 16)
        .map_err(|_| RuntimeError::budget("cannot reserve state"))?;
    let mut norm = 0.0;
    for b in bytes.chunks_exact(16) {
        let z = C64::new(
            f64::from_le_bytes(b[..8].try_into().unwrap()),
            f64::from_le_bytes(b[8..].try_into().unwrap()),
        );
        if !z.re.is_finite() || !z.im.is_finite() {
            return Err(RuntimeError::invalid("nonfinite amplitude"));
        }
        norm += z.norm_sqr();
        data.push(z);
    }
    if (norm - 1.0).abs() > 1e-9 {
        return Err(RuntimeError::invalid("state not normalized"));
    }
    Ok(StateVector {
        num_qubits: qubits,
        data,
    })
}
pub fn export_state(state: &StateVector, limits: &Limits) -> Result<Vec<u8>> {
    if state.num_qubits > limits.max_qubits
        || state.num_qubits >= usize::BITS as usize
        || state.data.len() != 1usize << state.num_qubits
        || state.data.len() as u64 > limits.max_state_bytes / 16
    {
        return Err(RuntimeError::budget("state shape or budget mismatch"));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(state.data.len() * 16)
        .map_err(|_| RuntimeError::budget("cannot reserve serialized state"))?;
    let mut norm = 0.0;
    for z in &state.data {
        if !z.re.is_finite() || !z.im.is_finite() {
            return Err(RuntimeError::invalid("nonfinite amplitude"));
        }
        norm += z.norm_sqr();
        out.extend(z.re.to_le_bytes());
        out.extend(z.im.to_le_bytes());
    }
    if (norm - 1.0).abs() > 1e-9 {
        return Err(RuntimeError::invalid("state not normalized"));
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
    continue_cpu(c, stop, previous, initial, limits, cancel, None)
}

fn attach(header: &mut Header, trajectory: Option<Trajectory>) -> Result<()> {
    if let Some(t) = trajectory {
        header.format = 2;
        header.configuration = format!("seeded-trajectory/{}", t.signature()?);
        header.trajectory = Some(t);
    }
    Ok(())
}

pub fn continue_cpu(
    c: &Circuit,
    stop: usize,
    previous: Option<(&str, &[u8])>,
    initial: Option<&[u8]>,
    limits: &Limits,
    cancel: &CancelToken,
    mode: Option<(u64, Option<Noise>)>,
) -> Result<Checkpoint> {
    let begin = Instant::now();
    c.validate(limits)?;
    let mut trajectory = mode
        .map(|(seed, noise)| Trajectory::new(seed, noise, c.qubits, c.clbits))
        .transpose()?;
    if stop > c.instructions.len()
        || !c.is_fully_bound()
        || trajectory.is_none()
            && c.instructions[..stop]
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
    let mut validated = begin.elapsed().as_nanos();
    let (mut state, start) = if let Some((text, bytes)) = previous {
        if text.len() > 49152 || bytes.len() as u64 != size {
            return Err(RuntimeError::invalid("invalid checkpoint size"));
        }
        let old: Header = serde_json::from_str(text)?;
        if old.position > stop {
            return Err(RuntimeError::invalid("checkpoint beyond requested stop"));
        }
        match (&old.trajectory, &trajectory) {
            (Some(saved), Some(requested)) => saved.validate(requested, old.position)?,
            (None, None) => {}
            _ => return Err(RuntimeError::invalid("trajectory mode mismatch")),
        }
        let mut expected = header(c, old.position, &identity, bytes);
        attach(&mut expected, old.trajectory.clone())?;
        if old.runtime == "0.1.2" && old.format == 1 && trajectory.is_none() {
            expected.runtime = old.runtime.clone()
        }
        if old != expected {
            return Err(RuntimeError::invalid(
                "incompatible checkpoint or damaged state",
            ));
        }
        trajectory = old.trajectory;
        validated = begin.elapsed().as_nanos();
        (import_state(c.qubits, bytes, limits)?, old.position)
    } else if let Some(bytes) = initial {
        (import_state(c.qubits, bytes, limits)?, 0)
    } else {
        (StateVector::zero(c.qubits, limits)?, 0)
    };
    let loaded = begin.elapsed().as_nanos();
    let mut bits = vec![false; c.clbits];
    let mut rng = Rng::from_seed(0);
    let mut executed = 0;
    for instruction in &c.instructions[start..stop] {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("checkpoint interrupted"));
        }
        if let Some(t) = trajectory.as_mut() {
            t.step(start + executed, &mut state, &instruction.op, cancel)?;
        } else {
            apply_op(
                &mut state,
                &instruction.op,
                &mut bits,
                KernelMode::Optimized,
                &mut rng,
                cancel,
            )?;
        }
        executed += 1;
    }
    let evolved = begin.elapsed().as_nanos();
    let bytes = export_state(&state, limits)?;
    let exported = begin.elapsed().as_nanos();
    let mut output = header(c, stop, &identity, &bytes);
    attach(&mut output, trajectory)?;
    let metadata = serde_json::to_string(&output)?;
    if metadata.len() > 49152 {
        return Err(RuntimeError::budget("checkpoint metadata limit"));
    }
    Ok(Checkpoint {
        timing_ns: [
            validated,
            loaded - validated,
            evolved - loaded,
            exported - evolved,
            begin.elapsed().as_nanos() - exported,
        ],
        metadata,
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
