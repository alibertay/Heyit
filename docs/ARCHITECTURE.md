# QRT Architecture

## Purpose

QRT separates program semantics, planning and backend mechanics so that a circuit
can be validated once and executed locally with explainable constraints. It is a
local infrastructure runtime, not a claim of quantum advantage or a hosted
production service.

```mermaid
flowchart TD
    U[CLI / SDK / HTTP] --> V[Validation + policy]
    V --> IR[Typed IR / workflow]
    IR --> A[Analyzer]
    A --> P[Planner + heuristic estimator]
    R[Capability snapshots] --> P
    P --> E[Executor + durable SQLite ledger]
    E --> CPU[Native state vector]
    E --> STAB[Exact Clifford stabilizer]
    E --> EXT[Optional isolated adapters - fails closed]
    CPU --> RES[Typed results + provenance]
    STAB --> RES
    EXT --> RES
```

## Crates and dependency direction

| Crate | Responsibility |
|---|---|
| `qrt-core` | Domain errors, limits, typed IR, expressions, QASM subset, observable/result contracts, canonical hash |
| `qrt-sim` | Complex arithmetic, deterministic RNG, reference state vector, assembly 1q kernel, stabilizer, sampling, estimator |
| `qrt-engine` | Analysis, compiler/lowering, capabilities, backend trait/registry, planner, execution graph, lifecycle, SQLite store, runtime, workers, workflow, QEA, bounded local learning |
| `qrt-cli` | `qrt` binary, JSON envelopes, local HTTP service, benchmarks |
| `qrt-python` | Optional PyO3 bindings; shares the Rust SDK semantics |

Dependencies point inward: core has no backend/IO; sim depends on core; engine
depends on core/sim; clients depend on engine. CUDA, provider SDKs and Python are
optional features. The CPU build does not require CUDA, provider credentials,
Python or network access after dependencies are cached.

## Execution lifecycle

1. Parse/construct typed IR and validate limits/indices/arity/expressions.
2. Bind parameters; resolve a seed; compute canonical hashes.
3. Analyze counts/depth/Clifford/measurement/control structure.
4. Apply conservative compiler passes and, for constrained targets, routing.
5. Planner filters hard constraints (mode, capability, memory, shots, cost,
   deadline, approximation) before scoring. Missing required cost/queue metadata
   fails closed.
6. Revalidate the plan and capability snapshot, execute on the selected backend,
   enforce cancellation/deadline watchdogs, and construct typed provenance.
7. Durably commit events and the result in one transaction; fence stale attempts;
   classify ambiguous submissions for reconciliation rather than blind retry.

## Qubit, amplitude and result ordering

Qubit `k` is state-vector bit `k` (little-endian index). Displayed bitstrings are
`c[n-1]...c[0]` so the character at position `len-1-k` is clbit `k`. The same rule
is in `qrt-core::result::BIT_ORDER` and is tested with asymmetric fixtures.

## Assembly boundary

The numerically hot single-qubit gate update has a hand-written x86-64 SSE2
implementation in `crates/qrt-sim/src/asm_kernel.rs`, guarded by the
`asm-kernel` feature on x86-64. The rest of the runtime remains memory-safe Rust.
Parity tests compare assembly and scalar updates for every target position on
small states. Other architectures and `--no-default-features` use the scalar
path. See `docs/adr/0003-assembly-kernel.md`.

## Concurrency

The local runtime uses bounded synchronous CPU workers and scoped threads, not an
async runtime, because the mandatory workloads are CPU-bound. This avoids an
unmeasured async dependency while preserving cancellation and durable job events.
The HTTP service runs a bounded thread-per-connection loop on loopback and a
bounded in-process worker pool. See `docs/adr/0002-sync-threads.md`.

## Data and provenance

SQLite stores job metadata, immutable events, attempt IDs, reserved/actual cost
and typed result JSON. Results are stored only after validation. Provenance
includes backend, mode, mock flag, input/compiled/plan hashes, seed, completed
shots, timestamps, capability snapshot age and cost source. An ideal simulator
cannot be labelled hardware; a mock cannot appear without explicit allowlisting.

## Execution graph, QEA and local learning

All seven allocation modes share one immutable `ExecutionGraph`/durable parent
path. Children carry target identity, compiled layout, exact shots, seeds and
fenced attempt ids; aggregation rejects incompatible semantics and never pools
ideal and noisy/hardware strata as one ideal truth. QEA records timelines,
actual selected targets, predicted vs observed cost and separate confidence/bias
components without circuit contents or secrets by default.

The HR233 local learning pipeline consumes actual local QEA observations only,
fits small versioned per-target models with time-ordered validation/holdout,
checks OOD/drift/staleness, and is disabled with a deterministic baseline until
an explicit promotion. Shadow decisions never alter a plan; rollback/kill restore
the baseline. Inference can narrow an automatic SINGLE plan to one already
eligible local target, but cannot add an arm, override a hard constraint, spend
money or perform paid exploration. Synthetic, intercepted-provider and
counterfactual evidence is classified separately and refused as production
training data.

## Non-goals in v1

Physical QPU design, pulse control, real-time QEC, arbitrary QASM/QIR support,
universal circuit cutting, Kubernetes, billing, production SaaS and unverified
provider equivalence. Optional GPU/provider work is isolated and fails closed
until independently verified.
