# HR3 Live Handoff (Owner Runbook)

This is documentation only. The HR3 agent did not read credentials, contact a
provider, submit a cloud/QPU job or modify any remote resource.

Only Q19/Q20 are live-exempt; every other mandatory row is off-line verified.

## Preconditions

- Explicit written authorization, account/region/device allowlist and a positive
  spend ceiling.
- Credentials injected through the owner's secure environment/config reference;
  never paste secrets into files or logs.
- Start with read-only discovery, then one minimal Bell/reference circuit.
- Record exact provider, device/ARN, region, target, shots, seed availability,
  quote, receipt, queue and billing status.
- Keep `QRT_*` egress controls and the durable store enabled for billable work.
- Stop on unknown acknowledgement, quote drift, budget breach or reconciliation
  mismatch; do not blind-retry.

## Minimal sequence

1. Authorized read-only discovery for the selected IBM and/or Braket devices.
2. Plan a Bell/reference circuit with a hard cost cap and explicit result kind.
3. Submit one bounded job; persist the provider job/task ID before polling.
4. Poll/result/cancel/reconcile through the same production lifecycle.
5. Compare observed counts with the offline expected distribution; report
   physical noise/queue/billing caveats rather than a fidelity guarantee.
6. For multi-provider work, declare the estimand (separate strata or fixed
   mixture) before execution and keep weights immutable.

## Evidence to preserve

- Authorization reference (not the secret), provider/device/region, circuit hash,
  compiled layout/hash, shots, seed availability, quote and actual cost.
- Provider acknowledgement, poll timeline, terminal result, cancellation and
  reconciliation records.
- QEA export and any incident/late-billing record.

No live result is present in this repository. Q19/Q20 remain
`LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.
