# Backend Contract

A backend is an isolated implementation behind `qrt_engine::backend::Backend`:

```text
capabilities() -> BackendCapabilities
availability() -> available + reason
supports(circuit, request, limits) -> typed rejection or OK
estimate(circuit, request, limits, cost_model) -> ResourceEstimate
execute(circuit, request, ExecuteContext) -> ExecutionOutcome
reconcile(attempt_id) -> optional idempotent stored outcome
```

## Requirements

- Capability snapshots are valid, dated and truthful. Hardware is live only when a
  real provider path exists; mocks require explicit allowlisting.
- `supports` validates mode/result/gates/measurement/conditional/reset semantics,
  bounds, budget caps and backend constraints before any execution.
- `estimate` uses explicit units and preserves unknown queue/cost values; it must
  not invent provider data.
- `execute` receives the resolved seed, plan hash, attempt id, deadline, clock and
  cancellation token. It builds complete provenance and must not label a simulator
  as hardware or a mock as anything else.
- The backend does not own planning, submission budgeting or the durable ledger.
- Provider-specific types stay behind the adapter boundary. No active quantum
  state transfer is implied.
- Failures use typed `RuntimeError` kinds so CLI/SDK/HTTP can fail closed.
- `reconcile` is required for ambiguous submits if the backend can support
  idempotent lookup; otherwise unknown remains explicit and no retry occurs.

## Local adapters

- `local-statevector`: f64, full connectivity, all IR gates, counts/expectation/
  state-vector, mid-circuit/reset/conditional, heuristic memory preflight.
- `local-stabilizer`: exact Clifford subset and counts; non-Clifford rejected.
- `mock-simulator` (test/service injections only): explicit mock mode, virtual
  queue/cost/noise, lost-ack result storage for reconciliation.

## Conformance

Every adapter is exercised through capability validation, support checks,
estimation, typed execution, provenance validation, counts consistency, mock
labelling and lost-ack reconciliation. Adding a provider requires offline
contract tests against pinned SDK fixtures, sanitized credentials references and
separate live authorization; no fabricated job IDs or receipts are permitted.
