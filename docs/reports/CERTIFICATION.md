# QRT Certification

Final local state: **LOCAL_RELEASE_READY** for the mandatory local scope.
Machine-readable companion: `artifacts/reports/certification.json`.

- Final release verification run: `20261129T103718Z-verify-release-600e1dc2`
- Result: PASS (13/13 commands, mandatory ledger gate satisfied)
- Ledger: 64 tasks = 53 DONE, 7 BLOCKED_EXTERNAL, 4 DEFERRED_EXPERIMENTAL,
  0 FAILED, 0 TODO. Blocked/deferred tasks are not counted as passes.
- Additional profiles executed: quick PASS, full PASS, oracle PASS,
  provider-contract PASS, distributed PASS (local two workers), bench PASS,
  python SDK PASS, GPU profile BLOCKED_EXTERNAL as expected.

## Certification levels

| Level | Scope | Status |
|---|---|---|
| L0 | Build, type checks, unit tests, offline contracts | PASS |
| L1 | Native simulation, independent oracle, planner, adaptive sampling, CLI/SDK/HTTP, recovery, security, packaging | PASS |
| L2 | Actual GPU execution | BLOCKED — no authorized GPU/cuQuantum device/SDK |
| L3 | Actual IBM Quantum execution | BLOCKED — no adapter/live authorization |
| L3 | Actual AWS Braket execution | BLOCKED — no adapter/live authorization |
| L4 | Validated multi-host deployment | BLOCKED — local thread workers only |

L2/L3/L4 are not earned by mocks, local simulations or compile-only checks.

## Evidence

- 182 Rust unit tests and 17 harness self-tests pass; final release profile reran
  formatting, workspace tests, `clippy -D warnings`, Python-feature check, release
  build, 1000-circuit NumPy oracle, CLI E2E, HTTP E2E, two-worker E2E, security
  suite, isolated-wheel SDK test, packaging and status report.
- Independent oracle: max phase-aligned L2 about 5.3e-16 across 1000 circuits,
  including analytic QFT2/inverse-QFT comparisons. Qiskit is not installed and is
  reported blocked separately.
- Assembly/scalar parity is tested for every target position on small random
  states; the x86-64 SSE2 kernel is the only assembly component.
- Process-level security: oversized QASM, deep expressions, huge qubit requests,
  nonfinite angles, include/path traversal, shot/memory caps, job-id injection,
  secret redaction, malformed-input fuzz, HTTP auth/body cap and offline local
  execution.
- Durable lifecycle: transition tests, kill/restart recovery, idempotent result
  commits, stale-attempt fencing, late cost events, ambiguous submit
  reconciliation, cancellation and deadline tests.
- Local two-worker service completed 12 jobs and survived an abrupt restart probe
  without duplicate terminal result commits. In-flight jobs were classified as
  `submission_unknown`; queued records were preserved but are not auto-resumed.

## Scope deviations and honest limits

- The owner's assembly instruction is satisfied by the hand-written numerical
  single-qubit kernel, not by rewriting the CLI, SDK, HTTP, planner or SQLite in
  assembly. A full-assembly rewrite would violate the roadmap's safety/review
  requirements and was not attempted. This is recorded explicitly rather than
  claimed as fully satisfied.
- Workers are bounded in-process threads. The roadmap's text suggests starting
  with processes on loopback; this implementation is local multi-worker but not
  process-per-worker.
- Queued jobs are not automatically resumed after a service restart; this is a
  known local limitation, not silent retry.
- GPU, IBM, Braket, remote TLS worker mode, noise-density adapter, MPS adapter,
  online-bandit planner and QIR ingestion are blocked/deferred as recorded.
- Advisory DB unavailable; no clean-scan claim. Qiskit comparison unavailable.
- Research statuses: adaptive sampling BASELINE_RETAINED, planner BASELINE_RETAINED,
  noise proxy INCONCLUSIVE, online learning DEFERRED, QIR DEFERRED.
- Benchmarks are local, uncalibrated systems measurements; no quantum advantage or
  hardware fidelity is claimed.
