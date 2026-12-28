# Terminal channels

heyit.noise.probabilities(circuit, wire, model, p, **settings) uses NumPy and the native ideal state, limited to 16 qubits. This exact terminal single-wire channel is applied immediately before Z observation. It is not a gate-by-gate trajectory simulation or hardware mitigation. Diagonal probabilities cannot detect a final pure phase error.

Models bit_flip, phase_flip, amplitude_damping, phase_damping and symmetric readout use p in [0,1]. Depolarizing distributes total p equally over X, Y, Z. Thermal relaxation uses duration, t1 and t2 in consistent units, zero equilibrium excitation and 0 < t2 <= 2 t1. Phase damping multiplies coherence by sqrt(1-p). Custom kraus accepts one to sixteen finite 2×2 matrices with sum of K†K equal to I within 1e-10. channels() exposes the quantum operators for direct checks. No provider configuration is read.

## Per-operation trajectories in 0.1.3

Use the Rust continue_cpu trajectory mode or Circuit.checkpoint(seed=7, noise=(0, "bit_flip", 0.25)). One chosen target wire receives an independent error after each executed gate on that wire. Probability is finite in [0,1]. bit_flip applies X, phase_flip applies Z and depolarizing chooses uniformly among X, Y and Z on error. No error follows skipped instructions, reset, barrier or measurement. Damping, Kraus, thermal and readout trajectory continuation remain unsupported.
