# Provider Bridge Protocol and Adapter Contract

Status: Q11–Q18 implemented and offline-verified. IBM/Braket live accounts were
not contacted. Q19/Q20 remain `NOT_RUN_NO_AUTHORIZATION`.

## 1. Isolation boundary

The Rust runtime never speaks a provider API directly. It invokes a versioned
Python bridge at `python/qrt_providers/bridge.py` (packaged as
`qrt_providers`). The bridge is stdlib-only at import time; the pinned IBM and
Braket SDKs are imported lazily by commands that need them.

- Requests and replies are single JSON documents over stdin/stdout.
- `protocol_version` is `1`; unknown versions are rejected.
- Every field is validated. Unknown keys, wrong types, oversized strings,
  non-finite numbers, unknown enums, duplicate measurement mappings and unsafe
  paths are rejected before an adapter runs.
- Error objects are typed (`code`, `message`, `retryable`, `details`) and
  bounded. Credential values are never accepted as fields, logged or returned.
- Credential references use `env:NAME` only. `providers.json` stores names,
  never values. The bridge reports presence as a boolean only.
- No command reads credentials, authenticates or opens a network connection
  except an explicitly armed live command. Offline discovery/planning/execution
  use local fixtures plus the official SDK compiler/local simulators.

Commands: `doctor`, `capabilities`, `plan`, `run-offline`, `submit`,
`reconcile`.

## 2. Configuration (`providers.json`, schema version 1)

Path selection: `--config`, `QRT_PROVIDERS_CONFIG`, then
`.qrt/providers.json`. A missing explicit configuration is a typed
`NOT_CONFIGURED` failure. Relative fixture paths are resolved relative to the
configuration file.

```json
{
  "schema_version": 1,
  "allow_live_qpu": false,
  "providers": [
    {
      "id": "ibm-quantum",
      "enabled": false,
      "credential_ref": "env:QRT_IBM_TOKEN",
      "offline_fixture": "../fixtures/ibm_target_5q.json"
    },
    {
      "id": "aws-braket",
      "enabled": false,
      "credential_ref": "env:QRT_AWS_PROFILE",
      "region": "us-east-1",
      "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
      "s3_bucket": "existing-user-bucket",
      "s3_prefix": "approved/prefix",
      "offline_fixture": "../fixtures/braket_qpu_device.json",
      "live": false
    }
  ]
}
```

Rules:

- Unknown fields (including `token`, `secret`, `password`, `api_key`) are
  rejected by serde.
- `live: true` requires a credential reference, `allow_live_qpu: true`, and for
  Braket an explicit region, device ARN, existing bucket and safe prefix.
- No bucket is created, no default account/profile is discovered, and no
  cross-account fallback exists.
- Defaults are disabled and zero-cost. `doctor` never authenticates.

`doctor` states: `SDK_MISSING`, `NOT_CONFIGURED`, `CONFIGURED_NOT_VERIFIED`,
`OFFLINE_CONTRACT_VERIFIED`, `AUTHORIZATION_REQUIRED` (reported as a flag with
the offline state), `AUTHENTICATION_FAILED` (live only), `LIVE_VERIFIED` (never
claimed without owner evidence).

## 3. IBM adapter (Q12/Q13)

- Discovery builds a real `qiskit.transpiler.Target` with
  `Target.from_configuration`, adds real `Measure`/`Reset` instructions, and
  probes each QRT gate with real `qiskit.transpile` calls.
- IR→circuit uses `qiskit.qasm3.loads`; widths, classical registers, clbit
  mapping, parameter binding and gate order are checked against the canonical
  request. Unbound parameters, reset, conditionals and mid-circuit measurement
  are rejected.
- ISA transpilation calls `qiskit.transpile(..., target=...)` and verifies that
  every output operation is in the target ISA, the clbit width is unchanged,
  the layout is a permutation without ancillas, and every measurement maps back
  to the exact source qubit/clbit through the final layout.
- Offline execution uses `qiskit_aer.AerSimulator` and is labelled
  `offline_fixture_simulation_not_hardware`.
- Live submission reaches `QiskitRuntimeService` and `SamplerV2.run` through an
  injectable narrow boundary. Tests intercept the genuine SDK symbols with
  fakes; production code imports the real classes.
- Job statuses map conservatively; unknown statuses are `UNKNOWN`. Usage is
  `UNKNOWN` when the SDK cannot report it. Ambiguous submissions become
  `submission_unknown` and are never retried. IBM is not assumed to provide a
  general client idempotency token.

