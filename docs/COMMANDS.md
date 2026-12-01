# Command Reference

Product: **Heyit — Smart Quantum Runtime**. The binary remains `qrt` for
backward compatibility.

All commands accept global `--json`, `--store PATH` and `--no-store`. JSON
envelopes are versioned (`qrt-cli/1`) and typed errors carry stable `kind` and
`code` fields. `--policy PATH` accepts a versioned `ExecutionPolicy` JSON file;
explicit flags override file values. The policy schema version is `2`; legacy
`min_time`/`min_cost` objective names remain accepted and are documented in
[`spec/POLICY.md`](spec/POLICY.md).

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
| `qrt jobs list/get/explain/cancel` | Inspect, explain or cancel durable jobs |
| `qrt qea JOB --tenant ID` | Quantum Execution Analysis for a durable job |
| `qrt router replay FILE` | Replay a frozen QEA JSON record without re-execution |
| `qrt model status [--state PATH]` | Serialized local-learning status or explicit baseline |
| `qrt model replay --state PATH` | Validate/reconstruct a serialized local-learning state |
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

QEA is bound to a real durable job id and is shown as a template, not executed
by the docs checker:

```text
qrt qea <job-id> --tenant local
```

## GPU and external local engines

Explicit selection is required for non-default engines. A missing bridge fails
closed with a typed error; no CPU result is mislabelled as GPU.

```bash
qrt --json --no-store run examples/ghz.qasm --shots 32 --seed 7 --backend local-gpu-statevector
qrt --json --no-store run examples/ghz.qasm --shots 64 --seed 7 --backend local-aer-statevector
qrt --json --no-store run examples/ghz.qasm --shots 64 --seed 7 --backend local-aer-noise \
  --allow-approximation --backend-option noise_model=depolarizing --backend-option p=0.1
```

## Policy and budgets

`--mode simulation|hardware|either` defaults to `simulation`. The default hard
provider spend cap is `0` micro-USD. Hardware mode never silently falls back to a
simulator. `--max-shots`, `--max-memory-mb`, `--max-wall-seconds` and
`--max-provider-cost-usd` are hard constraints checked before execution.
`--objective` accepts `balanced` (default), `max-performance`, `min-cost`,
`max-accuracy` and `custom` (with `--cost-weight`, `--time-weight`,
`--quality-weight`); legacy `min-time`/`min-cost` remain accepted. `--allocation`
accepts `single` (default), `split`, `noise_aware_split`,
`redundant_validation`, `adaptive`, `hybrid` and `failover`. Automatic `split`
does not require a child list: the planner chooses eligible targets and exact
integer slices, conserves total shots and includes the best single alternative.
`--min-distinct-targets`/`--max-distinct-targets`, `--mixture-weights`,
`--redundancy-tolerance` and the `--adaptive-*` options bound the graph contract.
Legacy explicit `--split-shots 40000,50000,10000` remains supported and must sum
exactly to `--shots`. `qrt plan` emits the versioned parent/child graph and graph
modes execute through the same durable admission, scheduler, aggregation and QEA
path. `--scope` accepts `any`, `local-only` or `qpu-only`, and
`--max-abs-error`/`--min-quality-confidence` add a hard accuracy requirement.
`qpu-only` in simulation mode is a typed refusal; QPU_ONLY never substitutes a
simulator.

A policy file example (see also `docs/spec/POLICY.md`):

```json
{
  "schema_version": 2,
  "mode": "simulation",
  "backend_allowlist": [],
  "max_wall_seconds": 30,
  "max_memory_bytes": 134217728,
  "max_shots": 100000,
  "max_provider_cost_microusd": 0,
  "allow_approximation": false,
  "objective": "balanced",
  "allocation": "single",
  "scope": "any"
}
```

<!-- qrt-check: run -->
```bash
qrt --no-store --json run examples/bell.qasm --shots 10 --seed 2 --policy examples/policy.offline.json
```

All policy objectives and explicit split:

```bash
qrt --no-store --json plan examples/bell.qasm --objective balanced
qrt --no-store --json plan examples/bell.qasm --objective max-performance
qrt --no-store --json plan examples/bell.qasm --objective min-cost
qrt --no-store --json plan examples/bell.qasm --objective max-accuracy
qrt --no-store --json plan examples/bell.qasm --objective custom \
  --cost-weight 0.2 --time-weight 0.3 --quality-weight 0.5
qrt --no-store --json run examples/bell.qasm --shots 100 --seed 5 \
  --allocation split --split-shots 40,50,10
qrt --no-store --json run examples/bell.qasm --shots 100 --seed 5 \
  --backend local-stabilizer
```

## Seven allocation modes

The same request schema and graph semantics are available through the CLI,
Python `Runtime.execute`/`plan_graph` and HTTP `POST /v1/plan` plus
`POST /v1/jobs`. The CLI commands below are executed by the HR238 docs check.

<!-- qrt-check: run -->
```bash
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation single
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation split --min-distinct-targets 2 --max-distinct-targets 2
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation noise_aware_split --min-distinct-targets 2 --max-distinct-targets 2 --mixture-weights local-aer-noise=0.5,local-statevector=0.5 --allow-approximation --backend-option noise_model=depolarizing
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation redundant_validation --min-distinct-targets 2 --max-distinct-targets 2 --redundancy-tolerance 0.25
qrt --json --no-store run examples/bell.qasm --shots 200 --seed 5 --allocation adaptive --adaptive-epsilon 0.5 --adaptive-confidence 0.9 --adaptive-max-shots 200 --adaptive-max-batches 4
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation hybrid
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation failover --min-distinct-targets 2 --max-distinct-targets 2
```

`single` and each graph mode return different typed outcome kinds; they are not
aliases. Provider/hardware modes remain credential-gated and are not run by this
local block.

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
Durable provider jobs can be reconciled, polled, fetched and cancelled through
the same common runtime:

```bash
qrt provider doctor --config examples/providers.offline.json
qrt provider plan examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider submit examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider reconcile JOB_ID
qrt provider poll JOB_ID
qrt provider result JOB_ID
qrt provider cancel JOB_ID
```

`provider submit` above is a dry run. Real live certification is owner-run
future work documented in [`PROVIDERS_ONBOARDING.md`](PROVIDERS_ONBOARDING.md).

## HTTP service

<!-- text -->
```bash
qrt serve --listen 127.0.0.1:8080
qrt serve --listen 127.0.0.1:8443 --tls-cert server.pem --tls-key server.key --auth-config auth.json --state-dir .qrt/server
```

See [`HTTP_SERVICE.md`](HTTP_SERVICE.md) for the endpoint list, auth config and
the multi-user test matrix, and [`FEATURE_MATRIX.md`](FEATURE_MATRIX.md) for the
implemented/offline-verified/live-unverified boundary.


