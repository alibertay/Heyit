# Provider Onboarding Runbook (Owner-Controlled)

This runbook is for a human owner/customer. The QRT agent/release profile never
executes the live phases and never reads provider credentials.

## 0. Preconditions

- QRT version with Q11â€“Q18 evidence (`artifacts/reports/providers_*.json`).
- Pinned SDKs in an isolated environment:
  Qiskit 2.6.2, Aer 0.18.4, qiskit-ibm-runtime 0.52.1,
  amazon-braket-sdk 1.128.2, boto3/botocore.
- A local JSON provider configuration (never commit it): copy
  `examples/providers.example.json`, fill only references and placeholders.
- Credentials live in environment variables named by `credential_ref`; never
  place values in JSON, shell history, logs or tickets.

## 1. Offline validation (no auth, no network)

```bash
python -m qrt_providers.bridge < request.json       # optional direct check
qrt provider doctor --config ./providers.json
qrt provider plan examples/bell.qasm --provider ibm-quantum \
    --config ./providers.json --offline-fixture <target-fixture> --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum \
    --config ./providers.json --offline-fixture <target-fixture> --shots 100
```

Expected evidence: `OFFLINE_CONTRACT_VERIFIED`, cost `UNKNOWN` (not zero),
execution `offline_fixture_simulation_not_hardware`, no credentials read.

## 2. Owner authorization document

Create an authorization JSON (outside source control):

```json
{
  "owner": "name-or-team",
  "credential_env": "QRT_IBM_TOKEN",
  "device_allowlist": ["<user-selected-device>"],
  "max_cost_microusd": 1000,
  "allow_live": true,
  "expires_unix": 1900000000
}
```

Rules enforced by the harness:

- `allow_live` must be true; expiry must be in the future.
- The referenced environment variable must exist at run time.
- The selected device must be allowlisted.
- The cost ceiling must be positive and conservative.
- Braket additionally requires region, device ARN and an existing S3 bucket and
  prefix; QRT never creates a bucket.
- Ambiguous submission is not retried. Reconcile by attempt id/ARN only.

## 3. Read-only live discovery (owner only)

```bash
python -m qrt_providers.live_certification \
  --provider ibm-quantum --phase discovery --arm-live \
  --authorization ./authorization.json \
  --fixture ./fixture.json --evidence ./evidence_discovery.json
```

The harness validates gates, calls only the official read-only discovery APIs,
and records `LIVE_DISCOVERY_COMPLETED` with sanitized device/backend metadata.
The repository tests never execute this phase.

## 4. Tiny armed submission (owner only)

```bash
python -m qrt_providers.live_certification \
  --provider ibm-quantum --phase submit --arm-live \
  --authorization ./authorization.json \
  --fixture ./fixture.json --shots 10 --evidence ./evidence_submit.json
```

This phase performs one tiny armed submission through the production adapter
when all gates pass. Before any call verify:

- [ ] provider configuration has `live: true` only for the intended provider;
- [ ] `allow_live_qpu: true` is intentional;
- [ ] credentials are exported only in the owner shell;
- [ ] device/region/instance and S3 destination are approved;
- [ ] spend ceiling and expected charge are explicit;
- [ ] logs/IPC will not be committed;
- [ ] the run is not part of release CI.

After the call preserve: attempt id, provider job/task id (sanitized as needed),
status transitions, usage/billing metadata, cancellation outcome and the
evidence JSON. A provider-side receipt is the only valid proof of live
execution. Offline tests never claim `LIVE_VERIFIED`, `IBM_LIVE_VERIFIED` or
`BRAKET_LIVE_VERIFIED`.

## 5. Refusal and rollback

- Default `qrt provider submit` is a dry run.
- Missing authorization/credentials/allowlist/cost/known price â†’ typed refusal.
- A failed hardware path never falls back to simulation.
- Unknown submissions stay `submission_unknown` until reconciled.
- To stop: do not resubmit; cancel only through the provider API and record that
  cancellation is a request, not a guarantee of no billing.

## 6. Reporting

Record exactly one of:

- `IBM_ADAPTER_IMPLEMENTED` / `IBM_OFFLINE_VERIFIED` (this repository);
- `IBM_LIVE_NOT_RUN_NO_AUTHORIZATION` until an owner run produces real evidence;
- the analogous Braket states.

Never fabricate IDs, account names, buckets, prices or receipts.

