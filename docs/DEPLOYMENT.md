# QRT distributed deployment

This document describes the reproducible **loopback two-node** deployment used
by QRT v2. It is not a physical multi-host WAN deployment and QRT does not
claim certification for one.

Topology verified by `tests/distributed/tls_topology.py`:

```
Python or Rust client
        │  TLS 1.2/1.3 + client certificate
        ▼
coordinator process ── durable SQLite queue (separate state directory)
        │  mTLS, length-prefixed versioned JSON
        ├── worker-0 OS process (own state directory; CPU or real CUDA backend)
        └── worker-1 OS process (own state directory; CPU or real CUDA backend)
```

The coordinator and workers never share memory or a queue database. Each worker
advertises its own backend capability snapshot, including a GPU backend only
when the real CuPy/CUDA bridge is available.

## 1. Build and generate development certificates

```powershell
cargo build -p qrt-distributed
target\debug\qrtd.exe certgen --out .\qrtd-dev-pki --workers 2
```

`certgen` writes:

- `ca.pem` / `ca.key`
- `coordinator.pem` / `coordinator.key` (server certificate, SAN 127.0.0.1 and localhost)
- `worker-0.pem`, `worker-1.pem` and matching keys (mTLS client certificates)
- `client.pem` / `client.key` (control client)
- `expired-worker.pem` and `rogue-worker.pem` (negative tests only)
- `trust.json` (allowed client fingerprints, server fingerprint, revocation list)
- `trust-revoked.json` (test policy with worker-0 revoked)
- `fingerprints.json` (public summary; no private keys)

Never commit generated keys. Production operators should generate material in
their own PKI and write the same trust-file schema. The server verifies the CA
chain and validity window with Rustls, then requires the leaf certificate
fingerprint to be present in the explicit allowlist.

## 2. Start the coordinator

```powershell
target\debug\qrtd.exe coordinator `
  --bind 127.0.0.1:9000 `
  --state-dir C:\qrtd\coordinator `
  --cert .\qrtd-dev-pki\coordinator.pem `
  --key .\qrtd-dev-pki\coordinator.key `
  --ca .\qrtd-dev-pki\ca.pem `
  --trust .\qrtd-dev-pki\trust.json `
  --health-bind 127.0.0.1:9100 `
  --lease-ttl-ms 2000 `
  --heartbeat-ms 250 `
  --max-attempts 3 `
  --log-file C:\qrtd\coordinator\coordinator.log
```

Defaults are loopback-only. Binding a non-loopback address requires the explicit
`QRTD_ALLOW_NON_LOOPBACK=1` environment setting and is outside the verified
topology. There is no plaintext control channel.

Equivalent JSON configuration (the CLI accepts `--config`):

```json
{
  "bind": "127.0.0.1:9000",
  "health_bind": "127.0.0.1:9100",
  "port_file": null,
  "health_port_file": null,
  "state_dir": "C:/qrtd/coordinator",
  "tls": {
    "ca": "C:/qrtd/pki/ca.pem",
    "cert": "C:/qrtd/pki/coordinator.pem",
    "key": "C:/qrtd/pki/coordinator.key"
  },
  "trust_file": "C:/qrtd/pki/trust.json",
  "lease_ttl_ms": 2000,
  "heartbeat_ms": 250,
  "node_offline_ms": 6000,
  "dispatch_interval_ms": 25,
  "placement_timeout_ms": 60000,
  "max_attempts": 3,
  "max_queue": 1024,
  "max_reserved_memory_bytes": 4294967296,
  "max_payload_bytes": 4194304,
  "max_frame_bytes": 16777216,
  "node_concurrency": 1,
  "log_file": "C:/qrtd/coordinator/coordinator.log"
}
```

## 3. Start workers (supervised)

For two CPU workers:

```powershell
target\debug\qrtd.exe supervisor `
  --coordinator 127.0.0.1:9000 `
  --pki-dir .\qrtd-dev-pki `
  --server-fingerprint <fingerprint from fingerprints.json> `
  --workers 2 `
  --node-prefix worker `
  --cpu-only `
  --state-root C:\qrtd\workers `
  --restart-backoff-ms 100 `
  --max-restart-backoff-ms 5000
```

The supervisor spawns separate OS processes, tracks their PIDs, restarts exited
workers with bounded exponential backoff, and writes redacted status/log files
under `--state-root`. `--require-gpu` makes worker startup fail typed when no
real CUDA backend is available; it never falls back to CPU.

A single worker can also be launched directly with `qrtd worker` using one
worker certificate/key. It reconnects to the coordinator with bounded backoff.

Worker JSON configuration (`qrtd worker --config worker.json`):

```json
{
  "coordinator": "127.0.0.1:9000",
  "node_id": "worker-0",
  "tls": {
    "ca": "C:/qrtd/pki/ca.pem",
    "cert": "C:/qrtd/pki/worker-0.pem",
    "key": "C:/qrtd/pki/worker-0.key"
  },
  "server_fingerprint": "<coordinator leaf sha256>",
  "cpu_only": false,
  "require_gpu": false,
  "max_concurrent": 1,
  "state_dir": "C:/qrtd/workers/worker-0",
  "reconnect_ms": 100,
  "max_reconnect_ms": 2000,
  "log_file": "C:/qrtd/workers/worker-0/worker.log"
}
```

