# QRT v2 Completion Status

Generated (UTC): 2026-11-29T15:53:06Z

Derived from `harness/tasks_v2.json`. LIVE_EXEMPT and MANDATORY_ENV_BLOCKED
are not counted as passes. Historical v1 evidence remains in
`harness/tasks_v1.json` and `docs/STATUS.md`.

| Metric | Count |
|---|---:|
| Total v2 tasks | 61 |
| Mandatory | 59 |
| DONE | 23 |
| LIVE_EXEMPT | 2 |
| MANDATORY_ENV_BLOCKED | 0 |
| FAILED | 0 |
| TODO/IN_PROGRESS | 36 |

## Tasks not DONE

- **N02** TODO — CPU dispatch scalar/SSE2/AVX2/FMA with safe fallback
- **N03** TODO — Specialized kernels, cache-aware parallel statevector and fusion
- **N04** TODO — Optimize stabilizer storage/phase/sampling
- **Q11** TODO — Versioned provider bridge protocol and real SDK contracts
- **Q12** TODO — IBM discovery, capabilities and IR->real Qiskit circuit/ISA
- **Q13** TODO — IBM submit/poll/cancel/result/usage/reconciliation via QiskitRuntimeService
- **Q14** TODO — Braket discovery, capabilities, actual circuit/OpenQASM objects
- **Q15** TODO — Braket task create/status/result/cancel with region/ARN/S3 and client token
- **Q16** TODO — Provider conformance/reconciliation/cost policy/registry
- **Q17** TODO — Provider config/extras/CLI/SDK/HTTP integration and credential-free E2E
- **Q18** TODO — User-run live certification harness and onboarding
- **R01** TODO — Durable queue rehydration, restart recovery
- **R02** TODO — Supervised separate OS worker processes
- **R03** TODO — Coordinator leases, heartbeats, fencing epochs, quotas
- **R04** TODO — Remote worker protocol over TLS/mTLS
- **R05** TODO — Independent network worker nodes and typed remote jobs
- **R06** TODO — Worker/network/coordinator fault tolerance
- **R07** TODO — Planner routes CPU/GPU distributed jobs with transfer/location
- **R08** TODO — Deployment package, health/metrics, backup/migration
- **A11** TODO — Verify Hoeffding estimator and add valid fixed/anytime alternatives
- **A12** TODO — Variance-aware adaptive weighted-Pauli allocation
- **A13** TODO — Benchmark adaptive estimators on held-out workloads
- **A14** TODO — Calibrated cost/time/uncertainty model
- **A15** TODO — Pareto/uncertainty-aware planner
- **A16** TODO — Experimental online prediction/contextual bandit with kill switch
- **A17** TODO — Noise-aware routing proxy and calibration-age policy
- **A18** TODO — End-to-end VQE + sweep/QAOA typed workflow DAG
- **A19** TODO — Reproducible research report and preregistered decisions
- **E01** TODO — Unify CLI/SDK/HTTP and feature discovery
- **E02** TODO — Secure multi-user HTTP TLS/auth/ownership/quotas
- **E03** TODO — User docs, compatibility, onboarding, tutorials, migration
- **E04** TODO — Adversarial/fault/fuzz suite and independent security audit
- **E05** TODO — Final benchmarks and scientific certification
- **E06** TODO — Release binaries/extras/wheel/source/launcher/checksums/SBOM
- **E07** TODO — Fresh reviewer pass and fix findings
- **E08** TODO — Final certification and handoff

## Research decisions

