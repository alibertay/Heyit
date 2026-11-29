# QRT v2 Independent Baseline Audit

Date: 2026-11-29 (UTC)
Historical base: commit `31fc762d126ac11896fa7e410d0dbab42ebae011`
Current audit execution: Windows 11 x86_64, Rust 1.85.0, Python 3.13.1,
RTX 4060 Laptop (8188 MiB, driver 610.91, CUDA UMD 13.3), WSL2 Ubuntu 26.04.

## Checkout and historical evidence reconciliation

- The repository and both reported historical commits exist; no reset was done.
- Historical v1 ledger is preserved unchanged at `harness/tasks_v1.json`
  (64 IDs). Actual historical counts are 53 DONE, 7 BLOCKED_EXTERNAL,
  4 DEFERRED_EXPERIMENTAL, 0 FAILED, 0 TODO. `P05` is present and DONE in the
  ledger; the v1 report prose/range ambiguity is reconciled in the v2 crosswalk.
- Historical evidence/runs are preserved. New v2 tasks do not inherit DONE merely
  from v1 prose; they require v2 acceptance commands.
- The v2 harness is `harness/run.py` with ledger `harness/tasks_v2.json` (61
  tasks: 59 mandatory, Q19/Q20 `LIVE_EXEMPT`), profiles in `config_v2.json`.
  Historical harness remains executable as `harness/run_v1.py`.

## Environment/SDK audit

- NumPy 2.5.5, Qiskit 2.6.2, Qiskit Aer 0.18.4, qiskit-ibm-runtime 0.52.1,
  amazon-braket-sdk 1.128.2, Braket default simulator 1.43.2, Stim 1.16.0,
  pyqir installed, CuPy 14.2.0 with CUDA 13 runtime packages.
- Real GPU context succeeds: one NVIDIA GeForce RTX 4060 Laptop GPU, ~7.45 GiB
  free. This enables real G11–G16 work; it is not a hosted billable runner.
- Real provider SDKs import and expose the required public boundaries
  (`QiskitRuntimeService`, `SamplerV2`, `AwsDevice`, `AwsQuantumTask`, etc.).
  No account authentication or provider network call was made.
- Dependency lock: `requirements-tools.lock`; advisory database freshness remains
  a separate E04 check.

## Classified findings

| ID | Severity | Finding | Evidence / impact | Remediation |
|---|---|---|---|---|
| AUD-01 | medium | General QFT/controlled phase absent in v0.1 (only a decomposed 2q fixture) | `qrt-core` gate set lacks CP; F01 | Implement CP/controlled rotations and n-QFT with independent DFT tests |
| AUD-02 | medium | QASM subset lacks loops/custom gates; QIR only feasibility | parser tests; F02/F04 | Bounded expansion plus vetted QIR ingestion |
| AUD-03 | medium | GPU, noise/density, MPS absent from v0.1 | old task G02/G03/S08/G04 | v2 G11–G16, N06/N07 with actual tools |
| AUD-04 | high | Provider adapters absent; only offline mock/contract fixture | old Q02–Q04 | Real IBM/Braket bridges, offline intercepted tests; live exempt |
| AUD-05 | medium | Workers are in-process threads; queued jobs not auto-resumed | executor/store tests; R01/R02 | Durable rehydration and separate OS worker processes |
| AUD-06 | medium | Remote/TLS worker mode and multi-user HTTP absent | D04/E02 | TLS mTLS worker protocol and authenticated service |
| AUD-07 | medium | Adaptive/online planner alternatives not implemented | old A06/P05 labels | A11–A19 mandatory implementation and experiments |
| AUD-08 | medium | Assembly coverage only one-qubit kernel; no AVX2/FMA dispatch or competitive evidence | asm_kernel tests; N01–N03/N09 | Measure and add safe dispatch/kernels where beneficial |
| AUD-09 | low | Historical report said Qiskit/Stim unavailable and advisory DB unavailable | old report | Tools installed now; advisory/SBOM tracked in E04 |
| AUD-10 | low | v1 report P05 prose ambiguity | old ledger vs report | v2 crosswalk and exact v2 counts |

No high/critical *implemented local path* correctness or security exposure was
found in the audited v0.1 code beyond the feature gaps above: invalid inputs are
bounded, local execution is offline/zero-spend, job result commits are fenced,
and hardware/mock/provider absence fails closed. AUD-04 is a missing mandatory
capability, not a silent simulation; it is closed by v2 provider work.

## Audit conclusion

U01/U03 audit evidence is current-tree based. The mandatory v2 gaps are real and
are mapped to implementation tasks; historical successes are not reused as v2
DONE. U05 baseline repair scope is limited to any defects found during the v2
differential/security reruns; missing v2 capabilities remain mandatory tasks and
cannot be waived.
