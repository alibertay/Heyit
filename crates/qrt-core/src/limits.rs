//! Resource limits applied before allocation or dispatch.

use serde::{Deserialize, Serialize};

/// Configurable safe caps. Defaults are intentionally conservative for a
/// laptop-class local runtime and can be lowered by callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Maximum qubits accepted by the IR/parser layer (execution may cap lower).
    pub max_qubits: usize,
    pub max_clbits: usize,
    pub max_instructions: usize,
    pub max_shots: u64,
    pub max_source_bytes: usize,
    pub max_expr_depth: usize,
    /// Maximum state-vector bytes reserved by local execution.
    pub max_state_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            // The IR accepts wide circuits; the state-vector backend preflights
            // memory separately and the stabilizer path supplies the scalable
            // exact Clifford backend.
            max_qubits: 256,
            max_clbits: 1024,
            max_instructions: 1_000_000,
            max_shots: 10_000_000,
            max_source_bytes: 8 * 1024 * 1024,
            max_expr_depth: 64,
            max_state_bytes: 512 * 1024 * 1024,
        }
    }
}

impl Limits {
    pub fn small_for_tests() -> Self {
        Self {
            max_qubits: 8,
            max_clbits: 8,
            max_instructions: 10_000,
            max_shots: 100_000,
            max_source_bytes: 256 * 1024,
            max_expr_depth: 32,
            max_state_bytes: 64 * 1024 * 1024,
        }
    }

    /// Estimated bytes for a complex f64 state vector plus output/scratch.
    /// The model is deliberately conservative and checked for overflow.
    pub fn state_vector_bytes(&self, qubits: usize) -> Option<u64> {
        if qubits >= 63 {
            return None;
        }
        let amplitudes = 1u64.checked_shl(qubits as u32)?;
        // 16 bytes per amplitude + equal scratch + fixed 64 KiB overhead.
        amplitudes.checked_mul(32)?.checked_add(64 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_bytes_are_checked() {
        let limits = Limits::default();
        assert_eq!(limits.state_vector_bytes(0).unwrap(), 32 + 64 * 1024);
        assert_eq!(
            limits.state_vector_bytes(20).unwrap(),
            (1 << 20) * 32 + 64 * 1024
        );
        assert!(limits.state_vector_bytes(62).is_none());
    }
}
