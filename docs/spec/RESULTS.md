# Result and Provenance Contract

## Typed results (schema 1)

### Counts

`schema_version`, `num_bits`, `bit_order`, `shots`, `counts: map<bitstring,u64>`.
Validation: non-empty, non-zero outcomes only, correct bit width/characters, no
zero counts, sum equals completed shots. Bit order string is fixed and documented
in `SEMANTICS.md`.

### Expectation

`value`, optional `interval {lower,upper,confidence}`, `exact`, `method`,
`effective_shots`, `num_terms`, optional `stop_reason`, `assumptions`,
`bias_caveat`.

Validation: finite value; exact results have no sampling interval; sampled results
require a positive effective shot count, confidence strictly inside (0,1), an
ordered interval containing the value, and a documented method/assumptions.
Intervals cover sampling variation under stated assumptions, not fidelity to an
ideal target.

### StateVector

Local-only complex f64 amplitudes in little-endian index order. Validation bounds
qubit count, checks length `2^n`, finite amplitudes and norm within 1e-9. A QPU
state-vector promise is never made.

### Provenance

Records requested/selected backend, backend kind (simulator/mock/hardware),
execution mode (ideal/noisy simulation, hardware, mock), mock flag, input and
compiled hashes, runtime/compiler versions, seed, requested/completed shots,
start/end UTC timestamps, termination reason, plan hash, capability snapshot,
approximation/calibration metadata where applicable, estimated/actual cost in
micro-USD with source, and notes. Validation rejects mock/hardware/result labeling
inconsistencies, invalid hashes and shots mismatches.

## Statistical semantics

- Seeded local sampling is reproducible under the documented RNG version
  (`qrt-xoshiro256starstar-splitmix64-v1`). Hardware randomness would not be made
  reproducible by the same seed and is not claimed.
- Fixed-shot baseline: independent weighted Pauli outcomes bounded by
  `W = sum |w_j|`; Hoeffding radius
  `W * sqrt(2 ln(2/alpha)/n)` at confidence `1-alpha`.
- Adaptive baseline: predeclared geometric cumulative looks `n_k`, union bound
  with `alpha/K` per look; radius
  `W * sqrt(2 ln(2K/alpha)/n_k)`. The guarantee is about the sampled execution
  distribution's expectation. It is conservative and should not be described as
  variance-adaptive or sample-optimal.
- Coverage experiments use fixed seeds and predeclared scenarios; empirical
  coverage is a smoke check, not a mathematical proof. Reaching `max_shots`
  without radius <= epsilon is reported as target unmet, not success.
- Different devices/calibrations/noise models are not pooled as identically
  distributed without stated assumptions. No generic hardware fidelity promise is
  exposed.

## Serialization and versions

JSON structs deny unknown fields. Schema versions are explicit; unknown versions
are rejected. Canonical program hashing is separate from presentation JSON. The
result schema is version 1 for this release; any breaking change requires a
versioned migration.
