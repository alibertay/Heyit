# Heyit HR1 Certification

Status: **HEYIT_ROUTER_READY_PROVIDER_OFFLINE**

This is a local/credential-free engineering certification candidate. It is not a
public release, physical-WAN certification, live-QPU certification, or blanket
production-security assurance. IBM Quantum and AWS Braket live execution remain
`LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.

## Source and ledgers

- Repository: `https://github.com/alibertay/Heyit`
- Reviewed baseline: `ec05f2446e24fc42cb30ddcbeac3966f14ace12e`
- Authoritative tasks: `harness/tasks_hr1.json` (30 HR tasks) and
  `harness/tasks_v2.json` (59 mandatory v2 tasks + Q19/Q20 live exemptions)
- Generated status: `docs/STATUS_HR1.md`, `docs/STATUS_V2.md`
- Inherited SR contract: missing from the checkout; SR gates are unverified,
  not claimed passed.

## Evidence summary

- HR01-HR25: implementation, router, provider, split/aggregation, adaptive and
  QEA evidence under `artifacts/reports/hr*`.
- HR26 product journeys: `artifacts/reports/hr26_product.json` (20 checks).
- HR27 final science/competitive gate: `artifacts/reports/hr27_final.json`.
  Per owner direction this certification reuses the prior full E05 PASS evidence
  for the expensive whole-suite benchmark and revalidates current-tree component
  evidence (1,000 planner scenarios, 2,000 unitary + 1,000 Clifford + 200
  dynamic oracle, GPU parity, CUDA-Q qpp-cpu/nvidia, adaptive, cache,
  distributed/provider offline). A full rerun remains reproducible through
  `tests/bench/final_benchmarks.py`.
- HR28 security/hygiene: `artifacts/reports/hr28_audit.json`,
  `hr28_boundaries.json`, `hr28_public_scan.json`, SBOM and advisory evidence.
- HR29 review/packaging: `artifacts/reports/hr29_review.json` plus existing
  E06 clean-room evidence (`artifacts/reports/e06_release.json`). The clean-room
  build was time-boxed after a reproducible packaging timeout; no public publish
  occurred.
- CUDA-Q local execution was tested in WSL2 on both `qpp-cpu` and `nvidia`
  targets (fp64), with native counts support parity.

## Verification

- `cargo test --workspace`: pass (see final run evidence).
- Existing v2 and HR harness validators: pass.
- Local GPU: NVIDIA GeForce RTX 4060 Laptop GPU; CPU/GPU f64 parity and
  persistent worker evidence.
- Distributed: loopback TLS/mTLS processes, fencing, restart and split dispatch.
- Providers: real SDK objects over intercepted offline transport; no live
  provider network, credential, paid job or fabricated hardware result.
- Security: no new secrets; historical tracked reports may contain older
  workstation paths and are documented as historical exposure.

## Known limitations

- Only one physical Windows host; no physical multi-host WAN certification.
- Live IBM/Braket QPU certification is exempt and user-run.
- The full E05 benchmark suite was not rerun in this certification phase;
  the owner requested time-boxing. HR27 uses the prior full PASS plus current
  component evidence and labels this explicitly.
- HR29 packaging uses the existing successful E06 clean-room evidence; a later
  full packaging rebuild must be rerun before public distribution.
- Adaptive anytime intervals remain conservative; online promotion is
  `INCONCLUSIVE`; production default remains deterministic BALANCED/SINGLE.
- Windows MSVC lacks ASAN/UBSAN/libFuzzer/Miri; bounded fuzzing and static checks
  are disclosed instead.