Supervisor JSON configuration (`qrtd supervisor --config supervisor.json`) uses
the same PKI directory layout plus:

```json
{
  "coordinator": "127.0.0.1:9000",
  "pki_dir": "C:/qrtd/pki",
  "server_fingerprint": "<coordinator leaf sha256>",
  "workers": 2,
  "node_prefix": "worker",
  "cpu_only": true,
  "require_gpu": false,
  "max_concurrent": 1,
  "state_root": "C:/qrtd/workers",
  "reconnect_ms": 100,
  "max_reconnect_ms": 2000,
  "restart_backoff_ms": 100,
  "max_restart_backoff_ms": 5000
}
```

## 4. Health, readiness and metrics

The diagnostics endpoint is a read-only HTTP server bound to loopback only and
contains no secrets:

```powershell
curl.exe http://127.0.0.1:9100/healthz
curl.exe http://127.0.0.1:9100/readyz
curl.exe http://127.0.0.1:9100/metrics
```

`/healthz` returns the full health report (online nodes, PIDs, advertised
backends, queue depth, reservations, coordinator epoch, storage integrity).
`/readyz` returns HTTP 503 when storage integrity fails. `/metrics` returns
Prometheus text for queue and counter gauges. TLS control-plane health is also
available with `qrtd health` using the client certificate.

## 5. Submit, inspect and cancel jobs

```powershell
target\debug\qrtd.exe submit bell.qasm --shots 200 --seed 42 `
  --coordinator 127.0.0.1:9000 `
  --cert .\qrtd-dev-pki\client.pem --key .\qrtd-dev-pki\client.key `
  --ca .\qrtd-dev-pki\ca.pem --server-fingerprint <fingerprint>

target\debug\qrtd.exe status <job-id> --coordinator ... --cert ...
target\debug\qrtd.exe result <job-id> --coordinator ... --cert ...
target\debug\qrtd.exe cancel <job-id> --coordinator ... --cert ...
```

Submission is idempotent: the stable fingerprint of circuit + bound request +
placement + resolved seed determines the job id. Repeating the same submission
returns the same id with `duplicate=true`; only one terminal result can commit.
Seeds are resolved on first submission (or supplied explicitly) and preserved
through retries and results.

GPU jobs require explicit placement:

```powershell
target\debug\qrtd.exe submit circuit.qasm --require-gpu `
  --backend local-gpu-statevector --shots 100 --seed 7 ...
```

If no online node advertises a real available CUDA backend, submission fails
with a typed `unavailable` error. There is no silent CPU downgrade.

## 6. Backup and restore

The coordinator queue is one SQLite database at
`<state-dir>/coordinator.sqlite`. Snapshots use `VACUUM INTO` and are verified
with `PRAGMA quick_check`:
```powershell
target\debug\qrtd.exe backup --state-dir C:\qrtd\coordinator --out C:\qrtd\backup.sqlite
target\debug\qrtd.exe verify-backup --from C:\qrtd\backup.sqlite
```

Restore is offline (stop the coordinator first):
```powershell
target\debug\qrtd.exe restore --state-dir C:\qrtd\restored --from C:\qrtd\backup.sqlite
```

Restoring over an existing database requires `--force`. Queued, running, and
terminal jobs are preserved; the next coordinator start fences pre-restart
attempts, resumes queued work within the bounded attempt budget, and keeps every
terminal result exactly once. See `scripts/distributed_backup_restore.py` for a
wrapper.

## 7. Operational notes

- Shutdown: stop the supervisor, then the coordinator. Workers reconnect if the
  coordinator restarts with the same address and state directory.
- Restart recovery: the coordinator increments its persisted epoch at startup,
  fences every in-flight attempt, and requeues replay-safe local simulator jobs.
  Stale results from before the restart cannot commit.
- Leases/heartbeats: leases use coordinator time only. Worker clock skew is
  logged but never grants authority.
- Failure policy: local simulation is replay-safe and may be retried at most
  `max_attempts` times. Hardware/mock capabilities are rejected for distributed
  dispatch; no external/unknown submission is auto-resubmitted.
- Quotas: queue length, total reserved memory and per-node concurrency are
  bounded. Reservations are derived from nonterminal durable jobs, so terminal,
  cancelled and failed jobs release them.
- Logs: coordinator/supervisor/worker JSON-lines contain ids, PIDs, counters and
  error codes only; keys, certificate PEM bodies and secrets are never logged.

## 8. Known limitations

- Verified topology is two independent worker OS processes on loopback with TLS
  sockets and separate state. Physical multi-host WAN deployment is not tested.
- Non-loopback binding/connecting is refused unless explicitly enabled.
- CUDA execution is exercised only when the local CuPy/CUDA bridge is usable;
  otherwise GPU placement fails typed. Dynamic circuits are rejected by the
  existing engine contract.
- The health endpoint is loopback-only plain HTTP; all control/job channels are
  TLS/mTLS-only.
- Backup/restore is offline; live restore is not supported.
