# Provider Bridge Protocol (Offline Contract)

This document specifies the intended isolation boundary for future IBM Quantum
and AWS Braket adapters. No live adapter, credential use or network submission is
implemented in this release; live tasks are `BLOCKED_EXTERNAL`.

## Protocol shape

1. The engine validates a bound circuit and capability snapshot.
2. Planner constraints (mode, cost, deadline, shots, capability) are checked
   before any bridge call.
3. A bridge receives a versioned, sanitized request containing:
   `bridge_version`, request id, attempt id, circuit hash, lowered program,
   shots/result kind, backend/device id, region reference, timeout seconds and a
   credential reference name. It never receives raw secret values in fixtures or
   logs.
4. The bridge returns status, external id (only if really received), normalized
   capabilities/result payloads, queue/cost metadata with source and timestamps,
   or a typed error. Lost acknowledgements map to `submission_unknown`.
5. Reconciliation uses the attempt/external id with a documented provider
   idempotency contract; otherwise no retry and explicit unknown.
6. Actual cost metadata is stored as a late bill event; no fabricated charges.

## Live gates (not satisfied here)

A live task requires all of: explicit owner authorization independent of this
roadmap, valid credentials supplied out-of-band, a spending reservation/cap,
allowlisted backend/device, region/storage policy, sanitized transport logs, and a
separately recorded certification run. Absence of any item means fail closed.

## Fixtures

`tests/fixtures/provider_contract.json` contains sanitized request/result shapes
for offline parsing and capability diff tests. It contains no tokens, account ids,
buckets or fictitious external job receipts. Adapter SDK versions must be pinned
and verified before implementation; no vendor code or semantic equivalence is
assumed.
