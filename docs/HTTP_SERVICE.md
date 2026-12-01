# HTTP Service

Product: **Heyit — Smart Quantum Runtime**. The HTTP service has two explicit modes:

1. **Loopback single-user (default).** `qrt serve --listen 127.0.0.1:8080`.
   Optional `QRT_SERVER_TOKEN` adds a bearer check for local defence in depth.
   This is a bounded local alternative, not a multi-tenant boundary.
2. **Multi-user TLS.** `--tls-cert`, `--tls-key` and `--auth-config` enable TLS
   with per-tenant bearer tokens, quotas, ownership and replay protection.
   TLS uses Rustls; token digests use SHA-256 with constant-time comparison.

Non-loopback binding requires `--allow-remote` **and** TLS **and** auth config.
Any missing piece fails closed. Plaintext remote binding is never available.

## Endpoints

| Method | Path | Notes |
|---|---|---|
| GET | `/healthz` | Authenticated in multi-user mode |
| GET | `/v1/version` | Stable API/runtime/IR versions |
| GET | `/v1/features` | Same discovery schema as CLI/SDK |
| GET | `/v1/backends` | Registry and optional capabilities |
| POST | `/v1/analyze` | `{"qasm": "..."} + optional parameters` |
| POST | `/v1/plan` | Read-only plan with explanation and hashes |
| POST | `/v1/split/run` | Synchronous whole-shot split with `split_shots`, pooled verified counts and per-child QEA |\n| POST | `/v1/jobs` | Durable async submission (`202`) |
| GET | `/v1/jobs` | Tenant-owned jobs (admin sees all) |
| GET | `/v1/jobs/{id}` | Tenant-isolated job record |
| GET | `/v1/jobs/{id}/result` | Result or `202` while unavailable |
| GET | `/v1/jobs/{id}/qea` | Tenant-isolated Quantum Execution Analysis |
| POST | `/v1/jobs/{id}/cancel` | Cooperative cancellation |
| GET | `/v1/providers` | Offline provider status |
| POST | `/v1/providers/plan` | Credential-free provider dry run |
| POST | `/v1/providers/run-offline` | Fixture simulation, never hardware |
| GET | `/v1/worker/status` | Worker/admin role only |

Authenticated multi-user requests must include:

- `Authorization: Bearer <token>`
- `X-QRT-Timestamp: <unix-seconds>` within the configured replay window
- `X-QRT-Nonce: <unique printable value>` (bounded per-tenant cache)

Replaying a nonce or using a stale timestamp is rejected. Tokens are rotated by
rewriting the auth config atomically; the server reloads it when its modification
time changes. Removed or expired tokens fail immediately.

## Auth config (digests only, never token values)

```json
{
  "schema_version": 1,
  "replay_window_seconds": 300,
  "nonce_cache_capacity": 16384,
  "defaults": {
    "max_jobs_per_minute": 60,
    "max_concurrent_jobs": 4,
    "max_shots": 100000,
    "max_memory_bytes": 268435456,
    "max_body_bytes": 1048576,
    "max_queued_jobs": 16
  },
  "tenants": [
    {"id": "alice"},
    {"id": "bob", "quota": {"max_jobs_per_minute": 10, "max_shots": 10000}},
    {"id": "system"}
  ],
  "tokens": [
    {"id": "alice-1", "tenant": "alice", "role": "user", "token_sha256": "<64 lowercase hex>"},
    {"id": "bob-1", "tenant": "bob", "role": "user", "token_sha256": "<64 lowercase hex>"},
    {"id": "worker-1", "tenant": "system", "role": "worker", "token_sha256": "<64 lowercase hex>"}
  ]
}
```

Generate a token and digest locally (no network):

```bash
python scripts/security/make_auth_token.py --id alice-1 --tenant alice --role user
```

Store the printed token in a secret manager. Put only `token_config` in the auth
file. The reserved `system` tenant is worker-only.

## Start with TLS

```powershell
target\debug\qrt.exe serve `
  --listen 127.0.0.1:8443 `
  --tls-cert .\pki\server.pem `
  --tls-key .\pki\server.key `
  --auth-config .\auth.json `
  --state-dir .\.qrt\server
```

Generate local development certificates with the pinned distributed tool:

```powershell
cargo build -p qrt-distributed --bin qrtd
target\debug\qrtd.exe certgen --out .\pki --workers 1
```

Never commit generated keys or auth tokens. Production operators should supply
their own PKI.

## Tenant ownership and quotas

Each submitted job is recorded in an append-only ownership sidecar
(`tenant-ownership.jsonl`) under `--state-dir`. A tenant can list, read, cancel
and fetch results only for its own jobs; cross-tenant identifiers return `404` to
avoid existence disclosure. Admins may inspect all jobs. Quotas bound submission
rate, concurrent/queued jobs, shots, memory and request body size. Excess requests
return `429` (quota/rate) or `413` (body), never a partial execution.

## Logs

Request logs are JSON events containing no authorization headers, query values,
request bodies, tokens, QASM or job payloads. TLS handshake and auth failures are
recorded with status/error code only. Tests assert that generated token values
never appear in stdout/stderr.

## Failure and rotation tests

`tests/security/test_http_multiuser.py` verifies unauthorized access, invalid and
expired tokens, cross-tenant job/result isolation, worker/user role separation,
nonce replay, stale timestamps, tenant body/shot/rate limits, token rotation,
untrusted-CA rejection, TLS downgrade refusal and log redaction.

