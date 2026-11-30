# Provider Integration Report (Q11–Q18, offline)

Date: 2026-11-29 (agent run). No live provider account, credential, network
request, bucket, task or charge was used. IBM and Braket physical-QPU
certification remains `NOT_RUN_NO_AUTHORIZATION` (Q19/Q20, LIVE_EXEMPT).

## Implemented

- **Q11**: versioned `qrt_providers` bridge (`protocol_version = 1`), strict
  schema validation in both directions, typed error codes, env-name-only
  credential references, redaction, bounded messages, no-network imports,
  pinned-SDK symbol/signature checks, hostile-reply and credential-isolation
  tests.
- **Q12**: IBM discovery from sanitized local target fixtures using real
  `Target.from_configuration`; QRT gate capability probing with real
  `qiskit.transpile`; QASM→real `QuantumCircuit`; exact qubit/clbit/parameter
  mapping; ISA verification including final layout, routing permutation,
  measurement mapping and unsupported-feature rejection.
- **Q13**: real `QiskitRuntimeService`/`SamplerV2` production boundary (patched
  in tests), injectable fake boundary, actual `PrimitiveResult`/`BitArray`
  normalization, status/cancel/result/usage mapping, lost-ack/timeout
  classification, durable attempt refusal on resubmission.
- **Q14**: Braket discovery from sanitized device properties; real
  `braket.circuits.Circuit` and `braket.ir.openqasm.Program`; QPU vs remote-
  simulator distinction; local-simulator parity; normalized output ordering;
  unsupported-gate rejection; no bucket creation.
- **Q15**: `AwsSession.create_quantum_task` with explicit deterministic
  `clientToken`; botocore Stubber request-shape tests; actual `AwsQuantumTask`
  metadata/cancel path; actual Braket task-result parser; S3 destination and
  prefix validation; same-token throttling retry; ambiguous connection failure
  → `submission_unknown`, zero retries, token unchanged.
- **Q16**: provider-independent state machine, fault matrix, cost policy
  (`KNOWN`/`UNKNOWN`/`STALE`/`EXCEEDED`), hardware-only no-simulation guard,
  configured registry (`provider-ibm-quantum` / `provider-aws-braket`) that is
  only registered with an offline fixture, and generic execution refusal.
- **Q17**: `qrt provider doctor|plan|run-offline|submit` (dry-run default),
  HTTP status/plan/offline-run endpoints, PyO3 SDK provider methods, wheel and
  zip packaging, CLI/HTTP/SDK credential-free tests, no-auth/no-network default.
- **Q18**: user-run live certification harness with separate `offline`,
  read-only `discovery` and armed `submit` phases, `--arm-live`, authorization/
  expiry/cost/device/credential gates, evidence schema, and runbook
  `docs/PROVIDERS_ONBOARDING.md`.

## Evidence

- `artifacts/reports/providers_offline_tests.json` — full offline suite.
- `artifacts/reports/providers_egress_trap.json` — network-denied subprocess.
- `artifacts/reports/providers_packaging.json` — bridge zip + checksums + wheel
  bridge presence.
- `artifacts/reports/providers_sdk.json` — isolated wheel SDK/provider checks.
- `artifacts/reports/providers_live_certification_ibm-quantum.json` and
  `providers_live_certification_aws-braket.json` — offline harness dry runs.
- `artifacts/reports/providers_live_refusal_ibm-quantum.json` — default live
  refusal evidence.
- `artifacts/reports/providers_{protocol,ibm,braket,conformance,integration,
  live_harness}.json` — per-task evidence summaries.
- Rust provider unit tests run under `cargo test --workspace`.
- `harness/config_v2.json` profiles `provider-contract` and
  `provider-packaging` execute the Python suites.

## Verified facts

- Installed pinned versions: Qiskit 2.6.2, Aer 0.18.4, qiskit-ibm-runtime
  0.52.1, amazon-braket-sdk 1.128.2, amazon-braket-default-simulator 1.43.2,
  boto3/botocore 1.44.13.
- `AwsSession.create_quantum_task` in the pinned SDK does not set
  `clientToken`; the botocore `CreateQuantumTask` model does expose it. QRT
  therefore supplies and persists its own explicit token.
- IBM target fixtures exercise a 5-qubit line with `sx`-based ISA transpilation,
  non-adjacent `cx` routing, multi-register measurement mapping and parameter
  binding.
- Braket fixtures exercise real circuit construction, local simulation and
  output-order normalization including reversed clbit mappings.

## Honest gaps / not run

- `IBM_LIVE_NOT_RUN_NO_AUTHORIZATION`, `BRAKET_LIVE_NOT_RUN_NO_AUTHORIZATION`:
  no account authentication, device discovery, physical-QPU submission,
  cancellation, usage/billing reconciliation or live evidence was attempted by
  the agent run.
- No real provider price was invented. All fixture prices are `null` with
  source `offline_fixture_no_price_no_charge`; the planner reports `UNKNOWN`
  and refuses live spend.
- Fresh network installation of the SDKs was not executed (no-network rule).
  Pinned SDKs are the installed U04 tool environment; packaging verifies an
  isolated bridge zip with both system and tools interpreters, and the wheel in
  a fresh venv.
- EstimatorV2 is not implemented (counts only), as allowed by the contract.
- Hardware queue/calibration metadata in fixtures is explicitly synthetic
  offline metadata, not vendor calibration.
- No provider result is claimed to be hardware; offline execution provenance is
  `ideal_simulation` with `provider-<id>-offline` and notes that it is not a
  hardware measurement or charge.
