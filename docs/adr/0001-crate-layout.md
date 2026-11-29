# ADR 0001 — Reduced crate layout for v1

Status: accepted, reversible.

## Context

The roadmap proposes separate `qrt-ir`, `qrt-qasm`, `qrt-compiler`, `qrt-backend`
and other crates. The v1 implementation is maintained by a single agent in a short
cycle; unnecessary crate boundaries add build overhead and cross-crate churn
without measured benefit.

## Decision

Use five crates: `qrt-core` (domain/IR/QASM/results), `qrt-sim`, `qrt-engine`
(analysis/compiler/backend/planner/lifecycle/store/runtime/workflow/workers),
`qrt-cli`, and optional `qrt-python`. Modules within `qrt-engine` preserve the
dependency direction and can be split when a real boundary or feature flag
requires it.

## Alternatives

- Full proposed split: more Cargo manifests and duplicated type imports; no
  measured isolation benefit in v1.
- Single crate: would couple the math kernel to SQLite/CLI and make CPU-only
  feature isolation harder.

## Reversal condition

Split `qrt-ir`, `qrt-qasm`, `qrt-backend` or `qrt-adapters` when an external
adapter needs a stable standalone API, compile times become a measured problem,
or a feature boundary cannot be enforced by modules/features.
