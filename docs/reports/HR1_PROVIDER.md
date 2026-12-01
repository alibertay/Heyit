# HR12-HR15 provider audit, admission and common lifecycle

Status: implementation and offline verification complete on the working tree.
No live IBM/Braket/QPU call, credential, paid job or cloud write was made.
Remote CI is owner-managed and is not claimed here.

## HR12 — pinned SDK and capability audit

Pinned packages in `.venv-tools` (observed): `qiskit 2.6.2`,
`qiskit-aer 0.18.4`, `qiskit-ibm-runtime 0.52.1`,
`amazon-braket-sdk 1.128.2`, `boto3/botocore 1.44.13`.

Verified real SDK boundaries (not fake wrappers):

| Boundary | IBM | Braket |
|---|---|---|
| Device contract | `Target.from_configuration`, `Measure`/`Reset` instructions | device fixture + `braket.circuits.Circuit`, `braket.ir.openqasm.Program` |
| Compilation | `qiskit.transpile` to ISA, layout/routing and exact clbit mapping, `qasm3` parse | native OpenQASM lowering and canonical operation comparison |
| Submission | `QiskitRuntimeService`, `SamplerV2.run` | `AwsSession.create_quantum_task` with explicit AWS `clientToken` |
| Status/result | `job.status`, `job.result`, `PrimitiveResult/BitArray` normalization | `AwsQuantumTask.metadata`, task-result JSON parsed by `GateModelQuantumTaskResult.from_string` |
| Usage/cancel | `job.usage`, `job.cancel` (usage may be unavailable) | no usage API in this contract; `task.cancel` is best-effort |
| Idempotency | none invented; ambiguous submit is `SUBMISSION_UNKNOWN` | deterministic per-attempt token persisted before submit; only throttling retries reuse the same token |

Capability/availability matrix is machine-readable in
`artifacts/reports/hr12_capability_matrix.json`:

- missing configuration -> typed `NOT_CONFIGURED`;
- offline fixture -> `OFFLINE_CONTRACT_VERIFIED`, `capability_source=offline_fixture_snapshot`,
  `execution_permission=offline_fixture_simulation_only`;
- live configuration without fixture -> `CONFIGURED_NOT_VERIFIED`, `live_verified=false`;
- live + fixture -> snapshot verified but `execution_permission=live_configured_requires_explicit_admission`;
- missing fixture -> unavailable, no implicit network discovery;
- opt-in `qrt provider discover` returns a typed, fixture-backed snapshot with
  `network_used=false`, `auth_used=false`.

Supported result kinds are explicitly `counts` only. Expectation would require
observable-basis decomposition and is not advertised. State-vector results are
rejected for provider targets.

Existing 39 offline provider tests were rerun: 39 run, 0 failures, 1 optional SDK
skip in the pinned tools interpreter (the SDK path is exercised separately with an
explicit local SDK build). Both egress traps record zero blocked network attempts.

### Exact live lifecycle gaps

- Authenticated live discovery/submission remains a user-run action; this agent
  exercised the same code only with intercepted SDK transport.
- AWS Braket usage/billing is not exposed by the pinned result contract, so the
  durable reservation stays `uncertain` until a user-run late usage reconciliation.
- IBM idempotency is not claimed; only Braket has an explicit reusable client token.
- Live queue/price evidence remains fixture/synthetic unless a user runs discovery.
- No failover/retry execution is enabled by admission defaults.

## HR13 — typed admission and durable budget

`ProviderAdmission` (`crates/qrt-engine/src/admission.rs`) binds: schema/admission
id, tenant, provider, device allowlist, execution scope, explicit consent, positive
integer micro-USD ceiling, currency (`USD`), expiry, secret-reference-only
credential (`env:NAME`), retry/failover permissions, optional plan fingerprint
binding and quote age. A plan carries only the secret-free document path; the
planner never reads credentials or reserves money.

Admission at execution revalidates tenant/device/scope/expiry/quote, requires the
request cap to be positive and within the admission ceiling, and checks the global
`provider_budget_microusd` from `providers.json`. The durable SQLite budget ledger
reserves atomically with `BEGIN IMMEDIATE`, checked integer arithmetic and a global
sum across active/uncertain attempts. Unknown or stale quotes are refused. Actual
usage settles or retains reservation; actual > reserved raises a
`provider_overspend` incident. Cancellation/timeouts never silently release funds.

Verified cases: no credentials -> typed refusal and release before send; dry run
unchanged; no-network traps; expired/tampered/bound plans; wrong tenant/device;
unknown/stale quote; zero/disabled/exhausted budget; integer overflow; concurrent
and split reservations; cancellation retention.

## HR14 — common Backend execution lifecycle

`ProviderBackend::execute` keeps the default refusal when no admission is present.
With an explicitly admitted durable job it:

1. revalidates admission and the request cap;
2. obtains a fresh bridge quote and atomically reserves budget;
3. persists the secret-free provider attempt (canonical circuit, device, shots,
   seed, plan/fingerprint) before any provider write;
4. submits through the real bridge/SDK boundary and persists the external handle;
5. polls provider status, fetches and normalizes the actual result schema/bit order;
6. settles or retains usage and returns typed provenance.

Offline interception is labeled `intercepted_offline`; provenance is
`ideal_simulation`/`Simulator` with an explicit “not a hardware measurement” note.
Live transport would be `hardware`, but was not called. CLI, HTTP and the Python SDK
all use the same `QrtRuntime` and pass intercepted submit/poll/result for IBM and
Braket. Cancellation is exercised through the same provider cancel bridge.

Tested failures: malformed result, unsupported features, missing auth, lost
acknowledgement, budget refusal, and zero network attempts.

## HR15 — reconciliation, recovery and billing safety

`QrtRuntime::reconcile_job` / `provider poll|result|cancel` is the common path.
It never resubmits, queries only the persisted provider identity, classifies a
missing external handle as `SUBMISSION_UNKNOWN`, and keeps unresolved attempts
operator-visible. Short renewable worker leases prevent a status/reconcile reader
from falsely marking another live process as crashed. Terminal local jobs are not
overwritten; late provider results are recorded as `late_provider_result_observed`
and late usage settles/overspends the durable budget. Exactly-once logical result
commit remains fenced by the latest attempt id.

Fault tests cover: before-send refusal, lost acknowledgement after acceptance,
restart with durable attempt + external handle, repeated poll, late result, cancel
race, malformed result, throttling (adapter unit), exhausted budget, expired auth,
unknown billing and tenant ownership.

## Evidence

- `artifacts/reports/providers_offline_tests.json` (39 tests)
- `artifacts/reports/providers_egress_trap.json`
- `artifacts/reports/hr12_capability_matrix.json`
- `artifacts/reports/providers_runtime_tests.json` (CLI/HTTP/SDK intercepted)
- `artifacts/reports/providers_runtime_egress_trap.json`
- `crates/qrt-engine/tests/provider_lifecycle.rs` (Rust common lifecycle)
- `crates/qrt-engine/src/admission.rs`, `providers.rs`, `runtime.rs`, `store.rs`
- `python/qrt_providers/{bridge,protocol,state,ibm_adapter,braket_adapter}.py`

All curated evidence is sanitized: no credential values, account identifiers,
provider receipts or personal absolute paths. Raw logs remain local.
