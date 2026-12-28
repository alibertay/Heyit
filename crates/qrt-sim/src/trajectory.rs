//! A single seeded, conditional CPU trajectory. Never an ensemble average.
use crate::{statevector::apply_op, KernelMode, Rng, StateVector, RNG_ALGORITHM};
use qrt_core::{hash_bytes, CancelToken, Gate, Op, Result, RuntimeError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Noise {
    pub wire: usize,
    pub model: String,
    pub probability: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trajectory {
    pub seed: u64,
    pub algorithm: String,
    pub rng: [u64; 4],
    pub classical: Vec<bool>,
    /// Absolute instruction index, classical destination and observed value.
    pub measurements: Vec<(usize, usize, bool)>,
    pub noise: Option<Noise>,
}

impl Trajectory {
    pub(crate) fn new(
        seed: u64,
        noise: Option<Noise>,
        qubits: usize,
        clbits: usize,
    ) -> Result<Self> {
        if let Some(n) = &noise {
            if n.wire >= qubits
                || !(0.0..=1.0).contains(&n.probability)
                || !matches!(n.model.as_str(), "bit_flip" | "phase_flip" | "depolarizing")
            {
                return Err(RuntimeError::invalid(
                    "unsupported trajectory channel, probability or wire",
                ));
            }
        }
        Ok(Self {
            seed,
            algorithm: RNG_ALGORITHM.into(),
            rng: Rng::from_seed(seed).snapshot(),
            classical: vec![false; clbits],
            measurements: vec![],
            noise,
        })
    }
    pub(crate) fn validate(&self, requested: &Self, position: usize) -> Result<()> {
        if self.algorithm != RNG_ALGORITHM
            || self.seed != requested.seed
            || self.noise != requested.noise
            || self.classical.len() != requested.classical.len()
            || Rng::restore(self.rng).is_none()
            || self.measurements.len() > 1024
            || self.measurements.windows(2).any(|w| w[0].0 >= w[1].0)
            || self
                .measurements
                .iter()
                .any(|(i, b, _)| *i >= position || *b >= self.classical.len())
        {
            return Err(RuntimeError::invalid(
                "incompatible trajectory continuation",
            ));
        }
        Ok(())
    }
    pub(crate) fn signature(&self) -> Result<String> {
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }
    pub(crate) fn step(
        &mut self,
        index: usize,
        state: &mut StateVector,
        mut op: &Op,
        cancel: &CancelToken,
    ) -> Result<()> {
        while let Op::If { clbit, value, then } = op {
            if self.classical[*clbit] != *value {
                return Ok(());
            }
            op = then;
        }
        let mut rng =
            Rng::restore(self.rng).ok_or_else(|| RuntimeError::invalid("invalid RNG state"))?;
        apply_op(
            state,
            op,
            &mut self.classical,
            KernelMode::Optimized,
            &mut rng,
            cancel,
        )?;
        if let Op::Measure { clbit, .. } = op {
            if self.measurements.len() >= 1024 {
                return Err(RuntimeError::budget(
                    "trajectory measurement history exceeds 1024 outcomes",
                ));
            }
            self.measurements
                .push((index, *clbit, self.classical[*clbit]));
        }
        if let (Op::Gate { targets, .. }, Some(noise)) = (op, &self.noise) {
            if targets.contains(&noise.wire)
                && noise.probability > 0.0
                && rng.next_f64() < noise.probability
            {
                let gate = match noise.model.as_str() {
                    "bit_flip" => Gate::X,
                    "phase_flip" => Gate::Z,
                    "depolarizing" => [Gate::X, Gate::Y, Gate::Z][(rng.next_f64() * 3.0) as usize],
                    _ => return Err(RuntimeError::unsupported("unknown trajectory channel")),
                };
                state.apply_gate(gate, &[noise.wire], None, KernelMode::Optimized, cancel)?;
            }
        }
        self.rng = rng.snapshot();
        Ok(())
    }
}
