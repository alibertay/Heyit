//! QRT core: domain types, typed circuit IR, QASM subset, validation, result
//! contracts and canonical hashing. This crate contains no backend or IO logic.

pub mod algorithms;
pub mod cancel;
pub mod circuit;
pub mod error;
pub mod expr;
pub mod hash;
pub mod inference;
pub mod limits;
pub mod observable;
pub mod qasm;
pub mod result;
pub mod types;
pub mod util;

pub use algorithms::{inverse_qft_circuit, qft_circuit};
pub use cancel::CancelToken;
pub use circuit::{Circuit, Gate, Instruction, Op, ParameterDef, IR_VERSION};
pub use error::{ErrorKind, Result, RuntimeError, Span};
pub use expr::{Expr, FnKind};
pub use hash::{canonical_bytes, hash_bytes, hash_circuit};
pub use limits::Limits;
pub use observable::{Pauli, PauliSum, PauliTerm};
pub use result::{
    format_bitstring, BackendKind, Counts, ExecutionMode, ExecutionOutcome, ExecutionResult,
    Expectation, Interval, Provenance, StateVectorResult, TerminationReason, BIT_ORDER,
    RESULT_SCHEMA_VERSION,
};
pub use types::{JobId, MicroUsd};

pub const RUNTIME_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMPILER_VERSION: &str = "qrt-compiler-0.1.0";

/// Decode and validate a circuit from JSON with explicit limits. Unknown fields,
/// missing required fields and unsupported schema versions are rejected.
pub fn circuit_from_json(text: &str, limits: &Limits) -> Result<Circuit> {
    let circuit: Circuit = serde_json::from_str(text)?;
    circuit.validate(limits)?;
    Ok(circuit)
}

pub fn circuit_to_json(circuit: &Circuit) -> Result<String> {
    Ok(serde_json::to_string(circuit)?)
}

pub fn outcome_to_json(outcome: &ExecutionOutcome) -> Result<String> {
    outcome.validate()?;
    Ok(serde_json::to_string(outcome)?)
}
