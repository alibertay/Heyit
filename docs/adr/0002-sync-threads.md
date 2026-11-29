# ADR 0002 — Synchronous bounded workers instead of an async runtime

Status: accepted, reversible.

## Context

QRT v1's mandatory workloads are CPU-bound local simulations, SQLite lifecycle
operations and a loopback service. The roadmap mentions Tokio for orchestration,
but adding an async runtime introduces a large dependency and subtle blocking
hazards around CPU kernels and SQLite without a measured need.

## Decision

Use scoped OS threads, bounded queues backed by a mutex/condvar, atomics for
cooperative cancellation, and a thread-per-connection loopback HTTP server with a
connection cap. Deadlines use a polling watchdog around backend execution. The
SQLite connection is serialized behind a mutex.

## Alternatives

- Tokio + async SQLite/queries: unmeasured complexity; CPU kernels would need
  spawn_blocking anyway.
- Unbounded thread-per-job: allows resource exhaustion.

## Evidence

Engine tests cover two-worker completion, memory/cost reservations, queue
backpressure, cancellation, shutdown, deadline timeout and restart classification.
The service is explicitly local/single-user; this is not a production scheduler.

## Reversal condition

Adopt Tokio when a verified remote-worker or provider API requires high-concurrency
network orchestration, and migrate lifecycle operations behind a tested async
facade without duplicating semantics.
