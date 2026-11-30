# Distributed execution report (R01-R08)

Status: **implemented and locally verified** for the loopback two-process
topology. The harness v2 ledger was not edited because `harness/tasks_v2.json`
is outside this workstream's ownership; evidence is recorded under
`artifacts/reports/distributed_*.json`.

## Implementation

New workspace crate `crates/qrt-distributed` plus the `qrtd` binary:

- `store.rs`: durable coordinator ledger in SQLite/WAL. Atomic transactions,
  schema-version gate, `quick_check` on open, per-payload and per-result SHA-256,
  deterministic job id/fingerprint, idempotent submission, bounded attempts,
  queue/memory quotas, event history, atomic `VACUUM INTO` backup and verified
  offline restore.
- `protocol.rs`: versioned length-prefixed JSON with a hard frame bound,
  adjacent type/data envelope, hello nonce replay cache, bounded IDs, structured
  protocol errors.
- `tls.rs`: Rustls TLS 1.2/1.3 with mandatory client certificates, explicit
  pinned-fingerprint allowlists, revocation policy, post-handshake role/node
  binding, server fingerprint pinning, key-permission checks on Unix, and no
  plaintext fallback. Non-loopback binding/connecting is refused by default.
- `coordinator.rs`: separate process coordinator, worker sessions, durable
  leases, heartbeats, monotonically increasing fencing epochs, restart
  rehydration, fair capability-aware dispatch, CPU/GPU placement constraints,
  cancellation fan-out, health/readiness/metrics endpoints and redacted logs.
- `worker.rs`: separate OS-process worker with its own state directory and
  registry. Advertises only actual registry availability, including a real CUDA
  backend only when the CuPy bridge is usable. Executes explicitly assigned
  replay-safe simulator jobs with the assigned backend pinned; refuses silent
  fallback.
- `supervisor.rs`: spawns worker processes, monitors exits, restarts with bounded
  exponential backoff, writes redacted status/logs and terminates children on
  shutdown.
- `placement.rs`: hard filtering before scoring using the shared engine
  `check_support` and `CostModel`; node allowlists, backend pinning, transfer
  bounds, `require_gpu` with typed failure when no real GPU backend is
  advertised, deterministic tie-breaks and fair-dispatch sequencing.

## Task status

| ID | Status | Evidence |
|---|---|---|
| R01 durable queue/recovery | PASS (loopback/local) | `cargo test -p qrt-distributed --test durability`; kill-point reopen tests; coordinator restart test |
| R02 separate OS workers/supervisor | PASS | topology test asserts two distinct worker PIDs; worker kill + supervisor restart; no shared memory |
| R03 leases/heartbeats/fencing/quotas | PASS | lease expiry, late result fencing, duplicate result idempotency, reservation/queue quota tests, coordinator epoch restart |
| R04 TLS/mTLS/security | PASS | Rust TLS tests plus independent Python client; plaintext, rogue CA cert, expired cert, revoked fingerprint, wrong server pin, role/node mismatch all rejected |
| R05 two independent nodes | PASS (loopback) | two worker processes with independent state dirs over real TLS sockets; Python and Rust clients submit across nodes; results verified against local reference |
| R06 fault tolerance | PASS | worker kill, coordinator kill/restart, lease expiry/late result, duplicate delivery, cancellation, partial write/corruption detection |
| R07 distributed CPU/GPU routing | PASS (actual local GPU) | GPU worker executed `local-gpu-statevector`; CPU/GPU f64 phase-aligned L2 = 8.3e-17; CPU-only topology rejects GPU placement typed |
| R08 deployment/health/backup | PASS (local) | `/healthz`, `/readyz`, `/metrics`; backup/verify/restore roundtrip preserving terminal results; docs/scripts |

## Reproduction commands

```powershell
cargo fmt --all -- --check
cargo clippy -p qrt-distributed --all-targets -- -D warnings
cargo test -p qrt-distributed
python tests/distributed/tls_topology.py
python tests/distributed/fault_injection.py
python tests/distributed/acceptance.py
```

`fault_injection.py` repeats the late-result, duplicate-delivery, worker-kill,
coordinator-restart and cancellation scenarios multiple times to expose races.
`tls_topology.py` uses an independent Python TLS client, not the Rust client
library, and performs a backup/restore roundtrip.

## Evidence

- `artifacts/reports/distributed_tls_topology.json`: independent Python mTLS
  client, two worker PIDs, idempotent submit, worker kill/restart, health and
  metrics, certificate refusals, log redaction, backup/restore.
- `artifacts/reports/distributed_fault_injection.json`: repeated durability,
  late-result fencing, duplicate result, worker kill and coordinator restart
  runs with commands, exit codes and timings.
- `artifacts/reports/distributed_gpu_routing.json`: real local GPU availability,
  GPU node selection and CPU/GPU f64 parity (phase-aligned L2).
- `artifacts/reports/distributed_acceptance.json`: format, clippy and crate test
  acceptance run.
- Harness runs (append-only evidence): `artifacts/runs/20261130T065703Z-verify-distributed-1ee96e5c`
  (distributed profile PASS) and
  `artifacts/runs/20261130T065710Z-verify-fault-injection-1c6de529`
  (fault-injection profile PASS).

## Security properties verified

- No plaintext worker/control channel exists; a raw TCP client receives no
  protocol response.
- Rustls validates chain, validity window and client certificate EKU; the
  application additionally requires an exact pinned leaf fingerprint.
- Revoking a configured fingerprint rejects the connection; role and node id
  must match the certificate-bound trust entry.
- Hello nonces are single-use within a bounded cache window.
- Stale results and failures are rejected by attempt id, node id, fencing epoch
  and lease state; a terminal result cannot be overwritten or duplicated.
- Logs/metrics contain ids, PIDs, counters and error codes only. Tests assert
  private key/certificate PEM material is absent.

## Limitations

- Topology is two independent worker OS processes on **loopback** with separate
  state and real TLS sockets. Physical multi-host WAN deployment, Linux
  namespaces/containers/VMs and public deployment were not tested or claimed.
- Non-loopback addresses require `QRTD_ALLOW_NON_LOOPBACK=1` and are outside the
  verified release topology.
- GPU verification ran on the actual local RTX 4060/CuPy bridge available in
  this environment. On a host without the CuPy/CUDA bridge, GPU placement fails
  typed; tests skip the positive GPU path.
- Distributed dispatch accepts only replay-safe local simulator backends.
  Hardware/provider backends are rejected at node registration; there is no
  external submission recovery path in this topology.
- In-flight worker results after a coordinator restart are deliberately fenced;
  replay-safe local jobs are re-executed within the bounded attempt budget.
- Health endpoints are read-only loopback HTTP diagnostics; all job/control
  traffic is TLS/mTLS. Backup/restore is offline only.
- On Unix, private key files must not be group/world readable. On Windows the
  loader relies on filesystem ACLs; it does not reimplement Windows ACL checks.
- A force-killed supervisor cannot clean up its worker children; operators
  should stop the supervisor gracefully or reap worker PIDs from health.
- Result frames are bounded by `max_frame_bytes`; very large state vectors that
  exceed the configured bound fail typed rather than being streamed.
- Coordinator schema version 1 has a strict version gate but no rolling upgrade
  or multi-version migration path; backup/restore between identical schemas is
  supported and tested.
- One full-workspace run in this environment hung in an existing qrt-engine
  Python-bridge test under heavy parallel load; the isolated qrt-engine suite
  and a subsequent full-workspace run passed. Distributed suites themselves
  passed repeatedly and under the harness profiles.
