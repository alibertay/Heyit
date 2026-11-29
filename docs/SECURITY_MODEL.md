# Security Model

## Assets

- Correctness and provenance of results.
- Control over external spending and job submission.
- User input and stored job data.
- Credential references (not stored in this repository).
- Availability of the local host and deterministic evidence.

## Trust boundaries

| Boundary | Threat | Controls |
|---|---|---|
| Untrusted QASM/IR/JSON | malformed grammar, deep expressions, oversized files, overflow indices, unsupported constructs | Lexer/parser spans, size/qubit/instruction/shots/depth caps, checked arithmetic, no arbitrary includes/code evaluation |
| Local HTTP client | oversized bodies, invalid JSON, job-id injection, unauthorized access | 1 MiB body cap, 16 KiB header cap, strict serde, job-id validation, loopback-only binding, optional bearer token |
| Job worker/service | crash, duplicate/late result, stale attempt, ambiguous submit | Durable events, attempt fencing, terminal-state monotonicity, unknown-submission state, reconciliation, no blind external retry |
| Provider/GPU bridge (future) | credential leakage, unexpected bill, fake receipts | credential references only, dry-run default, explicit live flag/authorization, isolated feature flags, fail closed when SDK/device absent |
| Filesystem | traversal, secret/config leakage, huge logs | safe job IDs, parameterized SQLite queries, no env dumps, redacted harness logs, restrictive local store permissions on Unix |

## Defaults and invariants

- Mode defaults to local simulation with a zero external-spend cap.
- Hardware mode never silently routes to a simulator. The planner returns a
  typed rejection if no eligible hardware backend exists.
- Mock results carry an explicit mock label and require an allowlist.
- Missing provider cost is unknown, never zero. A hard budget requires a known
  cost; ambiguous external submit is not retried automatically.
- Result provenance records the actual backend, mode, seed, hashes, shots and
  termination reason. Adaptive intervals cover sampling variation under declared
  assumptions, not distance to ideal hardware output.
- Cancellation and timeout are distinct from success; local worker deadlines are
  enforced with a watchdog and cooperative cancellation checks.
- No secrets appear in doctor output, fixtures, logs or reports. Credential
  discovery/use is not implemented for live providers.
- The runtime does not spawn shell/Python subprocesses from QASM or HTTP.
  Workflows use a closed Rust host-task enum.

## Known gaps

- Loopback HTTP is not a multi-tenant authorization boundary. Other local OS
  users are outside the current threat model.
- TLS/remote worker deployment is not implemented; non-loopback binding is
  refused.
- The dependency advisory database was unavailable during the final local run;
  this is disclosed rather than claiming a clean scan.
- SQLite file permissions are restricted on Unix; on Windows the default user
  profile ACL applies, and further OS hardening is deployment-specific.
