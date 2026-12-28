//! QRT simulation kernels: native state vector (with an optional hand-written
//! x86-64 assembly hot loop), exact Clifford stabilizer simulation, sampling,
//! expectation and statistically valid adaptive estimation.

pub mod asm_kernel;
pub mod complex;
pub mod estimator;
pub mod rng;
pub mod sampling;
pub mod stabilizer;
pub mod statevector;

pub use complex::{Matrix2, Matrix4, C64};
pub use estimator::{
    estimate_adaptive, AdaptiveConfig, AdaptiveReport, LookRecord, PauliOutcomeSource,
};
pub use rng::{Rng, RNG_ALGORITHM};
pub use sampling::{
    adaptive_expectation_statevector, exact_expectation, exact_terminal_distribution,
    fixed_shot_expectation, sample_statevector, sample_term_outcomes, state_vector_result,
    terminal_measurement_map, StatevectorPauliSource,
};
pub use stabilizer::{sample_clifford, sample_stabilizer, StabilizerState};
pub use statevector::{
    cpu_dispatch_report, execute_shot, parse_thread_override, sse2_available, thread_settings,
    unitary_state, CpuDispatchReport, CpuFeatures, CpuKernel, KernelMode, StateVector,
    ThreadOverrideStatus, ThreadSettings, PARALLEL_MIN_AMPLITUDES_1Q, PARALLEL_MIN_AMPLITUDES_2Q,
    SIM_THREADS_ENV,
};

pub mod checkpoint;
pub mod trajectory;
