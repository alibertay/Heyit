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
| CUDA-Q | Verified local | Pinned `cudaq==0.17.0` on an isolated WSL2 Python 3.12 venv; actual `qpp-cpu` and `nvidia` fp64 targets executed. No Windows Python 3.13 wheel; bridge is opt-in via `QRT_CUDAQ_WSL_*` |
| Stim execution backend | Unsupported | Pinned Stim is an oracle/benchmark dependency only |
| Qiskit input | Implemented | Optional conversion with logical qubit/clbit validation |
| QIR input | Implemented | Static Base-style subset, no JIT or dynamic control flow |
| Whole-shot split | Implemented | Explicit `--split-shots`, whole circuits, shot conservation |
| Heterogeneous mixture | Implemented | Explicit strata/actual weights; no ideal-truth or fidelity claim |
| Adaptive stopping | Implemented | Anytime/predeclared intervals with target-unmet reporting |
| QEA and replay | Implemented | Per-job/child timeline, ledger reconciliation, frozen replay |
| QPU-only scope | Implemented | Hard filter; no simulator substitution or paid default |
| LOCAL_ONLY scope | Implemented | Hard filter; no provider call |
| IBM Quantum live | Live unverified | Offline lifecycle verified; Q19 exempt |
| AWS Braket live | Live unverified | Offline lifecycle verified; Q20 exempt |

## Evidence anchors

- `docs/reports/HR1_PRODUCT.md` and `artifacts/reports/hr26_product.json`
- `docs/reports/HR1_ROUTER.md` and `artifacts/reports/hr16_policy.json`
- `docs/reports/HR1_PERFORMANCE.md` and `artifacts/reports/hr08_fair_benchmark.json`
- `docs/reports/HR1_PROVIDER.md` and `artifacts/reports/hr14_provider_lifecycle.json`
- `docs/reports/HR1_SECURITY.md` and `artifacts/reports/hr28_public_scan.json`
- `docs/reports/HR1_RELEASE.md`, `artifacts/release/RELEASE_MANIFEST.json`
- `docs/reports/HR1_CERTIFICATION.md`, `docs/STATUS_HR1.md`

No row in this matrix asserts a universal speedup, live hardware result,
calibrated provider price or production security certification.
