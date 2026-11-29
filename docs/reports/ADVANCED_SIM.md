# Advanced Simulation Report (Aer Noise/MPS)

Status: N06/N07/N08 verified through the pinned Qiskit Aer bridge on 2026-11-29.

Artifacts:
- `artifacts/reports/advanced_sim.json`
- `artifacts/reports/advanced_e2e.json`
- Worker: `python/qrt_advanced/advanced_worker.py`

## Implementation

- `local-aer-noise`: explicit Qiskit Aer state-vector simulation with
  bit-flip, phase-flip, depolarizing and amplitude-damping noise models. Noise
  parameters, model name, seed, Qiskit/Aer versions and shots are exposed in
  provenance; result mode is `noisy_simulation`, never hardware.
- `local-aer-mps`: Qiskit Aer matrix-product-state simulation with explicit
  bond-dimension and truncation-threshold options; result mode is
  `approximate_simulation` and approximation metadata is required.
- Both require explicit backend selection and `allow_approximation`; auto planning
  lists but rejects them. Mid-circuit/reset/conditional circuits are rejected by
  the current bridge contract rather than silently approximated.

## Tests

- Depolarizing noise Bell run (p=0.2): observed probability mass outside `00/11`,
  provenance backend/mode and simulated-noise note validated.
- Bit-flip p=1 after X: analytic all-zero outcome.
- MPS GHZ with bond dimension 16: only `000/111`, approximation metadata present.
- Opt-in refusal, invalid noise model, and auto-selection refusal pass.
- HTTP job API discovers and executes the forced noise backend end-to-end.
- SDK wheel test exercises the same Rust core with `backend_options` and policy.

## Limitations

- Aer's 2-qubit noise is only wired for the depolarizing model; other models apply
  single-qubit errors to 1q gates only, as documented by the worker metadata.
- No calibrated hardware noise claim. MPS has no global error bound; truncation
  metadata is not a fidelity guarantee.
- Dynamic circuits and non-counts result kinds are rejected by this bridge.
