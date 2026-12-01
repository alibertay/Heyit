# Product Limitations

This page lists limitations that remain true for the current tree. Release state
is owned by `docs/STATUS_HR2.md`, `docs/reports/HR2_CERTIFICATION.md` and
`docs/HANDOFF_HR2.md`; inherited v2/HR1 status remains historical. This page does
not promote a live-provider or public-distribution release.

## Quantum and provider scope

- No live IBM Quantum or AWS Braket submission, billing or physical-QPU result is
  claimed. Provider work is offline-verified only; Q19/Q20 remain live exemptions.
  Live certification requires a human owner with credentials and an authorization
  document, as described in [`PROVIDERS_ONBOARDING.md`](PROVIDERS_ONBOARDING.md).
- Hardware mode never silently falls back to a simulator. Missing hardware,
  providers, cost quotes or authorization fail closed with typed errors.
- QIR support is a documented static Base-style subset. Dynamic allocation/control
  flow, unknown intrinsics and arbitrary LLVM are rejected; LLVM is never JITed.
- The QASM subset is deliberately bounded. Unsupported syntax fails with a span
  diagnostic rather than being approximated.
- GPU results are only meaningful on a host with the verified CUDA bridge. The
  default build and all docs examples run without a GPU.

## HTTP and multi-user mode

- The loopback single-user service is not an OS multi-user boundary. Other local
  processes/users are outside that mode's threat model; use the TLS multi-user
  mode with separate tokens and state directories for that boundary.
- Multi-user auth uses opaque bearer tokens plus nonce/timestamp replay
  protection. It does not implement request-signing HMAC or OAuth/OIDC; TLS is
  mandatory and token rotation is config-file based.
- The tenant ownership sidecar is append-only and bounded. It must live on the
  same durable storage as the job store. There is no distributed tenant database.
- `--allow-remote` with TLS/auth is implemented and tested for fail-closed
  configuration, but this repository does not claim a public-internet deployment,
  load balancer, WAF or DDoS certification.
- The service is single-process. It is not a multi-host coordinator; see the
  separate distributed documentation for that topology.

## Security tooling and advisories

- Windows stable Rust 1.85 does not provide ASAN/UBSAN, libFuzzer/cargo-fuzz or
  Miri here. E04 uses bounded deterministic fuzzing, differential tests, clippy,
  clippy `-D warnings`, and manual unsafe review instead. This is weaker than a
  sanitizer run and is disclosed in `docs/reports/SECURITY_AUDIT_V2.md`.
- `time 0.3.39` has a moderate stack-exhaustion advisory fixed in a release that
  requires Rust 1.88; the pinned toolchain is 1.85. The crate is used for
  development PKI date construction, not untrusted time parsing.
- The bundled SQLite advisory CVE-2026-119375 (local vector) is tracked. QRT uses
  fixed internal SQL with bound parameters and does not accept user SQL.
  `rustls-pemfile 1.0.4` is unmaintained but has no known vulnerability in this
  operator-supplied PEM use.
- SBOM license metadata is unknown for Python tool packages pinned in
  `requirements-tools.lock`; the SBOM records "unknown" rather than guessing.

## Scientific, learning and benchmark scope

- Benchmarks are local measurements on the recorded host. They are not a claim of
  quantum advantage, vendor parity or calibrated provider cost.
- The HR234 benchmark is a bounded curated current-tree suite: 1,000 seeded
  planner cases, seven-mode E2E, CPU/GPU/Aer, TLS and intercepted provider
  transport. It is explicitly not a single rerun of the full inherited E05
  suite; that limitation is recorded in `artifacts/reports/hr2_benchmark.json`.
- Adaptive/shot-allocation and planner alternatives are research features with
  explicit provenance and negative-result reporting; they are not silently
  promoted to defaults.
- HR233 local learning is disabled by default and shadow-first. Promotion is
  family/time-split and drift/OOD gated; a weak or inconclusive model retains the
  deterministic baseline. No paid exploration, provider training or QPU
  advantage is claimed.
- The HR235 coverage families are bounded Monte Carlo (2,000 replications each)
  with Wilson intervals; they are empirical evidence, not a universal
  finite-sample guarantee.
- Local simulation fees are zero accounting; electricity, hardware depreciation
  and operator time are excluded.
- CUDA-Q execution uses the opt-in WSL2/Linux simulator bridge (`qpp-cpu` and
  `nvidia`). It is local simulation, not a QPU, provider queue, price or
  hardware-fidelity claim. Without the bridge the path fails closed.
