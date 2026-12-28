# Compiler inspection

Circuit.optimize(profile="adaptive", cancel=True, merge=True) returns a new circuit and report. The source circuit remains immutable. The report includes before/after structural analysis with depth, counts, memory estimates, pass notes, identity qubit map, zero-based output_sources and removed source indexes. Fused sources are contributors rather than removed operations.

Disabled copies the input. Basic removes no-ops and cancels adjacent inverses. Standard and adaptive currently use the same conservative local selection including rotation fusion. Advanced applies a second cleanup pass. Custom uses explicit cancellation and merge flags. No operation commutes across a measurement or reset. Circuit.lower(target="line") invokes existing topology compilation and reports logical and physical layouts separately. Other targets are full and directional. Account for the returned permutation when comparing states. This is local compilation, with no hardware calibration promise.

## Checked compilation

heyit.inspection.compile_checked(circuit, profile="adaptive", target=None, cancel=True, merge=True) runs optimize and optional lower. It checks every basis column against the source with logical_to_physical output permutation. compare_unitaries reports columns, max_error and equivalent for 1–6 wires, using absolute complex tolerance 1e-10 including global phase. This uses the same CPU kernels on both sides. Nonunitaries cannot be verified this way. See tests/sdk/test_trajectory.py.
