# HR2 Competitive and Promotion Review

Date: 2026-12-01. Scope: local engineering review for SR47-SR52. No live
provider, paid job, credential or QPU was used. Public documentation and the
locally pinned SDKs are the only external sources. Statements below are
capability comparisons, not vendor benchmarks or superiority claims.

## Sources and pinned scope

| Source | Version/date used here | What was inspected |
|---|---|---|
| Qiskit / IBM Runtime | Qiskit 2.6.2, Aer 0.18.4 in `.venv-tools`; public docs `quantum.cloud.ibm.com/docs` and `github.com/Qiskit/qiskit-ibm-runtime` | Local Aer adapter, statevector/noise/MPS capabilities, provider SDK boundary used by the intercepted IBM adapter |
| CUDA-Q | `cudaq==0.17.0` was recorded on the HR1 WSL2/Linux bridge; not configured on the HR2 final host | Historical local `qpp-cpu`/`nvidia` evidence only; HR2 result is skipped |
| AWS Braket | `amazon-braket-sdk` 1.128.2 and botocore pinned in the tools environment; public docs `docs.aws.amazon.com/braket` | Device search/get, simulator/QPU metadata and intercepted transport |
| Stim | 1.16.0 in `.venv-tools` | Independent Clifford oracle/benchmark only; not advertised as a QRT execution backend |
| qBraid / Arvak / Qonductor | Public project/documentation references in the inherited contract; no runnable local baseline is present in this checkout | Documented scope only; no measured head-to-head result is claimed |

Official starting URLs (public, no authentication): Qiskit Runtime
`https://github.com/Qiskit/qiskit-ibm-runtime`, Aer
`https://github.com/Qiskit/qiskit-aer`, CUDA-Q
`https://github.com/NVIDIA/cuda-quantum`, Braket
`https://github.com/amazon-braket/amazon-braket-sdk-python`, Stim
`https://github.com/quantumlib/Stim`. Exact upstream contents must be rechecked by
the owner before any external publication; this report does not copy vendor
claims.

## Capability distinctions that matter for QRT

- **Qiskit Runtime / Aer**: mature simulator methods and a managed IBM execution
  service. QRT uses Aer as an optional local engine and implements the IBM
  discovery/submission lifecycle only behind intercepted pinned SDK transport.
  No live IBM availability, price, queue or fidelity is claimed.
- **CUDA-Q**: GPU/CPU simulator and programming model. QRT's native persistent
  RTX 4060 worker is independent; the optional CUDA-Q bridge is a separate
  external engine. HR2 did not configure that bridge, so no CUDA-Q parity is
  claimed in HR2.
- **Braket**: managed simulator/QPU access with device metadata. QRT exercises
  official device-search/get and the offline lifecycle only; no S3 write,
  bucket creation or live task is performed.
- **Stim**: highly optimized Clifford sampling. The measured QRT stabilizer is
  much slower in the existing `COMPETITIVE_CPU.md` scope; Stim remains an oracle,
  not a substitute execution target.
- **qBraid / Arvak / Qonductor**: no executable local baseline is available in
  this tree. They are not used as measured comparison numbers.

## Measured local comparisons already retained

- `docs/reports/COMPETITIVE_CPU.md` and
  `artifacts/benchmarks/raw/cpu_competitive_v2.json`: QRT CPU is slower than Aer
  on the recorded end-to-end scope; the report explicitly labels the timing-scope
  mismatch and does not claim a win.
- `docs/reports/GPU.md` and `artifacts/reports/gpu_parity.json`: real RTX 4060
  execution and parity; GPU startup/transfer is reported separately.
- `docs/reports/FINAL_BENCHMARKS.md` and the HR2 bounded benchmark
  (`artifacts/reports/hr2_benchmark.json`) provide current-tree p50/p95 for the
  curated modes and engines. The HR2 report explicitly does not rerun the whole
  E05 suite.

## Promotion decision (SR52)

- Default remains `BALANCED` + `SINGLE` with zero external spend.
- Automatic split/noise-aware/redundant/adaptive/hybrid/failover are opt-in
  allocation choices, not default replacements.
- HR233 local learning remains disabled/shadow-first. No model was promoted to
  the release default; the deterministic planner baseline is retained.
- HR235 coverage families are empirical, bounded Monte Carlo evidence with
  Wilson intervals. No family is promoted on an unproven scientific claim.
- There is no evidence in this tree for a real QPU advantage, universal speedup,
  provider-cost reduction or live hardware fidelity. Those claims remain out of
  scope.
- A future promotion requires the preregistered improvement/non-inferiority
  gates plus owner-run live traces; this report is a retention decision, not a
  claim that the alternatives are useless.

## Negative/inconclusive findings

- HR2 CUDA-Q parity is not available because the optional bridge is absent.
- The existing competitive CPU results favor Aer; QRT does not claim otherwise.
- Learning-model promotion is sensitive to local timing noise; the tested
  pipeline requires a stable validation/holdout gate and otherwise retains the
  baseline.
- The full inherited E05 suite was not rerun as one aggregate in HR234; the
  curated current-tree suite is the recorded evidence and the limitation is
  repeated in `hr2_benchmark.json`.
