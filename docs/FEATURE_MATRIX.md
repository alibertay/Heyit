# Feature and Command Matrix

Product: **Heyit — Smart Quantum Runtime**. The binary and Python package keep the
`qrt` identifiers for backward compatibility.

Status vocabulary:

- **Implemented** — the public path is implemented in the current tree and
  exercised by local tests.
- **Offline verified** — exercised through intercepted SDK/transport and local
  fixtures only; no live account, queue, price, fidelity or billing is claimed.
- **Live unverified** — code exists for an owner-run live path but this release
  has no live authorization, credential or QPU evidence. Q19/Q20 remain
  `LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.
- **Verified local** — executed on this host through an isolated optional
  toolchain (for example a WSL2/Linux CUDA-Q venv) with recorded evidence.
- **Blocked environment** — a required optional host/toolchain is absent; the
  path fails closed with a typed error.
- **Unsupported** — deliberately rejected; no silent approximation.

## Commands

| Command | Status | Notes |
|---|---|---|
| `qrt version` / `qrt doctor` / `qrt features` | Implemented | Versioned discovery shared by CLI, HTTP and SDK |
| `qrt backends list` | Implemented | Typed capabilities, availability and fees |
| `qrt analyze SOURCE` | Implemented | QASM subset and documented QIR subset |
| `qrt plan SOURCE` | Implemented | Pure planning; no job, spend or provider network |
| `qrt run SOURCE` | Implemented | Local counts/statevector; hardware never falls back silently |
| `qrt estimate SOURCE --observable` | Implemented | Exact, fixed-shot and adaptive expectation |
| `qrt jobs list/get/cancel` | Implemented | Durable lifecycle with typed cancellation races |
| `qrt qea JOB` | Implemented | Quantum Execution Analysis without circuit data/secrets by default |
| `qrt jobs explain JOB` | Implemented | Plan/alternatives/decision/QEA explanation for a durable job |
| `qrt router replay FILE` | Implemented | Frozen QEA replay; never re-executes work |
| `qrt model status/replay` | Implemented | Serialized local-learning state status/reconstruction; absent state means deterministic baseline |
| `qrt serve` | Implemented | Loopback single-user default; opt-in TLS multi-user |
| `qrt provider doctor/plan/run-offline` | Offline verified | Intercepted pinned IBM/Braket SDKs and sanitized fixtures |
| `qrt provider submit` | Live unverified | Dry run unless owner authorization and `--arm-live`; no live call here |
| `qrt benchmark` | Implemented | Local engineering measurements, not a quantum-advantage claim |

## Execution and science features

| Feature | Status | Notes |
|---|---|---|
| Local statevector (CPU, scalar/SSE2/AVX2/owner ASM) | Implemented | f64 exact simulation with checked caps |
| Stabilizer (Clifford) | Implemented | Counts only; non-Clifford gates rejected |
| Aer statevector | Implemented | Actual pinned local Aer bridge, explicit selection/parity |
| Aer noise and MPS | Implemented | Approximate/noisy local simulation; explicit approximation opt-in |
| GPU statevector (RTX 4060 / CuPy) | Implemented | Real local GPU, persistent worker; no CPU fallback or fake label |
| CUDA-Q | Verified local | HR2 configured `cudaq==0.17.0` in an isolated WSL2 Python 3.12 venv and executed real local `qpp-cpu` and `nvidia` fp64 targets. Local simulation only, not a QPU/provider claim. No Windows Python 3.13 wheel; bridge is opt-in via `QRT_CUDAQ_WSL_*` |
| Stim execution backend | Unsupported | Pinned Stim is an oracle/benchmark dependency only |
| Qiskit input | Implemented | Optional conversion with logical qubit/clbit validation |
| QIR input | Implemented | Static Base-style subset, no JIT or dynamic control flow |
| Automatic whole-shot split | Implemented | No child list/backend required; solver-selected targets/slices, best-single alternative, shot conservation |
| Explicit whole-shot split | Implemented | Legacy `--split-shots`, whole circuits, shot conservation |
| All seven allocation modes | Implemented | `single`, `split`, `noise_aware_split`, `redundant_validation`, `adaptive`, `hybrid`, `failover` execute through one graph/admission/scheduler/QEA path |
| Heterogeneous mixture | Implemented | Explicit strata/actual weights; no ideal-truth or fidelity claim |
| Adaptive stopping | Implemented | Anytime/predeclared intervals with target-unmet reporting |
| QEA and replay | Implemented | Per-job/child timeline, ledger reconciliation, frozen replay |
| Local observation learning | Implemented, disabled by default | Actual local QEA training, versioned model, time split, drift/OOD, shadow/promote/rollback/kill, deterministic safety filter; no paid exploration |
| QPU-only scope | Implemented | Hard filter; no simulator substitution or paid default |
| LOCAL_ONLY scope | Implemented | Hard filter; no provider call |
| IBM Quantum live | Live unverified | Offline lifecycle verified; Q19 exempt |
| AWS Braket live | Live unverified | Offline lifecycle verified; Q20 exempt |

## Seven-mode matrix

| Mode | Common planner/scheduler | Public CLI/SDK/HTTP | Mode-specific evidence |
|---|---|---|---|
| `SINGLE` | Yes | Yes | `hr2_graph::single_counts_graph_is_equivalent_and_keeps_legacy_selection` |
| `SPLIT` | Yes | Yes | `hr2_graph::automatic_split_uses_multiple_real_local_engines_and_conserves_shots` |
| `NOISE_AWARE_SPLIT` | Yes | Yes | `hr2_graph::noise_aware_split_preserves_fixed_weights_and_separate_strata` |
| `REDUNDANT_VALIDATION` | Yes | Yes | `hr2_graph::redundant_validation_keeps_results_separate` |
| `ADAPTIVE` | Yes | Yes | `hr2_graph::adaptive_executes_pilot_and_production_batches` |
| `HYBRID` | Yes | Yes | `hr2_graph::hybrid_checkpoint_commits_after_quantum_stage` |
| `FAILOVER` | Yes | Yes | `hr2_graph::failover_uses_real_alternate_after_primary_timeout` |

Unsupported scientific combinations are typed refusals: exact statevector
requests are never split as shot fragments; unknown systematic bias cannot
produce a certified total-error guarantee; contradictory distinct-target limits,
stale snapshots, revoked authorization and changed target identity are rejected
before dispatch. Provider/live rows remain offline/live-unverified as declared.

## Evidence anchors

- `artifacts/reports/hr2_public_surfaces.json` - 21 CLI/HTTP/SDK journeys
- `artifacts/reports/hr2_science_oracle.json` - bounded independent oracle
- `artifacts/reports/hr2_benchmark.json` - curated current-tree benchmark
- `artifacts/reports/hr2_statistics.json` - preregistered coverage families
- `artifacts/reports/hr2_security.json` - fault/security sweep
- `artifacts/reports/hr2_clean_room.json` - clean-room wheel/binary/GPU/Aer/provider
- `artifacts/reports/hr2_learning.json` - real local learning/promotion/plan
- `artifacts/reports/hr2_final.json`, `docs/reports/HR2_CERTIFICATION.md`
- Inherited HR1 evidence remains in `docs/reports/HR1_*.md` and `docs/STATUS_HR1.md`

No row in this matrix asserts a universal speedup, live hardware result,
calibrated provider price or production security certification.
