//! Build circuits and run the same CPU simulator used by the Python SDK.
//!
//! ```
//! use heyit::{Circuit, Gate, Limits, CancelToken};
//! use heyit::sim::{unitary_state, KernelMode};
//! let mut bell = Circuit::new(2, 2);
//! bell.add_gate(Gate::H, &[0])?;
//! bell.add_gate(Gate::Cx, &[0, 1])?;
//! let state = unitary_state(&bell, KernelMode::Optimized, &Limits::default(), &CancelToken::new())?;
//! assert!((state.data[3].re - 2_f64.sqrt().recip()).abs() < 1e-12);
//! # Ok::<(), heyit::core::RuntimeError>(())
//! ```
pub use qrt_core as core;
pub use qrt_core::{CancelToken, Circuit, Gate, Limits};
pub use qrt_engine as engine;
pub use qrt_engine::QrtRuntime;
pub use qrt_sim as sim;
