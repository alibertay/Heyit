# QRT v2 Handoff Checkpoint

Status: **INCOMPLETE_HOST_LIMIT** — this agent session ended before all feasible v2
mandatory tasks could be finished. This is a checkpoint, not a release.

- v2 ledger: 61 tasks; 23 DONE, 36 TODO, 2 LIVE_EXEMPT (Q19/Q20).
- Historical v1 mandatory-local release and artifacts remain preserved.
- The new roadmap copy is `docs/ROADMAP_V2.md`; v2 status is
  `docs/STATUS_V2.md` / `artifacts/reports/status_v2.json`.

## Verified in this continuation

- U01–U06: independent audit, v2 harness/ledger/crosswalk, toolchain/SDK install
  and locks, NumPy+Qiskit+Stim+Aer oracle (2000 unitary + 1000 Clifford + 200
  dynamic), baseline checks.
- F01–F05: controlled-phase gate, QFT/inverse n=1..8 against independent DFT,
  bounded static loops, parameterized custom-gate expansion, compiler fusion/CP
  decomposition, real PyQIR `.ll`/`.bc` ingestion with strict rejection, format
  compatibility.
- N01/N05–N09: competitive baseline, resource cap tests, real Aer noise/MPS
  backends and integration, advanced benchmarks.
- G11–G16: actual RTX 4060 CUDA probe, real CuPy GPU state-vector backend,
  CPU/GPU f64 parity (~5e-16), dynamic/cap refusals, GPU benchmark and docs.

Evidence locations: `artifacts/reports/{audit,toolchain_v2,oracle_v2,qir_tests,
f01_qft,f05_compat,advanced_sim,advanced_e2e,gpu_probe,gpu_parity}.json`,
`artifacts/benchmarks/{raw,summary}/*_v2.json`, and `harness/tasks_v2.json`.

## Remaining mandatory work (dependency order)

1. N02: runtime scalar/SSE2/AVX2/FMA dispatch and parity tests.
2. N03: specialized/parallel statevector kernels and measured thresholds.
3. N04: optimized stabilizer storage/phase updates and 500/1000q benchmark.
4. Q11–Q18: real IBM/Braket SDK adapters, offline intercepted transport,
   lifecycle/reconciliation, config/CLI/SDK/HTTP integration, user-run live harness.
   Q19/Q20 remain LIVE_EXEMPT.
5. R01: durable queue rehydration and resume. R02: separate OS worker processes.
   R03–R06: leases/heartbeats/fault tolerance. R04–R05: TLS/mTLS independent nodes.
   R07–R08: distributed CPU/GPU routing and deployment/backup.
6. A11–A19: variance-aware adaptive controller, held-out evaluation, calibrated
   cost model, Pareto planner, runnable online strategy, noise proxy, VQE/sweep DAG,
   final research synthesis.
7. E01–E08: unified CLI/SDK/HTTP, secure multi-user TLS service, docs/onboarding,
   adversarial/security audit, final benchmarks, packaging, fresh review,
   final certification (release-v1 gate).

## Exact next actions

```bash
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py next
cargo test --workspace
python harness/run.py verify --profile release-v1   # currently fails: mandatory v2 ledger incomplete
```

Next eligible implementation task is `N02` in the v2 ledger. Do not mark
`release-v1` ready; Q19/Q20 are the only allowed live exemptions, and provider
adapters/live authorization still require user-run certification.

## Known limitations of completed portion

- GPU bridge cancellation mid-kernel, VRAM ceiling/OOM, f32 and multi-GPU are not
  verified; dynamic circuits are rejected. N02–N04 optimizations remain TODO.
- QIR subset is intentionally static/single-block; dynamic allocation/control flow
  rejected.
- Advanced noise/MPS methods require explicit selection and approximation opt-in;
  auto planning does not silently choose them.
- No provider adapter is implemented yet; no credential was read or used.

## E01-E04 implementation update (2026-11-30 continuation)

E01-E04 acceptance work was implemented without editing the v2 ledger/status/plan
files. Evidence paths:

- E01: `artifacts/reports/e01_api_parity.json`, `e01_sdk.json`,
  `e01_feature_matrix.json` (CLI/SDK/HTTP parity, features/version schemas,
  policy files, plan explanations, GIL-release concurrency, durable jobs,
  QIR/GPU/noise/MPS/offline-provider references).
- E02: `artifacts/reports/e02_http_multiuser.json` (TLS, bearer auth with
  SHA-256 digests, tenant ownership, quotas, rotation, replay, worker role,
  fail-closed non-loopback, log redaction).
- E03: `artifacts/reports/e03_docs_check.json` (quickstart/commands/tutorials/
  SDK/HTTP/migration/limitations docs; marked commands run; stubs mypy-checked).
- E04: `artifacts/reports/e04_security_audit.json`, `e04_fuzz.json`,
  `e04_dependency_advisories.json`, `e04_sbom.json`, `sbom.cdx.json` plus
  `docs/reports/SECURITY_AUDIT_V2.md`. No open high/critical findings; medium/low
  dependency limitations are listed there.

The v2 ledger still requires the dependency rows (for example Q17/R08/A18) to be
recorded DONE by their owners before E01 can be a ledger DONE. This update does
not change `docs/STATUS_V2.md`, `harness/tasks_v2.json`, or any plan file.
