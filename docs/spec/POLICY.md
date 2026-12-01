# Execution Policy, Planning and Lifecycle Specification

Schema version: 2. Legacy documents without `schema_version` load as the current
version; `objective: "min_time"` remains a wire-compatible alias for
`MAX_PERFORMANCE`, and `min_cost` is unchanged.

## Policy axes

Requests declare independent axes:

- Execution mode `simulation | hardware | either`.
- Scope `any | local_only | qpu_only`. `LOCAL_ONLY` excludes provider/hardware
  candidates and `QPU_ONLY` excludes local/mock/simulator candidates. Scope is a
  hard filter; manual selection cannot bypass it.
- Objective `balanced` (default), `max_performance`, `min_cost`, `max_accuracy`,
  `custom`. Legacy `min_time` is accepted and normalized to the
  max-performance semantics. `balanced` uses explicit, deterministic normalized
  weights (initial recommendation equal cost/time/quality).
- `custom` requires `custom_weights: {cost, time, quality}` with finite,
  nonnegative values not all zero. Weights are normalized by their positive sum.
- Allocation `single` (default), `split`, `noise_aware_split`,
  `redundant_validation`, `adaptive`, `hybrid`, `failover`. All seven allocations
  execute through the common execution graph, admission, scheduler, aggregation
  and QEA path. Automatic `split` chooses eligible targets and exact integer
  slices without a caller child list; legacy explicit whole-shot `split_shots`
  remains supported. `noise_aware_split` declares fixed target weights/strata
  and never treats the mixture as ideal truth. `redundant_validation` keeps
  independent results separate. `adaptive` reports pilot/production shots and
  target-unmet. `hybrid` runs typed staged bindings with a checkpoint, never
  arbitrary remote code. `failover` routes only safe undispatched work and never
  blindly resubmits an ambiguous external attempt. Unsupported scientific
  combinations (for example unsplit coherent statevector requests, unknown bias
  for a hard total-error guarantee, or contradictory graph limits) still return
  typed errors before dispatch.
- `MANUAL` is the backend override (`backend: {backend: "id"}`), orthogonal to
  the objective. Manual selection is still subject to availability, allowlist,
  scope, capability, budget, deadline and quality hard filters.
- Optional backend allowlist, wall deadline, memory cap, shot cap, hard provider
  spend cap in integer micro-USD (default zero), approximation permission
  (default false), optional hard `max_abs_error` and `min_quality_confidence`.

Validation rejects zero caps, malformed backend identifiers, non-finite or
negative weights, all-zero weights, unknown allocation/scope/objective values,
incompatible scope/mode combinations, and state-vector requests in
hardware/qpu-only scope.

## Objective semantics

All hard filters are applied before Pareto ranking. Normalization is min-max over
the eligible candidate set for the comparable dimensions; equal dimension values
map to a neutral 0 component. Unknown quality is never treated as perfect: for
balanced/custom scoring it takes the worst normalized quality component, and
`max_accuracy` rejects candidates whose required accuracy bound/confidence is
unknown. Unknown cost or total qualified-result time is not zero; when a positive
weight requires it, the candidate is ineligible (a manual override may still
record an explicit unknown estimate without claiming a ranking).

- `balanced`: lower weighted sum of normalized total qualified-result time,
  total billable cost and quality error. Default equal weights.
- `max_performance` / legacy `min_time`: total time to a qualified result
  (queue + execution, with method-specific estimates), not gate-only speed.
- `min_cost`: total billable job cost from the capability quote, including
  activation, minimum and shot granularity.
- `max_accuracy`: smallest known conservative absolute-error bound, then expected
  error and confidence. Unknown required bounds are refused.
- `custom`: normalized user weights over the same comparable dimensions.

Selection is deterministic. Tie breaks are cost, time, conservative error,
confidence then backend id. Automatic selection is restricted to the Pareto
frontier; a manual override may select an eligible non-frontier candidate and
records that fact.

## Capability snapshots

Snapshots declare backend id/kind, methods, results, supported gates, connectivity,
qubit/shot limits, mid-circuit/reset/conditional support, precision, liveness,
cost components (or unknown), queue metadata (or unknown), timestamp and TTL.
Unknown fields are rejected. Stale snapshots are not eligible. Hardware
capabilities require a live path; mock capabilities require explicit allowlisting.
Missing cost is `None`, never zero. Local external engines report their actual
engine/method, eligibility and typed unsupported behavior.

## Planner

The planner is pure/read-only. For each registered backend it:

1. checks allocation executability, availability, snapshot freshness, allowlist
   and scope;
2. checks mode/result/gate/mid-circuit/capability support;
3. estimates memory, CPU, queue, cost and candidate-specific quality features;
4. rejects memory/deadline/cost/quality-bound violations, unknown metrics
   required by the objective, and hardware with unknown cost;
5. computes the normalized weights, Pareto frontier and deterministic policy
   choice plus a baseline single-backend comparison.

The plan records schema/router/policy versions, input/compiled/request/policy
hashes, backend/method/mode, result kind, seed, compilation steps, resource
estimate with explicit uncertainty, reservation, decision reason and trace,
normalized weights, Pareto frontier, baseline comparison, all candidate
evaluations with scope/quality/rejection reasons, creation/expiry times and
runtime version. The plan hash is SHA-256 over canonical plan JSON.

Before execution the plan is revalidated: supported plan schema version, TTL,
circuit/request/seed/compiled hash, backend availability, scope, snapshot
identity/freshness, support, and memory/cost/deadline constraints. Expired,
scope-incompatible or stale plans never dispatch.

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
- Planning never creates a job, reserves money, reads credentials or calls a
  network/provider.