## 4. AWS Braket adapter (Q14/Q15)

- Device fixtures provide sanitized device properties; QPU and remote-simulator
  kinds are distinguished and never merged.
- Circuits are constructed with the real `braket.circuits.Circuit` API and
  verified instruction-by-instruction. OpenQASM programs use the real
  `braket.ir.openqasm.Program` object and Braket dialect lowering
  (`cnot`, `cphaseshift`, `si`, `ti`; identity is dropped).
- Counts are normalized from the measured-qubit order into QRT clbit order
  (`char_at_len_minus_1_minus_k_is_clbit_k`) and sorted.
- Local parity uses `braket.devices.LocalSimulator`. No hardware submission is
  simulated.
- Live task creation uses `AwsSession.create_quantum_task` (the official
  lower-level client path) with an explicit `clientToken`. The pinned
  `AwsQuantumTask.create` wrapper does **not** set a token, so QRT computes a
  deterministic token from the attempt id and request fingerprint and persists
  it *before* submission.
- Safe throttling retries reuse the same token. Ambiguous transport failures
  (connection/timeout/lost ack) return `submission_unknown`, persist that state
  and never resubmit or mint a new token.
- Status/result/cancel use the actual `AwsQuantumTask` metadata path and the
  actual Braket `GateModelQuantumTaskResult` parser. S3 reads use the configured
  client and are restricted to the approved bucket/prefix; result size and
  JSON schema are bounded. There is no bucket creation, listing, arbitrary URL
  read or attacker-chosen location support.

## 5. Conformance, lifecycle, cost and faults (Q16)

The provider-independent runner covers:

- legal/illegal job transitions and terminal handling;
- `lost_ack`, `late_result`, malformed result, throttling, authentication and
  timeout injection;
- explicit cancellation confirmation vs request-only states;
- hardware-only no-simulation guard (a failed hardware path never falls back);
- cost decisions `KNOWN`, `UNKNOWN`, `STALE`, `EXCEEDED`; unknown is never
  zero, reservation is zero when no hard bound exists, stale quotes fail
  closed, and estimated/reserved/reported/billed amounts remain distinct;
- deterministic output ordering and shot sums.

## 6. CLI / SDK / HTTP (Q17)

```
qrt provider doctor [--provider ID] [--config PATH]
qrt provider plan <qasm> --provider ID --config PATH [--offline-fixture PATH] [--shots N]
qrt provider run-offline <qasm> --provider ID --config PATH [--offline-fixture PATH] [--shots N]
qrt provider submit <qasm> --provider ID --config PATH [--authz PATH] [--arm-live]
```

`submit` is a dry run unless `--arm-live` and a valid authorization document are
present. HTTP: `GET /v1/providers`, `GET /v1/providers/{id}`,
`POST /v1/providers/plan`, `POST /v1/providers/run-offline`. There is no HTTP
submit endpoint. Python SDK: `Runtime.provider_doctor`, `provider_plan`,
`provider_run_offline`.

All paths are credential-free by default and return typed errors. Missing
configuration is `backend_unavailable` with
`details.provider_code = NOT_CONFIGURED`.

## 7. Live gates (owner-run only)

A live task additionally requires all of:

1. explicit owner authorization document (`allow_live`, owner, expiry);
2. credentials supplied out-of-band through the referenced environment variable;
3. a positive hard cost ceiling and a known, fresh upper estimate;
4. allowlisted device/account/region and, for Braket, an existing approved S3
   destination;
5. the user-run certification harness, never the release test profile.

The harness (`python -m qrt_providers.live_certification`) separates
`offline` (default), `discovery` and `submit` phases. Live phases require
`--arm-live`; evidence files record gates and safety flags but no secret values.
Actual IBM/Braket live runs are Q19/Q20 and remain `NOT_RUN_NO_AUTHORIZATION`.

## 8. Fixtures and tests

Fixtures: `tests/providers/fixtures/` (sanitized IBM target and Braket
QPU/simulator properties; no accounts, buckets, prices or receipts).

Tests: `tests/providers/provider_offline_tests.py`,
`tests/providers/provider_egress_trap.py`, `scripts/package_providers.py`.
Evidence: `artifacts/reports/providers_*.json`. No test makes an external
provider request or reads a real credential.
