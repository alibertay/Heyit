# Execution Policy, Planning and Lifecycle Specification

## Policy

Requests declare:

- mode `simulation | hardware | either`;
- optional backend allowlist;
- optional wall deadline, memory cap, shot cap;
- hard provider spend cap in integer micro-USD (default zero; no floating money);
- approximation permission (default false);
- objective `min-time | min-cost`.

Validation rejects zero caps, malformed backend identifiers and state-vector
requests in hardware mode. Hard constraints are checked before any scoring.

## Capability snapshots

Snapshots declare backend id/kind, methods, results, supported gates, connectivity,
qubit/shot limits, mid-circuit/reset/conditional support, precision, liveness,
cost components (or unknown), queue metadata (or unknown), timestamp and TTL.
Unknown fields are rejected. Stale snapshots are not eligible. Hardware
capabilities require a live path; mock capabilities require explicit allowlisting.
Missing cost is `None`, never zero.

## Planner

The planner is pure/read-only. For each registered backend it:

1. checks availability, snapshot freshness and allowlist;
2. checks mode/result/gate/mid-circuit/capability support;
3. estimates memory, CPU, queue and cost;
4. rejects memory/deadline/cost violations, unknown queue when a deadline is
   required, unknown cost under a hard money cap, and hardware with unknown cost;
5. ranks eligible candidates deterministically by the requested objective and
   backend id tie-break.

The plan records input/compiled/request hashes, backend/method/mode, result kind,
seed, compilation steps, resource estimate with explicit uncertainty, reservation
(memory, wall ms, cost, shots), decision reason, all candidate evaluations with
rejection reasons, creation/expiry times, snapshot and runtime version. The plan
hash is SHA-256 over canonical plan JSON.

Before execution the plan is revalidated: TTL, circuit/request/seed/compiled hash,
backend availability, snapshot identity/freshness, support, and memory/cost/
deadline constraints. Expired or stale plans never dispatch.

## Lifecycle

States: `created, validated, planned, queued, submitting, running,
cancellation_requested, submission_unknown, succeeded, failed, cancelled,
timed_out, reconciled`. Invalid transitions are rejected. Terminal success-like
states (`succeeded`, `reconciled`) are monotonic; `cancellation_requested` may
race to success or cancellation. `submission_unknown` can only be reconciled or
failed, never blindly retried.

Durable events precede dispatch. Attempt IDs are unique and result commits are
fenced to the latest attempt. Duplicate identical commits are idempotent; a
different terminal result or stale attempt is rejected. On unclean restart,
submitting/running jobs become `submission_unknown`; terminal results are not
overwritten. Late provider costs are recorded as events without changing the
terminal result. Queued jobs are preserved by recovery; this local release does
not auto-resume them if the service process is restarted (limit disclosed in
`docs/reports/CERTIFICATION.md`).

## Cancellation and timeout

A local cancellation token is checked by the simulator between work units; a
watchdog enforces the wall deadline. Cancellation of queued work transitions
through cancellation_requested/cancelled. Timeout and cancellation are distinct
from success. External cancellation would be best-effort; no external provider
path is enabled in v1. Local worker shutdown cancels running work and drains
queued reservations.

## Spend and safety

- Default provider cap is zero and local simulation has a sourced zero provider
  fee; electricity/equipment costs are excluded.
- Unknown cost fails closed for hard budgets and hardware.
- An ambiguous submit is recorded as unknown and reconciled via an idempotent
  attempt lookup; no blind second submit.
- Engine/provider adapters are absent or fail closed; no credentials are read.
