# Versioned APIs

Heyit - Smart Quantum Runtime exposes one core through three entry points. All three share the Rust engine
and the same typed error taxonomy.

| Entry point | Success envelope | Error envelope |
|---|---|---|
| CLI `--json` | `{"ok":true,"schema":"qrt-cli/1","data":...}` | `{"ok":false,"schema":"qrt-cli/1","error":...}` |
| HTTP | `{"ok":true,"schema":"qrt-server/1","data":...}` | `{"ok":false,"schema":"qrt-server/1","error":...}` |
| Python SDK | Native classes/dicts | `QrtError` subclasses with `.kind`-equivalent class names |

Machine-readable schema snapshots live in `docs/spec/schemas/`:

- `qrt-cli-envelope.schema.json`
- `qrt-server-envelope.schema.json`
- `qrt-error.schema.json`
- `qrt-version.schema.json`
- `qrt-features.schema.json`
- `qrt-plan.schema.json`

`tests/e2e/test_api_parity.py` validates live CLI/HTTP output against these
snapshots and compares feature discovery, version and plan contracts. Invalid
QASM produces the same `kind`/`code` on CLI and HTTP.

## Versions

- API contract: `1.0.0` (`qrt-api/1`)
- IR: `1`
- Capability schema: `1`
- Result schema: `1`
- Feature discovery: `qrt-features/1`
- Version report: `qrt-version/1`
- Policy schema: `2` (legacy documents normalize on load)

`qrt version`, `GET /v1/version` and `Runtime.version()` return the same fields.

## Typed errors

Kinds and CLI exit codes:

| Kind | Exit | Meaning |
|---|---:|---|
| `invalid_input` | 2 | Malformed input, unsupported value, missing measurement |
| `unsupported` | 3 | Valid but outside the documented subset |
| `budget` | 4 | Hard resource/cost/rate limit exceeded |
| `timeout` | 5 | Wall deadline or wait timeout |
| `cancelled` | 6 | Cooperative cancellation |
| `unknown_submission` | 7 | Ambiguous external submission; never blindly retried |
| `backend_unavailable` | 8 | No eligible backend or missing capability |
| `storage` | 9 | Durable store/state failure |
| `io` | 10 | Filesystem/stream failure |
| `security` | 11 | Authorization, TLS, binding or policy refusal |
| `internal` | 1 | Invariant failure (defect; report it) |

HTTP maps these to status codes `400/422/429/504/409/502/503/500/403`; replay
failures use `409`, tenant quota/login limits use `429`. Unknown or cross-tenant
job identifiers return `404` to avoid existence disclosure.

## Feature discovery

The `qrt-features/1` document reports:

- input formats (`qasm`, optional `qir`, JSON IR) and QIR tool availability;
- methods actually present in the registry (`statevector`, `stabilizer`,
  `noise`, `mps`, `gpu`);
- backends with capabilities/availability and offline provider status;
- durable job and cancellation support;
- server TLS/multi-user compilation and fail-closed policy;
- external execution defaults (`enabled_by_default: false`,
  owner authorization required).

It contains no credentials, environment dumps or hardware results.

## Execution graph and local learning

`qrt plan/run` and the Python graph methods accept all seven allocations and
return a versioned `ExecutionGraph` with per-child targets, compiled hashes,
shot conservation, aggregation contract, decision trace and QEA. HTTP exposes
the same graph request through `POST /v1/plan` and `POST /v1/jobs`.

The HR233 learning pipeline is a Rust engine API (`LearningPipeline`,
`LearnedModel`, `QrtRuntime::plan_graph_with_learning`) plus its serialized
`LearningState`. It is disabled by default and only consumes actual local QEA
observations. Promotion requires time-ordered validation/holdout evidence and a
stable drift/OOD gate; shadow, rollback and kill are explicit. It never performs
paid exploration and cannot override hard eligibility, scope, authorization or
budget.

## Plan explanations

Plan responses contain the full plan object, a stable SHA-256 `plan_hash`, the
compiled hash and a `decision_reason`. Candidate alternatives include eligible
and rejection reasons. `plan` performs no execution and creates no job.
