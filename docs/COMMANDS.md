# Command Reference

All commands accept global `--json`, `--store PATH` and `--no-store`. JSON
envelopes are versioned (`qrt-cli/1`) and typed errors carry stable `kind` and
`code` fields. `--policy PATH` accepts a versioned `ExecutionPolicy` JSON file;
explicit flags override file values.

## Local execution

| Command | Purpose |
|---|---|
| `qrt version` | API, runtime, IR and envelope schema versions |
| `qrt doctor` | Sanitized environment and backend diagnostics |
| `qrt features` | Canonical feature discovery shared with SDK/HTTP |
| `qrt backends list` | Registry capabilities and optional capabilities |
| `qrt analyze SOURCE` | Parse/validate/analyze QASM or `--qir` input |
| `qrt plan SOURCE` | Read-only plan with candidate explanations and hashes |
| `qrt run SOURCE` | Execute and return counts or `--statevector` |
| `qrt estimate SOURCE --observable PAULI` | Exact/fixed/adaptive expectation |
| `qrt jobs list/get/cancel` | Inspect or cancel durable jobs |
| `qrt benchmark` | Local benchmark runner (not a scientific claim) |

<!-- qrt-check: run -->
```bash
qrt --help
qrt version
qrt doctor
qrt features
qrt backends list
qrt analyze examples/bell.qasm
qrt plan examples/bell.qasm --shots 100 --seed 1
qrt run examples/bell.qasm --shots 100 --seed 1
qrt estimate examples/bell_preparation.qasm --observable ZZ
qrt jobs list --limit 5
```

## Policy and budgets

`--mode simulation|hardware|either` defaults to `simulation`. The default hard
provider spend cap is `0` micro-USD. Hardware mode never silently falls back to a
simulator. `--max-shots`, `--max-memory-mb`, `--max-wall-seconds` and
`--max-provider-cost-usd` are hard constraints checked before execution.

A policy file example (see also `docs/spec/POLICY.md`):

```json
{
  "mode": "simulation",
  "backend_allowlist": [],
  "max_wall_seconds": 30,
  "max_memory_bytes": 134217728,
  "max_shots": 100000,
  "max_provider_cost_microusd": 0,
  "allow_approximation": false,
  "objective": "min_time"
}
```

<!-- qrt-check: run -->
```bash
qrt --no-store --json run examples/bell.qasm --shots 10 --seed 2 --policy examples/policy.offline.json
```

## QIR input

QIR import is optional and requires the pinned `.venv-tools` PyQIR environment.
Only a documented static Base-style subset is accepted; dynamic control flow,
unknown intrinsics and arbitrary LLVM operations are rejected. LLVM IR is never
JITed or executed.

```bash
qrt analyze --qir path/to/circuit.ll
qrt run --qir path/to/circuit.ll --shots 100
```

## Providers (offline dry-run only in this repository)

Provider discovery, plan and offline fixture execution are credential-free. The
live `submit` path is a dry run unless `--arm-live` and an owner authorization
document are supplied; no live provider call is made in release verification.

<!-- qrt-check: run -->
```bash
qrt provider doctor --config examples/providers.offline.json
qrt provider plan examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider submit examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
```

The last command above is a dry run. Real live certification is owner-run future
work documented in [`PROVIDERS_ONBOARDING.md`](PROVIDERS_ONBOARDING.md).

## HTTP service

<!-- text -->
```bash
qrt serve --listen 127.0.0.1:8080
qrt serve --listen 127.0.0.1:8443 --tls-cert server.pem --tls-key server.key --auth-config auth.json --state-dir .qrt/server
```

See [`HTTP_SERVICE.md`](HTTP_SERVICE.md) for the endpoint list, auth config and
the multi-user test matrix.
