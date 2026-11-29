# QRT — Autonomous Quantum Runtime Engineering Roadmap

> **This document is the execution contract for the implementation agent.** It is not a suggestion list, a request for another plan, or a prompt to ask the owner questions. Implement the project, operate the engineering harness, collect evidence, and continue until the release gates are satisfied or all remaining work is demonstrably externally blocked.

- Document version: 1.0 | 2026-11-28
- Working product name: QRT (Quantum Runtime); provisional, no trademark claim.
- Target: a working, reproducible, open-source-ready v1.0 local runtime, with independently gated GPU, cloud-QPU and distributed capabilities.
- Default language: Rust; Python SDK and independently implemented Python oracle tooling.
- Owner involvement: **none required during implementation**. Do not ask for confirmation, credentials, hardware, design decisions, or routine permission. Respect the actual execution environment's authorization boundaries; absence of permission is not permission.
- This document describes planned work, not an existing implementation or verified performance result.

## 0. Read this first: agent operating contract

### 0.1 Mission

Build a provider-neutral, constraint-aware quantum execution runtime. The user supplies a circuit or a typed quantum/classical workflow, a target result, and execution policy. QRT validates, analyzes, plans, executes, reconciles and returns results with provenance. It may select an appropriate local classical simulation method, GPU simulator, or explicitly authorized external QPU. It may adapt the number of observations and execution plans when semantics permit. The differentiator to investigate is **explainable, uncertainty-aware adaptive planning under correctness, budget and resource constraints**, not another vendor API wrapper.

A useful end state is an installable CLI and Python SDK, a native Rust simulator, multiple backend implementations, a measurable planner, safe execution lifecycle, documented capabilities, reproducible experiments and an optional self-hosted service. The implementation must be useful without access to paid resources.

### 0.2 Non-negotiable execution rules

1. Inspect the current repository and environment before writing code. Preserve unrelated existing files and uncommitted owner changes. If the repo is empty, initialize a Rust workspace in it; if no repo is provided, create `quantum-runtime/` in the current writable workspace. Never overwrite this contract. Copy it to `docs/ROADMAP.md` if needed.
2. Make reasonable reversible decisions independently. Record decisions as ADRs with alternatives, assumptions, evidence and reversal conditions. Prefer the simplest design that satisfies a measured need. Do not add a service, abstraction, dependency or language merely because this roadmap mentions a future capability.
3. Operate offline/local by default. No paid cloud job, live QPU submission, external billing, account creation, infrastructure provisioning, public release, remote push or destructive operation without pre-existing explicit authorization. Even if credentials happen to exist, do not use them for external writes automatically. Never search for, print, commit, transmit or fabricate secrets. No privilege escalation, permission bypass, or disabling security checks to finish. Network for ordinary public dependency/reference retrieval only when available and authorized.
4. Implement, test, inspect, repair, document and move on. Do not return another plan in lieu of code. Do not stop after a milestone merely to report status. Persist state so another session can resume. If context is about to run out, save evidence and the exact next action, then use the host's continuation mechanism if available. Do not pretend the agent can run indefinitely across host-imposed limits.
5. Do not silently weaken tests, thresholds, semantics, safety policies, feature definitions, or historical results to obtain green. A flaky failure is a failure until characterized. Do not mark a skipped, simulated or mocked integration as hardware-verified. Distinguish implemented, runnable, externally verified and commercially validated.
6. Do not claim quantum advantage, novel science, fidelity guarantees, real hardware execution, or benchmark wins without appropriate evidence. A simulator is not a QPU. Cost estimates are not charges. Sample uncertainty is not hardware bias. Provider abstractions are not equivalent semantics by default.
7. Use the harness, not conversational memory, as the source of progress truth. Every completed task must have code/docs, acceptance criteria, command results and evidence. If there is no evidence, it is not DONE.
8. If an external dependency is unavailable, make the remaining implementation and contract tests work with local substitutes; mark real integration `BLOCKED_EXTERNAL` and keep progressing. Never create fake live receipts, fake test logs, dummy methods that succeed, or credentials. Runtime calls for unavailable capabilities must fail closed with typed errors.
9. No uncontrolled retry loops. Up to three targeted repair cycles for the same failure before root-cause triage. After triage, choose a new evidence-based strategy or classify the blocker. External blockers do not block independent tasks. Internal correctness failures cannot be waived by calling them external.
10. Do not merge, tag public releases, or deploy externally merely to satisfy a roadmap checkbox. Local commits and local candidate artifacts are sufficient. Follow the actual execution environment's safety restrictions.

### 0.3 Decision hierarchy

Safety and semantic correctness > reproducibility and scientific validity > hard resource constraints > performance > convenience > architectural ambition. When an instruction conflicts with current verified facts, actual tool permissions, or an upstream contract, record the discrepancy and choose the conservative implementation. The mandatory local release scope cannot silently shrink; optional experimental work may be bounded or deferred with evidence and a documented reason.

### 0.4 Definition of done (DoD)

Each task has explicit verification. In addition, every DONE task must have:

- relevant implementation and/or documentation, no production stub disguised as implementation;
- positive, negative and edge-case tests as applicable;
- unchanged existing contracts or an explicit versioned migration;
- formatting, lint and affected tests passing;
- a recorded command, exit code, commit/tree hash, environment and evidence path;
- no untriaged high-severity correctness, security, or cost exposure introduced;
- an update to the task ledger and a local commit if Git is usable (otherwise record a patch/tree hash and reason).

Completion is not the same as successful verification of every optional environment. A release may be `LOCAL_RELEASE_READY` while hardware and external deployment remain blocked. Never call it a fully hardware-validated v1.0 if that is not true.

## 1. Product definition

### 1.1 Problem and value

Quantum workloads are not interchangeable with classical processes. Devices have differing supported gates, qubit connectivity, noise, access policies, cost models, queue delay and result semantics. Classical simulation methods also have radically different memory and runtime behavior. Researchers and developers should not need to implement resource discovery, compatibility checking, estimation, routing, retry safety, experiment provenance and scheduling separately for each application.

QRT exposes a single execution contract and handles these concerns. A developer can ask for a fast local simulation, a real-device experiment on an explicitly selected backend, a fixed-shot distribution, or an expectation estimate under a statistical error target. QRT provides an auditable explanation of its choice and returns the actual execution provenance.

### 1.2 Primary users and jobs to be done

| User | Job | Measurable value hypothesis |
|---|---|---|
| Quantum algorithm developer | Execute and debug a portable circuit locally | Correct results, fewer backend-specific changes |
| Research lab | Compare simulators and available devices with repeatable workloads | Reproducibility, consistent evidence and normalized results |
| Hybrid algorithm engineer | Run many parameterized circuits and control sampling effort | Lower measured cost/time at equivalent statistical quality |
| HPC/enterprise infrastructure team | Manage compute resources behind a common contract | Policy enforcement, traceability, recovery, quotas |
| Quant/chemistry researcher | Evaluate a quantum algorithm without building execution infrastructure | Reliable experiments and fair classical baselines |

No claim is made that the target applications beat classical algorithms. QRT is infrastructure, not a financial optimizer or drug discovery application by itself.

### 1.3 Scope and non-goals

**Mandatory local release**: native reference and optimized CPU state-vector execution, exact Clifford stabilizer path, supported OpenQASM 3.0 subset and typed IR, validated local planning and resource reservations, local crash-recoverable job lifecycle, seeded reproducibility, CLI, Python SDK, typed sampler and expectation results, adaptive sampling with statistically valid stopping, parameterized hybrid workflow example, local server and multi-worker demonstration, benchmarks and safety documentation. A real GPU is not required for the local release.

**Extended implementation**: GPU adapter (prefer NVIDIA cuStateVec via isolated bridge), IBM Quantum Compute and AWS Braket adapters with contract tests, capability discovery, noise-aware metadata and explicit live gates; offline replay and multi-backend orchestration; optional approximate tensor network adapter and optional QIR import experiment; distributed classical workers, not distributed physical qubits.

**Out of scope for v1**: physical QPU design, pulse-level control, real-time QEC decoder, new quantum programming language, full OpenQASM/QIR compatibility, arbitrary quantum state migration, universal circuit cutting, quantum networking, guaranteed accuracy of noisy hardware, Kubernetes operator, billing marketplace, hosted production SaaS, unsupported provider equivalence. Document these as future research only. Do not implement fake versions to fill a roadmap.

### 1.4 Architecture in one picture

```mermaid
flowchart TD
    U[CLI / Rust API / Python SDK / HTTP] --> V[Validation + policy]
    V --> IR[Versioned IR + workflow DAG]
    IR --> A[Analyzer + capability matching]
    A --> P[Planner + estimator + policy constraints]
    R[Backend registry + calibration snapshots] --> P
    P --> E[Executor + durable job ledger]
    E --> CPU[Native CPU statevector / stabilizer]
    E --> GPU[Optional GPU bridge]
    E --> REM[Optional provider adapters]
    E --> RES[Typed results + provenance]
    RES --> F[Evaluation + telemetry]
    F --> P
```

The public API and IR are distinct from physical backend instruction sets. The planner must not own a backend implementation. Provider-specific types stay behind adapter boundaries. No active quantum state transfer is implied. A plan can change only at permitted independent circuit, batch, shot or workflow boundaries.

## 2. Architecture and repository conventions

Use a Rust workspace and pin the toolchain actually tested, not an unverified version. Prefer stable Rust, edition 2024 when supported, otherwise document the choice. Commit `Cargo.lock` for the runnable product, a Python lock or pinned requirements for development, and a dependency/license inventory. Use Tokio for asynchronous orchestration, serde for versioned payloads, clap for CLI, tracing for structured diagnostics, a bounded CPU pool (Rayon or equivalent), and SQLite for durable local lifecycle if justified. No database dependency for the math kernel.

Initial structure (adjust only through ADR; start small, split crates when boundaries become real):

```text
quantum-runtime/
  Cargo.toml / Cargo.lock / rust-toolchain.toml
  README.md / LICENSE / SECURITY.md / CONTRIBUTING.md / AGENTS.md
  crates/
    qrt-core/         # domain types, errors, result contracts, validation
    qrt-ir/           # circuit and workflow IR; versioned encoding
    qrt-qasm/         # explicitly supported OpenQASM 3 subset
    qrt-sim/          # reference, state-vector, stabilizer
    qrt-backend/      # backend trait, capabilities, mocks, local adapter
    qrt-compiler/     # verified semantic-preserving passes, lowering
    qrt-planner/      # analyzer, estimates, constraint solver, policy
    qrt-runtime/      # orchestration, lifecycle, reservations, durable store
    qrt-cli/          # qrt binary
    qrt-server/       # optional HTTP API, worker coordination
    qrt-python/       # PyO3 bindings; optional build
    qrt-adapters/     # isolated optional provider / GPU bridges
  python/qrt/        # packaging and examples if needed by PyO3
  examples/          # circuits and hybrid examples
  tests/fixtures/    # golden IR, malformed files, provider contracts
  tests/oracle/      # independent differential tools, pinned deps
  benches/           # micro + end-to-end + planner experiments
  harness/           # portable Python runner, task ledger, experiment configs
  docs/              # roadmap, ADRs, specs, runbooks, reports
  artifacts/         # local generated evidence; ignored except curated summaries
  .github/workflows/ # local-equivalent CI, no deployment or paid provider calls
```

Dependency direction: core <- IR <- parser/compiler/sim; backend interface depends on core/IR; planner depends on capabilities and IR, not concrete providers; runtime composes planner and backend; CLI/SDK/server are clients. No cycles. Feature flags isolate CUDA, Python and provider dependencies. CPU-only build must never need CUDA SDK, cloud SDKs, Python, or internet after dependencies are cached.

Use stable domain types: `Circuit`, `Instruction`, `Gate`, `Parameter`, `Observable`, `ExecutionRequest`, `ExecutionPolicy`, `BackendCapabilities`, `ExecutionPlan`, `JobId`, `JobState`, `ExecutionResult`, `Provenance`, `RuntimeError`. Newtype IDs and units where useful; avoid untyped JSON inside the core. Every public method documents units, failure modes, cancellation semantics and limits. Prefer safe Rust; isolate and document any `unsafe` FFI or SIMD, with parity tests and safety rationale.

## 3. Semantic specification (before implementation)

### 3.1 Circuit and bit order

- State-vector amplitude index `i` uses qubit `q[k]` as bit `k` (little-endian indexing). A two-qubit X on q[0] gives index 1; on q[1] gives index 2. Display bitstrings `c[n-1]...c[0]`; document all mappings and use asymmetric tests.
- Initial quantum state is `|0...0>`; classical bits initialized to zero. A shot starts from the same specified initial state and resets per-shot classical memory. Mid-circuit measurement projects state and may affect later operations. No implicit measurement; define exactly which output bits are read. For sampling, explicit terminal measurement or a documented explicit `measure_all` operation is required. Estimator inputs must not silently add terminal measurements to unitary preparation IR.
- Support X, Y, Z, H, S, Sdg, T, Tdg, RX/RY/RZ, CX, CZ, SWAP, measure, barrier and eventually reset/conditional on a supported classical bit. Specify matrices (including angle units, sign, global-phase convention), argument ordering, arity and parameter rules. Add `id` as a no-op if useful. Non-finite angles, bad indices, repeated gate operands and invalid measurement destinations are errors.
- Use complex f64 by default, finite amplitudes, norm checks in test/debug boundaries. f32 is optional and clearly labeled. Compare states up to a global phase only where physically appropriate; controlled operations require care, since a relative phase cannot be discarded. Never ignore per-branch phase in compiler transformations.
- IR includes schema version, qubit/clbit declarations, parameter definitions, instruction source spans (optional), bounded classical control and canonical encoding/hash. Do not hash nondeterministic map order or platform-specific float strings. Normalize finite values, including negative zero, as documented. Reject unknown required version fields or incompatible versions; no silent truncation.
- No arbitrary untrusted code evaluation. File size, AST depth, gate count, qubit count, shots, DAG nodes and expansions have configurable safe caps. Avoid arithmetic overflow; use checked shifts/multiplication before allocating. Reject unsupported grammar constructs with source diagnostics rather than approximating them.

### 3.2 Simulator semantics

Reference state-vector implementation must be straightforward and independently testable: each 1-qubit gate updates pairs separated by `2^k`, each 2-qubit gate updates four-amplitude groups with explicit operand order. Never build an entire 2^n x 2^n matrix for production. Initial resource estimate at least `16 * 2^n` bytes for complex128 plus scratch, output, alias table and concurrency overhead. Reserve memory before allocating. Local jobs exceeding limits fail early. Terminal-only sampling may evolve once and sample repeatedly; mid-circuit measurement, reset or feed-forward require trajectory/shot-correct execution unless a proven equivalent optimization exists.

Stabilizer path supports only a certified Clifford subset (H, S, Sdg, X/Y/Z, CX, CZ, SWAP, Z measurements and validated extensions). Classify conservatively; T or arbitrary rotations must be rejected, not approximated. Optional Clifford angle recognition requires exact canonical handling and tests, otherwise omit. Tableau algorithm must preserve sign/phase and measurement behavior. Compare to the independent state-vector oracle for small cases and use large analytical stabilizer families.

### 3.3 Result types and quality semantics

- `Counts`: integer nonnegative counts, sum equals actual completed shots; bit width, mapping, backend type and execution model included.
- `Expectation`: Pauli observable or weighted Pauli sum, estimate, uncertainty method, interval, confidence level, effective sample count, bias caveat and whether statistical assumptions apply. Exact simulator results use an explicit exact mode (floating-point numerical tolerance still applies), not fabricated shot statistics.
- `StateVector`: local-only optional result, bounded size, no QPU state-vector promise. Do not return full states by default.
- `Provenance`: requested and selected backend, mode (ideal/noisy simulation or hardware), input hash, compiled artifact hash, compiler and runtime versions, capability snapshot age, seed/seed scheme where supported, timestamps, completed shots, approximation settings, calibration IDs if available, measured or estimated provider cost with source/time, termination reason and plan revisions.
- Sampling distributions from different physical devices, calibrations or noise models are not pooled as if identically distributed. Pool only explicitly compatible homogeneous batches under stated assumptions. Otherwise preserve strata and use a justified estimator or report separate results. Never silently substitute an ideal simulator for requested hardware.
- A statistical CI covers sampling variation under its stated assumptions; does not certify closeness to ideal quantum output. Fidelity is not observable for arbitrary states from ordinary computational-basis counts. Do not expose generic `min-fidelity` as a hard guarantee in v1. Proxy estimates must be labeled; unknown quality remains unknown.

### 3.4 Execution policy and plan

Default is local simulation, zero external spend, no remote network execution. Requests declare `mode = simulation | hardware | either` and optional backend allowlist, max wall deadline, memory cap, max shots, max provider spend (integer microcurrency units or exact decimal; no float money), confidence/error target where supported, explicit approximation and fallback policies. Hard constraints precede scoring. Missing critical cost or capability information makes a backend ineligible for a hard-constrained request; unknown queue times are reported, not guessed to meet a deadline. Local provider fees of zero do not imply zero electricity or equipment cost.

A plan consists of canonical program hash, backend identity, method, compilation steps, resource estimate (point and interval/unknown), reservation, supported result semantics, decision reason, ranked alternatives with rejection reasons, expiration/snapshot version and an execution strategy. The plan operation is pure/read-only: it must not submit jobs or incur costs. An executable plan is revalidated before use. No silent relaxation of a hard constraint. Deadlines are enforced locally for waiting/dispatch; external execution or billing may continue after timeout and must be reconciled. Do not guarantee external cost/deadline bounds unless the provider contract and worst-case reservation support them.

### 3.5 Job lifecycle and financial safety

```text
created -> validated -> planned -> queued -> submitting -> running -> succeeded
                         |         |          |            |         
                         +-------> failed / cancelled / timed_out (where valid)
                                              |
                                              +-> submission_unknown -> reconciled
```

Define a real transition table, including cancellation_requested, partial results, unknown status, restart and late provider receipts. Terminal states are monotonic except explicit reconciliation events that retain history (do not overwrite). Durable events precede dispatch; maintain unique job/attempt IDs, request fingerprint, external ID, reserved budget and actual charge if available. Never blindly retry an ambiguous external submit. For providers supporting idempotency, use documented tokens with matching request identity; otherwise stop and reconcile using available metadata or mark unknown. Do not invent idempotency. Poll/read retries are bounded, jittered and respect provider limits. A local cancellation token, worker timeout and memory release must be tested. External cancellation is best-effort; release money reservations only when safe. Limit output size, logs, subprocess privileges and remote response sizes.

## 4. User experience and target interfaces

These are target contracts, not claims that commands already exist. Implement them or record explicit compatible syntax in ADRs and update docs/tests together.

```bash
qrt --version
qrt doctor                         # capability and environment diagnostics; no secrets
qrt backends list --json
qrt analyze examples/bell.qasm --json
qrt plan examples/bell.qasm --shots 10000 --mode simulation --json
qrt run examples/bell.qasm --shots 10000 --backend auto --seed 42 --json
qrt run examples/bell.qasm --backend local-statevector --shots 1000
qrt estimate examples/bell.qasm --observable ZZ --shots 1000
qrt estimate examples/bell.qasm --observable ZZ --abs-error 0.02 --confidence 0.95 --max-shots 50000
qrt jobs list --json
qrt jobs get <job-id> --json
qrt jobs cancel <job-id>
qrt benchmark --suite quick --output artifacts/benchmarks/quick.json
qrt serve --listen 127.0.0.1:8080
```

CLI should use stable machine-readable JSON envelopes, human-readable stderr diagnostics, documented exit codes for invalid input, unsupported capability, budget rejection, timeout, cancellation, unknown submission and internal errors. Avoid leaking traces or credentials. `--seed` means reproducible local PRNG under documented runtime version, not reproducible hardware randomness. `--backend auto` never overrides `--mode`. Unavailable optional features return precise actionable diagnostics.

Bell example:

```qasm
OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
```

Expected ideal sampling: only `00` and `11`, with probabilities 1/2 each. Separate preparation-only example for expectation calculation; do not strip measurements silently.

Python target:

```python
from qrt import Runtime, Circuit, Policy, Pauli

rt = Runtime.local()
c = Circuit(2).h(0).cx(0, 1)
r = rt.sample(c.measure_all(), shots=10_000, seed=42,
              policy=Policy(mode="simulation", max_provider_cost_usd="0"))
print(r.counts, r.provenance.backend)

estimate = rt.expect(c, Pauli("ZZ"), abs_error=0.02,
                     confidence=0.95, max_shots=50_000)
print(estimate.value, estimate.interval, estimate.stop_reason)
```

The SDK must use the same Rust semantics as CLI, release the GIL around long native execution, validate types and expose typed errors. Avoid duplicate quantum math in production Python; the independent oracle is intentionally separate. Support a Rust API as first-class, and HTTP only after the local core works.

## 5. Autonomous engineering harness — implement this first

### 5.1 Harness artifacts

Create these as actual working tooling, not prose-only files:

```text
AGENTS.md                         # concise agent rules; points here and to ledger
harness/tasks.json                # full task graph with stable IDs and dependencies
harness/run.py                    # stdlib Python entrypoint, cross-platform where possible
harness/config.json               # test/bench budgets, allowed environments, seed sets
harness/schemas/                  # versioned task and report schemas
harness/tests/                    # tests of the harness itself
.harness/state.json               # atomic checkpoint (or tracked status snapshot)
docs/STATUS.md                    # human-readable status derived from ledger
artifacts/runs/<run-id>/          # stdout, stderr, evidence.json, environment.json
artifacts/reports/                # certification and research output
```

Use a version-controlled task graph and concise curated evidence summaries. Large logs/results can be ignored in Git but must remain locally accessible. Ignore secrets, virtual environments, target directories, sqlite runtime files and credentials. A sanitized redaction mechanism is mandatory. Do not indiscriminately dump process environment variables. Store timestamps in UTC, paths relative to repo, toolchain versions, OS/CPU/RAM/GPU facts available without privilege, commit/tree hash, seeds, command argv, timeout, exit code, durations and log hashes. Write ledger atomically. Never execute commands read from untrusted provider data or untrusted markdown.

### 5.2 Required harness commands

```bash
python3 harness/run.py doctor
python3 harness/run.py validate-ledger
python3 harness/run.py next
python3 harness/run.py check --task H01
python3 harness/run.py verify --profile quick
python3 harness/run.py verify --profile full
python3 harness/run.py verify --profile release
python3 harness/run.py report
python3 harness/run.py resume
```

Additional `verify --profile gpu`, `provider-contract`, `oracle`, `security`, `distributed`, `bench` are appropriate once implemented. `resume` emits the next eligible task and evidence; the implementation agent performs coding/repair and invokes checks. The harness is an actual deterministic verification/ledger engine, not a magic self-coding script. If the host provides a permitted autonomous agent runner, it can loop over `next`; do not require an external LLM key, billing account or unsafe shell auto-approval to run it.

### 5.3 Ledger contract

Each task record contains at least:

```json
{
  "id": "S01",
  "title": "Native reference state-vector",
  "depends_on": ["I01"],
  "scope": "mandatory-local",
  "status": "TODO",
  "acceptance": ["X maps q0 to index 1"],
  "checks": [],
  "attempts": 0,
  "evidence": [],
  "blockers": [],
  "last_commit": null,
  "next_action": null
}
```

Allowed statuses: `TODO`, `IN_PROGRESS`, `FAILED`, `DONE`, `BLOCKED_EXTERNAL`, `DEFERRED_EXPERIMENTAL`. Only optional tasks can be deferred; mandatory tasks with genuine environment blockers remain blocked and prevent `LOCAL_RELEASE_READY` if no equivalent verified path exists. Distinguish feature implementation from live verification with separate task IDs. Validate graph acyclicity, unique IDs, existence of deps, nonempty acceptance, and evidence for DONE. On resume, inspect unclean tree and in-progress record; rerun stale checks after relevant changes. Release gate reruns from the final tree. Do not consider missing tools a PASS. A check can be PASS/FAIL/SKIP/BLOCKED with reason; mandatory release checks must pass, not skip. Ledger dependency resolution must never deadlock silently. Report all blocked dependency chains.

### 5.4 Agent loop (repeat until terminal condition)

```text
inspect repo / restore checkpoint
run doctor + ledger validation
while an eligible unfinished task exists:
    choose earliest dependency-ready mandatory task, then optional task
    set IN_PROGRESS; record intent and initial tree
    inspect relevant upstream spec; write tests / implementation
    run focused checks with bounded resources
    if failure: capture minimal reproduction; classify; repair; rerun
    if recurring failure: independent review / alternative method / reduce optional complexity
    run acceptance + relevant regression checks
    review diff for semantics, security, cost, API and overengineering
    if passing: record evidence; update docs and ledger; commit locally
    else: record real failure/blocker; proceed with independent work
    periodically run full suite; invalidate affected earlier evidence on changes
run release gate, independent clean-room review, repair actionable findings
rerun final gate; generate final status and handoff
```

Review means run a separate reviewer/subagent if the host supports it; otherwise make an explicit fresh review pass against diff, tests and specification. Never fabricate independent review. Reviewer may not weaken acceptance without documented scientific evidence and explicit versioned ADR. Include `harness/tests` for invalid DAGs, corrupted checkpoints, stale evidence, nonzero exits, timeout, blocked deps and report integrity. Test that deliberately failing checks make the gate fail.

### 5.5 Check profiles and resource caps

Quick: formatting, selected unit/integration tests, harness self-tests; target minutes not hours. Full: CPU workspace tests, doctests, lint (`cargo clippy --workspace --all-targets -- -D warnings` for applicable features), oracle, properties, failure injection, CLI/SDK E2E and security checks. Release: full plus clean rebuild, packaging/install smoke, local distributed smoke, benchmark reproducibility, compatibility snapshots, docs and final audit. Do not pass `--all-features` blindly if mutually exclusive or CUDA-only; define explicit feature matrix and test build behavior with missing native libraries. CI runs the same harness commands with pinned environment. Bound test concurrency and child process timeouts; use `available_parallelism` and actual memory/cgroup limits. Default quick oracle 100 deterministic cases; full 1,000+ small circuits across families; expanded stress 10,000 if budget permits. Default full local test/benchmark working memory cap <= min(50% detected available RAM, configured cap), with conservative fallback 512 MiB if unknown. Do not run host-stressing allocation or long soak without caps. Use injectable clock/seed for deterministic tests.

## 6. Task graph — implement in dependency order

The IDs below are canonical. Populate `harness/tasks.json` with every ID, dependency, scope and acceptance. For each ID, define exact automated commands as soon as corresponding code exists. `M` = mandatory local; `E` = extended implementation/contract (complete when environment allows); `L` = separately gated live; `R` = bounded research. E does not mean optional to ignore: attempt all feasible work after M, and report unsupported environment clearly. L must never trigger unapproved network writes. R requires an experiment/report rather than a positive result.

### Phase H — bootstrap and contracts

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| H01 / none / M | Inspect environment, repo, toolchain, disk, RAM and optional CUDA. Create workspace and `.gitignore`, pin available tested Rust/Python. | Doctor report sanitized; clean CPU `cargo check`; original files preserved; explicit availability flags. |
| H02 / H01 / M | Implement task ledger, runner, profiles, evidence and resume. | Self-tests show fail-closed, atomic checkpoints, valid DAG, exact next action, command timeouts. |
| H03 / H02 / M | Define public semantic specs, architecture ADRs, license proposal, security model and compatibility matrix. | `docs/spec/` covers sections 2–3; versioned policy and error definitions; harness validates mandatory docs. Apache-2.0 is proposed for new code only, retain existing license if present and audit third-party licenses. |
| H04 / H02 / M | Add CI and dependency checks, lockfiles, MSRV, license inventory, reproducible build instructions. | Local equivalent executes; CPU build independent of CUDA/provider credentials; dependency advisories checked with available DB, stale/unavailable DB explicitly reported. |

### Phase I — IR, program validation and front end

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| I01 / H03 / M | Implement typed circuit, indices, gates, parameters, measurement, errors, checked limits. | Invalid indices/arity/nonfinite angles fail; no overflow; unit tests for bit order, source spans and empty input policy. |
| I02 / I01 / M | Versioned canonical serialization, stable hash, fixtures and schema. | Roundtrip and golden bytes/hash; unknown major version rejected; malformed input fuzz/property tests. |
| I03 / I01 / M | Implement OpenQASM 3.0 supported subset parser/lowering. Use existing vetted parser if semantics and licensing fit; else bounded parser. | Bell/GHZ/rotation examples; declarations, literal indices, supported expressions incl pi, measurement assignment and scalar forms as documented; unsupported syntax reports line/column; no arbitrary include loading. |
| I04 / I03,I02 / M | QASM exporter and parameter binding; canonical diagnostics, exact support matrix. | Supported IR↔QASM roundtrip preserves semantics; unsupported loops/custom gates/dynamic constructs fail explicitly unless implemented; binding missing/extra parameters has defined behavior. |
| I05 / I01 / M | Typed sampler, Pauli observable, weighted sum, expectation and provenance contracts. | JSON schema/golden tests; reject mismatched width, invalid counts, invalid confidence and mixed semantic modes. |

### Phase S — native simulation kernel

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| S01 / I01 / M | Simple independent Rust reference state-vector kernel, complex f64 and all required gate matrices. | Analytic X/Y/Z/H/phase/rotation/CX/CZ/SWAP tests, asymmetric indices; Bell/GHZ; normalization; inverse identity and global-phase-aware comparison. |
| S02 / S01,I05 / M | Terminal sampling, deterministic RNG stream, output mapping, exact probabilities/expectation. | Counts sum; zero-probability outcomes absent; deterministic seed for fixed version; probabilities analytic; expectation X/Y/Z and Pauli strings verified. |
| S03 / S02 / M | Mid-circuit collapse, reset and one-bit conditional IR if supported; no premature terminal-sampling optimization. | Teleportation-style feed-forward fixture, repeated measurement consistency, reset tests, independent oracle parity; unsupported backend rejects. |
| S04 / S01,H04 / M | Independent Python oracle: NumPy matrix application for small circuits plus pinned Qiskit Statevector/Aer comparison where available. | Oracle code does not reuse Rust kernel; deterministic generated circuit corpus, fixture provenance, mismatches minimized. Mandatory independent oracle must run; if Qiskit unavailable use independent analytical/NumPy coverage and record separate Qiskit gate blocked, not passed. |
| S05 / S02,S03,S04 / M | Optimized native CPU kernel with in-place operations, specialized gates, bounded parallel execution, threshold based on benchmark. | Differential tests vs reference, serial/parallel, boundary qubits; no overhead regression uninvestigated; no full matrix allocation; no unsafe without review. |
| S06 / S01,S04 / M | Implement exact Clifford tableau stabilizer backend with phase-aware updates and Z measurement. | 1,000 seeded small Clifford comparisons; X/Y eigenstates, GHZ and random Clifford; 100+ qubit analytically verifiable circuits; non-Clifford fail closed. |
| S07 / S05,S06 / M | Resource estimators, checked allocation, memory reservations, cancellation and output caps. | Test oversized n without allocation; concurrency reservations never exceed budget; cancellation releases memory; peak measured and model conservatively bounded on chosen corpus. |
| S08 / S05,S06 / E | Optional density/noise or trajectory simulator adapter using Aer or vetted library, explicit model and seed. | Analytic bit-flip/depolarizing cases; ideal vs noisy provenance; do not present noise model as calibrated hardware without data. |

### Phase C — analyzer, compiler, capability model

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| C01 / I02 / M | Circuit analysis: qubit/clbit count, gates, dependency depth, 2q count, Clifford eligibility, measurement/control, parameterization and resource needs. | Known-depth parallel/sequential examples and dynamic conservative estimates; exact counts. |
| C02 / I02,S04 / M | Compiler pass framework, identity and inverse cancellation, safe commuting only if proven, optional single-qubit fusion. | Original vs optimized states/results, random seeded differential tests; phase-sensitive and controlled-gate regressions; no transform crosses measurement/reset/barrier/control unsafely. |
| C03 / C02 / M | Backend lowering to supported gate set with explicit decomposition rules; layout/routing for simple connectivity fixtures or use provider-native transpiler. | Line topology nonadjacent CX, direction/layout and bit remap tests; compare original vs lowered semantics after mapping; unsupported features rejected. |
| C04 / I05,C01 / M | Backend capability snapshot schema, method/precision/limits/quality/cost descriptors, expiry and validation. | Unknown fields and stale required metadata handled; no fake zero prices or assumed gate support; typed rejections. |

### Phase B — backend architecture and local execution

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| B01 / C04,I05 / M | Define backend trait: discover, validate/compile or accept compiled input, submit, poll, cancel, fetch result, optional reconciliation. Separate capabilities and side effects. | Mock backend exercises all states; conformance suite; provider-specific details do not leak. |
| B02 / B01,S07 / M | Local state-vector and stabilizer adapters; common result normalization, bounded execution pool. | Same circuits through both eligible backends, bit order and cancellation parity, no local external calls. |
| B03 / B01 / M | Deterministic fault-injectable simulated backend for scheduler and provider tests. | Virtual clock, queues, price/noise trace, timeout, duplicate response, lost submit response; explicit `mock` label in results. |
| B04 / B02,C04 / M | Backend registry, capability discovery, snapshot cache and diagnostics. | Local backends discoverable; unavailable GPU/QPU not eligible; stale metadata invalidation; secret-safe doctor output. |

### Phase P — planning and resource-aware scheduling

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| P01 / C01,B04 / M | Hard constraint filter (mode, capabilities, memory, result kind, budget, explicit approximate policy, deadlines where estimable). | Property tests no forbidden backend selected; hardware-only never routes to sim; missing cost fails closed; no eligible backend typed error. |
| P02 / P01 / M | Transparent heuristic cost model: analytically estimated memory, calibrated CPU time, queue/run/transfer components, uncertainty and unknowns. | Deterministic mocked estimates, explicit units, calibration dataset separate from holdout; prediction error measured, no invented data. |
| P03 / P02 / M | Deterministic baseline planner; forced backend, first eligible, minimum estimated time/cost, weighted normalized score, deterministic tie-break. | Explain candidate selection/rejection; stable plan hash; no submits from plan; plan revalidation and TTL tests. |
| P04 / P03,B02 / M | Bounded job queue and resource reservations, fairness policy and backpressure. | Concurrency stress, FIFO or documented fairness, no deadlock/overcommit; cancel queued and running; exhaustion tests. |
| P05 / P03 / R | Compare baseline vs uncertainty-aware/Pareto planner with replay traces, unknown-cost policies and out-of-distribution behavior. | Reproducible experiment; holdout and failure analysis, measured Pareto tradeoffs; promote only if acceptance criteria in §8 pass. |

### Phase X — executor, durability and safety

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| X01 / P04,B01 / M | Typed job lifecycle and runtime API, immutable events, result store. | Transition table tests incl cancellation races, partial results, duplicate events and invalid transitions. |
| X02 / X01 / M | Durable local SQLite ledger with transaction boundaries, migrations and recovery. | Kill/restart at enqueue, pre-dispatch, post-dispatch, result commit; idempotent local recovery; no corrupted terminal results. |
| X03 / X02,B03 / M | Ambiguous submit safety, reconciliation, provider attempt IDs, bounded retries and budget reservation. | Lost acknowledgment, duplicate response, stale quote, cancellation/late bill; never double submit under injected ambiguity; unknown explicit. |
| X04 / X03 / M | Timeout and cancellation propagation; reconcile partial outcomes; structured metrics/logs. | Deterministic fake-clock tests, bounded worker time, no secret/huge state logs, correct reservation accounting. |
| X05 / X04 / M | CLI commands, JSON and exit codes, job management, install docs. | Process-level E2E: Bell, unsupported QASM, resource cap, `plan` no execution, job status/cancel/restart; snapshots. |

### Phase A — adaptive quantum execution (core differentiation)

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| A01 / S02,I05 / M | Pauli estimator with basis rotations and exact simulator expectation; fixed-shot baseline. | X/Y/Z eigenstates, Bell XX/ZZ/YY signs; weighted sums, observable mapping; exact vs sampled tolerance. |
| A02 / A01 / M | Anytime-valid or prespecified-look confidence intervals and adaptive stopping for bounded outcomes; implement §8 statistical contract. | Mathematical derivation docs, coverage simulation incl p near 0/1, max-shots, deterministic outcomes, invalid assumptions; no repeated naive fixed-N Wald CI. |
| A03 / A02,X04 / M | Batch execution controller, same-semantic aggregation, budget/deadline/shot caps, termination reasons. | Early stop when target proven; insufficient budget returns partial/unmet; no overshoot under concurrent reservations; incompatible samples not pooled. |
| A04 / A03 / M | Parameterized hybrid workflow DAG, Rust local callback/typed host task interface and VQE-style example. | DAG cycles rejected; deterministic small Hamiltonian optimized against exact reference, logged iterations; explicit classical/quantum boundaries; no arbitrary remote code execution. |
| A05 / A03,P03 / R | Compare adaptive allocation vs fixed-shot and variance-based baselines, including weighted observable terms. | Equal target quality, held-out workloads, empirical coverage and total shots/cost/latency; negative findings accepted, no threshold tuning on test set. |
| A06 / A04,P05 / R | Online prediction update or contextual bandit experimental planner with cold-start, bounded exploration, drift detection and deterministic replay. | Hard constraints always respected; no unauthorized remote exploration; evaluate holdout regret/cost vs baselines; feature disabled by default unless evidence supports promotion. |

### Phase G — optional GPU and advanced simulation

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| G01 / B01,S07 / E | Detect CUDA/cuQuantum availability safely; design FFI/subprocess isolation, capability and memory model. | CPU build unaffected; no CUDA libs required unless enabled; doctor handles missing SDK/driver safely. |
| G02 / G01,S04 / E | Implement GPU state-vector adapter, preferably cuStateVec through supported API, with explicit precision, checked memory and synchronization. | Compiles where SDK available, bridge contract fixtures and CPU parity tests; missing library returns unavailable; no fake GPU via CPU. |
| G03 / G02 / L | Run actual GPU parity and benchmark on authorized local GPU. | Device/driver/SDK recorded, kernel + transfer timings, f64/f32 separated, OOM/cancel behavior tested. If hardware unavailable mark BLOCKED_EXTERNAL. |
| G04 / B01,S04 / E | Optional MPS/tensor-network adapter via existing engine with explicit truncation controls. | Exact small-circuit parity; approximate mode opt-in, discarded-weight/error metadata where available, no unsupported global accuracy promise. If impractical, document experimental deferral separately. |

### Phase Q — provider integration, never implicit spending

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| Q01 / B01,X03 / E | Provider bridge protocol, credential references, sanitized fixtures, capabilities, request/result mapping and version pins. | Contract tests offline; remote URLs allowlisted/configured safely; no automatic credential discovery/use; no auth tokens in payload logs. |
| Q02 / Q01,C03 / E | IBM Quantum Compute adapter using pinned official SDK behind isolated bridge. | Supported circuit lowering, sampler mapping, status/result/cancel, provider-specific unknown-submit path; mocked SDK contract tests; no fictitious job IDs. |
| Q03 / Q01,C03 / E | Amazon Braket adapter using official SDK; map device, quantum task, shots, results, region and storage config. | Mocked SDK and local Braket simulator where installed; documented idempotency semantics verified against pinned API; no bucket/account creation; unknown charges fail closed. |
| Q04 / Q02,Q03 / E | Provider-independent conformance suite, calibration and queue metadata, explicit cost policy. | Capability diff and rejection reason tests; different semantics remain distinct; adapter failures do not poison local mode. |
| Q05 / Q02,Q04 / L | Actual IBM QPU certification, **only** if explicit existing live authorization, suitable credentials, spending cap, device and permitted environment. | Real task ID (sanitized), physical-device evidence, result metadata and reconciliation; otherwise BLOCKED_EXTERNAL. |
| Q06 / Q03,Q04 / L | Actual Braket QPU certification under the same explicit gates. | Real provider receipts and trace, no fabricated data; otherwise BLOCKED_EXTERNAL. |
| Q07 / Q04 / R | Noise-aware routing proxy research; snapshot replay, calibration age, uncertainty; no generic fidelity promise. | Compare proxy to available ground truth; honest limitations; separate hardware vs offline replay reports. |

### Phase D — public API, SDK and self-hosted execution

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| D01 / X05,A03 / M | PyO3/maturin SDK, packaging metadata, Python typing, exceptions, GIL behavior. | Build/install wheel in isolated env; Bell, expectation, invalid policy, cancellation/safe shutdown tests; same Rust core. If environment cannot build Python, record mandatory release blocker. |
| D02 / X04,A04 / M | Local HTTP service with versioned endpoints for analyze/plan/jobs/results/cancel, request limits and local-only default bind. | Integration test loopback; no arbitrary code execution; unauthenticated non-loopback binding denied; job ownership isolation if multi-user mode enabled. |
| D03 / D02,P04 / M | Local multi-worker orchestration: leases, heartbeat, expiry, attempt fencing, bounded work queues. Start with processes on loopback, not a Kubernetes cluster. | Worker crash/restart, stale attempt result fenced, no duplicated terminal commit, reservations released; local-only demonstration on >=2 workers. |
| D04 / D03 / E | Remote classical worker deployment mode with TLS/auth design and explicit opt-in, documented failure model. | Integration tests in isolated local environment with cert fixtures; reject unauthorized worker; no public deployment. If security not complete, remote mode remains disabled. |
| D05 / D01,D02,A04 / M | End-user examples and tutorials: Bell/GHZ, small VQE, planner explanation, resource budget, cancellation, reproducible benchmark. | Execute docs/examples through harness; clean install instructions; examples produce actual verified results. |
| D06 / I04 / R | Explore QIR ingestion via established tooling; only lower explicitly supported subset, separate experimental flag. | Document spec and feasibility, roundtrip or explicit deferral. No claim of full QIR compliance. |

### Phase T — cross-cutting quality and release

| ID / deps / scope | Work | Acceptance / evidence |
|---|---|---|
| T01 / S05,S06,C02 / M | Full oracle/parity corpus, property tests, fuzz parser and deserialization, regression fixtures. | Thresholds §7, every failure minimized/recorded; no unresolved semantic mismatch. |
| T02 / X04,D03 / M | Fault-injection and security suite, resource caps, subprocess isolation, adversarial requests, secret redaction. | All safety invariants §7 hold; no known unmitigated critical/high issue. |
| T03 / P03,A03,T01 / M | Benchmark harness, calibration datasets, fair baseline experiments and reproducible reports. | §8 protocol; actual measurements, negative results preserved; no requirement to beat Qiskit to release. |
| T04 / T03,A05,A06 / R | Research synthesis: strongest supported result, novelty/prior-art gap, failure conditions, promotion decision. | Artifact with plots/tables, uncertainty, code/data hashes and limitations. If no win, keep baseline default; propose next falsifiable experiment. |
| T05 / D05,T01,T02,T03,H04 / M | Release packaging, license/NOTICE audit, API stability doc, migration and clean-room install. | Fresh temporary checkout/package builds and smoke tests; artifact checksums; local service and SDK docs; no actual public release. |
| T06 / T05 / M | Independent final review, regression audit and final certification report. | Final-tree evidence, all M gates PASS, no unresolved correctness/safety failure; record E/L/R status; `LOCAL_RELEASE_READY` only if true. |

**Scheduling note:** T04 research may proceed independently once its inputs exist; T06 must not wait for external live credentials. After the local gates pass, finish remaining feasible E/R work, rerun affected checks and regenerate final report. Do not allow optional adapters to break mandatory CPU paths. If a task depends on an unavailable optional task, mark that chain blocked; continue all independent tasks.

## 7. Verification specification and certification gates

### 7.1 Required test taxonomy

| Test class | Minimum required coverage |
|---|---|
| Unit / analytical | Every supported gate matrix, phase, normalization, bit mapping, measurement, reset, observable and validation rule |
| Property / metamorphic | Gate followed by inverse, independent gate commutation, qubit permutation, repeated measurement, norm preservation, canonical serialization, no forbidden backend, resource accounting |
| Differential | Independent Python/NumPy oracle and Qiskit where available, native reference vs optimized CPU, stabilizer vs state-vector, pre/post compilation; GPU where actually available |
| Statistical | Fixed-seed repeated experiments with documented acceptance bands; sampling and adaptive coverage tested separately |
| Contract | Backend capability and result types, QASM subset, CLI/SDK/HTTP schemas and provider mock adapters |
| Integration | End-to-end examples, local queue, persistence, SDK package, HTTP loopback and two local workers |
| Fault injection | Crash, cancellation, lost acknowledgment, duplicate/late result, queue saturation, budget exhaustion, disk/DB errors, stale calibration, external unknown |
| Security | Oversized/malicious QASM and JSON, invalid indices, allocation overflow, path/include restrictions, subprocess isolation, credentials, remote bind/auth, no implicit network/spend |
| Performance | Controlled repeatable CPU micro/macro benchmarks, method selection, planner overhead, adaptive sampling cost/latency; optional GPU/provider measurements isolated |

For test precision, use state norm deviation <= 1e-10 and phase-aligned amplitude L2 error <= 1e-9 for small f64 circuits with moderate depth (document depth and gate count). For larger/deeper circuits derive and justify an error envelope; never increase tolerance merely to hide a mismatch. Also check max component deviation and state overlap, as applicable. Use phase alignment based on non-negligible inner product; if overlap is near zero, fail. For distribution parity use total variation distance on exact probabilities (default <= 1e-9 for small ideal circuits); sampled results require a statistical test, not bitwise equality between independently seeded implementations. GPU f32 tolerances are separate and explicitly justified. Exact arithmetic is not promised for floating point.

Required fixtures: zero state, all computational basis states up to practical size, |+>, |->, |+i>, Bell, GHZ, asymmetric control/target, QFT and inverse QFT, random unitary Clifford and non-Clifford circuits, measurement/reset/control, teleportation, parameter sweeps, malformed IR/QASM and unsupported features. Ensure Bell computational-basis correlation is not treated as sufficient proof of entanglement; verify relevant X/Y observables in simulation. Include independent classical baselines for hybrid examples.

### 7.2 Scientific and operational invariants

The harness must explicitly test all of these and report their status separately:

- Every result is typed, traceable to exact input and actual execution mode. An ideal sim cannot masquerade as a physical experiment.
- No successful result with invalid state, invalid gate operands, invalid counts, unknown required semantics or a silently ignored instruction.
- Every memory and shot allocation is checked before allocation/dispatch, including concurrent work and queue limits.
- No local-only invocation contacts any cloud provider or creates any external charge. Test with a network-denying mock/environment where supported.
- No hard budget constraint is relaxed by the planner; no dispatch when required cost bound is unknown. Ambiguous submit never triggers blind repeat. Late bills and uncertain reservations remain visible.
- No execution requested as hardware silently runs on a simulator. No approximation without opt-in. No incompatible sample pooling.
- No fatal panic from invalid external input; errors include safe, actionable context.
- Durable local job outcome survives process restart; stale worker attempt cannot commit a second result.
- Cancellation and timeout are distinguishable from success; partial/unmet results are not mislabeled.
- User can reproduce deterministic local results with the documented seed/version, and compare stochastic results fairly.
- Feature availability is truthful: unavailable provider, SDK or GPU is rejected; mock is explicitly mock.
- CLI, SDK and server contracts remain aligned across shared supported capabilities.

### 7.3 Certification levels and status

Produce `artifacts/reports/certification.json` and `docs/reports/CERTIFICATION.md`. Record per feature: scope, implementation version, verification tier, evidence, known limits, and one of PASS / FAIL / BLOCKED / SKIP / EXCLUDED. No denominator inflation by counting excluded tasks as passes.

- L0: build, type checks, unit tests and offline contracts.
- L1: native local simulation correctness, independent oracle, planner, adaptive sampling, CLI/SDK/server, recovery, security and packaging. Required for local release.
- L2: actual local GPU execution, if hardware and SDK exist; otherwise separately blocked. Mock/compile-only does not earn L2.
- L3: actual external provider/QPU execution, separately for each provider; not automatically authorized. Mock and local vendor simulators never earn L3.
- L4: validated multi-host deployment and operational reliability; separate from two-worker local demo. No claim of production readiness without evidence.

Each report contains commit/tree hash, tested environment, commands, raw artifact links, suite totals, feature/capability matrix, open blockers and distinction between test coverage and scientific validation. Record any stale dependency advisory database and its age as a limitation; do not claim a clean security scan when the database is unavailable.

## 8. Benchmarking and research protocol

### 8.1 Performance measurements

Collect actual hardware facts, OS, Rust/Python/dependency versions, compiler flags, precision, threads, CPU affinity if already configured (never change privileged host settings), process memory constraints, seed, warmup and trial count. Record GPU transfer and synchronization explicitly when applicable. On laptop hardware, record whether power/thermal conditions are known; avoid cross-run claims if uncontrolled. Do not pin CPU frequency or change host config without permission.

Benchmark separately:

1. Gate kernel time by gate class, target position and qubit count; report median, p95 and throughput with explicit definition. Include f64, serial and bounded parallel modes.
2. End-to-end parse → validate → compile → plan → execute → sample → serialize. Report component times and total wall time; include cold and warm runs separately.
3. Stabilizer vs state-vector on valid Clifford circuits, increasing qubit count where memory allows. Never run the exponential baseline on infeasible sizes; report not eligible, not a speedup ratio with invented time.
4. Planner overhead and estimate quality: runtime, peak memory, queue estimates, absolute/relative error where meaningful, prediction interval coverage and reasons for rejects.
5. Hybrid workload and adaptive sampling: total observations, actual local wall time, number of batches, uncertainty, success/unmet rate, simulated provider cost (explicitly labeled) or actual authorized provider cost (separate report).
6. Multi-worker throughput, tail latency, queue behavior and recovery overhead; do not equate local loopback to multi-datacenter performance.

Use at least 3 warmup runs and 10 timed repetitions for cheap workloads; increase for noisy measurements. For expensive cases use a predeclared bounded repetition count and report the limitation. Report median and empirical p95 (mark unreliable for tiny N), dispersion and raw data. Do not compare release builds with debug baselines. Report startup, compilation and transfer inclusion/exclusion symmetrically. Use identical circuits, gate semantics, precision, requested shots/result kind and thread limits where possible. A fixed-shot and an exact expectation calculation are not comparable without a task-specific justification.

Corpus: Bell/GHZ, random Clifford, random non-Clifford, QFT, Grover small, hardware-efficient ansatz, shallow/deep circuits, sparse/entangled circuits, parameter sweeps and a small VQE Hamiltonian. Import selected MQT/QASMBench/QED-C benchmark cases when license and format allow; pin revision, retain attribution, document excluded circuits. Generate a deterministic local corpus if external data unavailable. Avoid comparing raw gate count across unrelated basis sets without normalization. Record all configurations including negative results and outliers; never delete results because they are inconvenient.

Default quick CPU sizes: 4, 8, 12, 16, 20 qubits, with 24+ only after actual memory/time preflight. Clifford path can scale far beyond state-vector; cap runtime. A 24-qubit f64 state-vector alone is 256 MiB. Total peak memory is larger. Respect §5 resource caps. Benchmark workload caps and timeouts are configuration, not excuses to fabricate a result.

### 8.2 Baselines and evaluation design

Compare against internal simple baselines first: reference state-vector, forced eligible backend, first eligible backend, greedy lowest estimated time, greedy lowest cost, fixed-shot sampling. Use Qiskit Aer as an external baseline where installed, with equivalent settings; optional additional baselines include Braket local simulator, GPU libraries and published orchestration methods with compatible assumptions. Record version and license. Do not claim to reproduce a paper unless it was actually reproduced.

Split workloads by family/configuration into calibration/training and held-out evaluation (e.g., 60/20/20 with explicit grouping and seeds); avoid leakage across parameterizations of the same circuit when evaluating generalization. Freeze policy parameters before holdout. Record all trial seeds. For planner simulation, use reproducible traces with clearly separate synthetic vs observed data. Include distribution shifts, cost spikes, stale estimates, unavailable backend and unknown queue. Report feasibility rate, violations (must be zero), regret versus oracle best eligible backend on replay where computable, time, cost, quality and overhead. If there is no measured benefit, retain transparent baseline and document why.

### 8.3 Adaptive sampling: exact initial statistical contract

Start with a Pauli measurement outcome X in {-1,+1}, with stationary independent observations under a single declared execution distribution. Target an absolute half-width epsilon at confidence 1-alpha. The guarantee is about that distribution's expectation, not the ideal device-independent value.

A simple rigorous first implementation: predeclare K looks (e.g., geometric batch sizes ending at max_shots) and allocate alpha/K to each. At look k with n independent outcomes, Hoeffding for bounded range 2 gives:

```text
mean = sum(X_i) / n
radius = sqrt(2 * ln(2*K/alpha) / n)
interval = [max(-1, mean-radius), min(1, mean+radius)]
stop when radius <= epsilon (or predeclared valid clipped-width rule)
```

This union-bound baseline is conservative and does not exploit observed variance. It does not magically save shots for low-variance workloads. Add a rigorously justified variance-adaptive confidence sequence or prespecified-look empirical Bernstein interval (cite and implement the theorem exactly, including constants, variance conventions and n requirements). A variance estimate alone is not a confidence guarantee. For Bernoulli p, transform observations correctly or use appropriate exact/sequential bounds; never confuse percentage points with relative percent. Fixed-N Hoeffding baseline is a different stopping scheme and must be compared at equivalent coverage and error target. No naive repeated 95% Wald intervals with optional stopping. Do not repeatedly peek outside the declared looks unless using an anytime-valid method.

For weighted Pauli sums, use a justified estimator and confidence allocation across terms. A simple valid baseline: allocate alpha_j with sum(alpha_j) <= alpha and term error targets epsilon_j so sum(|w_j|*epsilon_j) <= epsilon_total, compute weighted interval bounds using signs. Adaptive allocation must preserve guarantees despite adaptive sampling. Only group commuting measurements if covariance and basis semantics are handled; otherwise separate terms. Confidence procedures do not correct noise bias or temporal drift. If device stationarity cannot be justified, explicitly downgrade interpretation, preserve batches and report why. Hardware-only sampling budgets must account for billable batch overhead and worst-case reserved spend.

Coverage experiment: predeclare outcome distributions (including deterministic +/-1, p near 0/1, p=0.5), epsilon values, alpha, budgets, look schedule and seeds. Run at least 2,000 independent local replications per core scenario if bounded runtime permits; use exact binomial uncertainty on empirical coverage or documented Wilson intervals. Define tolerances before running (e.g., 95% coverage target, reject a statistically significant shortfall with multiplicity correction; flag low power rather than assert validation). For runs reaching the cap, report coverage and unmet target separately, not only among successful stops. Preserve failures. Mathematical guarantee + empirical smoke is required; empirical coverage alone is not a proof.

### 8.4 Promotion criteria for a novel planner or sampler

Prior to holdout, commit a hypothesis, baseline, metric, workload mix, sample size, practical significance threshold and analysis method. Suggested thresholds (adjust only before evaluation via ADR): zero hard-constraint violations; no semantic change; confidence coverage consistent with stated guarantee; at least 10% median measured improvement in the declared primary metric on the declared held-out workload, with a paired uncertainty interval that excludes no improvement, and no unacceptable tail or failure regression. For example, total shots or wall time for adaptive sampling; total feasible cost or wall time for planning. Use paired workloads/seeds, report distribution and confidence/uncertainty, include overhead. This threshold is a promotion rule, not a promised result. A baseline-only release remains valid if research produces no improvement. Keep experimental policy feature-flagged with clear documentation; never tune against holdout then report it as untouched.

Publish local research artifacts:

```text
artifacts/benchmarks/{raw,summary}/
docs/reports/BASELINE.md
docs/reports/SIMULATOR_PARITY.md
docs/reports/PLANNER_EVALUATION.md
docs/reports/ADAPTIVE_SAMPLING.md
docs/reports/RESEARCH_FINDINGS.md
```

Include exact reproduction commands, raw CSV/JSON schema, assumptions, limitations, hardware facts, failed runs, relevant prior art and conclusion. Do not claim quantum advantage: classical simulators and routing benchmarks are systems performance results, not proof of physical quantum speedup.

## 9. Security, distribution and commercial readiness

- Threat model: untrusted circuit input, untrusted network/worker response, resource exhaustion, unauthorized execution, credential leakage, replay, ambiguous paid submissions, compromised adapter dependency, data mix-up and stale metadata. Explicitly model trust boundaries. Use restrictive default file permissions for runtime state; redact secrets; no tokens in fixtures. Store only credential references, never plaintext config secrets in the repo.
- Do not implement custom crypto, unauthenticated remote worker control or arbitrary shell/Python workflow execution over HTTP. Use established TLS/auth libraries for remote mode. Local HTTP defaults to loopback; bind other interfaces only with validated auth/TLS policy. Local loopback is not sufficient isolation against other local users; document limitations and enforce API job ownership where applicable.
- Limit payload sizes, AST expansions, worker concurrency and response sizes; bound filesystem writes. Use isolated temp dirs. Prevent path traversal and unapproved QASM includes. No downloading/executing arbitrary scripts from user programs. Pin public dependencies, check license and available advisories, generate SBOM where tools are available; document unavailable checks.
- Provider integration examples must default to dry-run/local/mock. Live command requires a separate deliberate flag, explicit provider/device allowlist and spending reservation with validated cap. Roadmap agent never enables this by itself. Do not silently create billable sessions or storage buckets. Document provider pricing changes and stale metadata behavior.
- Package a CPU-only binary build, source distribution, Python wheel where tested, checksums and instructions. No actual publication by the agent. Public API version policy, deprecation rules, result schema version and upgrade runbook required. Release notes distinguish verified platform matrix from merely supported-in-principle platforms.
- Proposed long-term open-core model: local core, SDK and safe backend interface open source; potential paid enterprise orchestration, audit, policy, support and managed service. This is a hypothesis, not a pricing decision. No billing system in v1. After engineering, produce a concise user-discovery checklist and differentiators grounded in actual measurements; do not send unsolicited messages or contact users.

## 10. Terminal completion contract and handoff

The agent must not stop after writing code or a README. From the final tree, run the equivalent of:

```bash
python3 harness/run.py doctor
python3 harness/run.py validate-ledger
python3 harness/run.py verify --profile release
python3 harness/run.py report
```

Run each feasible extended profile (GPU build/contract, provider-contract, oracle, security, distributed and bench) and record outcome. Live profiles remain blocked unless authorization was provided independently of this roadmap. Rerun release checks after any final changes that can affect outcomes. Verify artifact checksums and docs commands against actual CLI behavior. Perform the final review and fix all actionable release-critical findings; never make green badges from stale checks. Ensure `git status` contains only intentional artifacts or user-preexisting modifications; do not discard the latter. A local commit is not a public release.

Produce:

- `README.md` — 5-minute quickstart and product explanation.
- `docs/ARCHITECTURE.md`, `docs/spec/`, `docs/adr/`, `docs/COMPATIBILITY.md`, `docs/SECURITY_MODEL.md`.
- `docs/STATUS.md` — task totals by scope/status, current capabilities and blocked chains.
- `docs/reports/CERTIFICATION.md`, `artifacts/reports/certification.json`, scientific/performance reports and reproducible data.
- `docs/HANDOFF.md` — current commit/tree, exact setup/test/run commands, architecture overview, features actually implemented, evidence for every release gate, known limitations, external requirements, remaining tasks, recovery instructions and recommended next research experiment.
- `artifacts/release/` — local distributable artifacts/checksums where supported, or explicit build instructions and blockers.

Use a final state, not a vague progress percentage:

| Final state | Meaning |
|---|---|
| `LOCAL_RELEASE_READY` | All mandatory local tasks DONE and final release verification PASS. E/L/R outcomes disclosed separately. |
| `LOCAL_RELEASE_BLOCKED` | At least one mandatory local release gate remains blocked by a demonstrated external requirement; no false release claim. |
| `LOCAL_RELEASE_FAILED` | Mandatory implementation/test/correctness failures remain. Preserve reproductions and next actions; not an acceptable green result. |

Optional gates: report `GPU_VERIFIED`, `IBM_QPU_VERIFIED`, `BRAKET_QPU_VERIFIED`, `MULTIHOST_VERIFIED`, or corresponding `NOT_VERIFIED/BLOCKED` individually, only based on evidence. Research state: `PROMOTED`, `BASELINE_RETAINED`, `INCONCLUSIVE`, or `BLOCKED` with rationale. No aggregate "100% done" that hides blocked hardware or inconclusive research.

The agent stops only when no feasible unfinished task remains after dependency/blocker analysis, or the host imposes a real stop. In the second case, write exact checkpoint/next task so the next agent invocation resumes without owner input. Do not schedule future work or pretend to continue after the session ends. Do not ask the owner for a next-step decision. Finish all independent local work even if the real GPU or provider is unavailable.

## 11. Reference material and upstream verification

These references ground the proposed interfaces and baselines. The agent must check the exact installed/pinned versions before implementation. Do not copy upstream code without complying with its license; record revision and access date. No specific dependency version is assumed valid simply because it appears in a current webpage. Prefer official documentation and primary research.

- OpenQASM 3.0 specification, introduction and built-in instructions: https://openqasm.com/versions/3.0/intro.html and https://openqasm.com/versions/3.0/language/insts.html — language subset and measurement semantics. Repository: https://github.com/openqasm/openqasm .
- Qiskit Aer simulator documentation: https://qiskit.github.io/qiskit-aer/stubs/qiskit_aer.AerSimulator.html — existing simulator methods, independent baseline and compatibility requirements.
- IBM Quantum Compute Sampler: https://quantum.cloud.ibm.com/docs/en/ibm-quantum-compute/get-started-with-sampler ; sessions: https://quantum.cloud.ibm.com/docs/en/guides/run-jobs-session — verify job/result and SDK contracts at pinned version.
- AWS Braket tasks: https://docs.aws.amazon.com/braket/latest/developerguide/braket-using.html ; architecture: https://docs.aws.amazon.com/braket/latest/developerguide/braket-how-it-works.html — provider adapter, local simulation and task lifecycle. Verify idempotency in the pinned CreateQuantumTask API specification before implementation.
- NVIDIA cuStateVec: https://docs.nvidia.com/cuda/cuquantum/latest/custatevec/index.html — GPU simulator adapter; pin SDK version and supported driver/device.
- MQT benchmark tooling: https://mqt.readthedocs.io/projects/core/stable/benchmarks.html ; QED-C application benchmarks: https://github.com/SRI-International/QC-App-Oriented-Benchmarks — benchmark corpus and external baselines.
- Research reading targets (verify original papers and applicability): Aaronson & Gottesman, Improved Simulation of Stabilizer Circuits (2004); Hoeffding, Probability Inequalities for Sums of Bounded Random Variables (1963); Howard et al., Time-uniform, nonparametric, nonasymptotic confidence sequences (2021); existing adaptive shot allocation literature; Qonductor and other heterogeneous quantum scheduling systems. Document what is prior art, what is reimplementation and what is genuinely investigated here. Literature references are starting points, not claims that novelty has been established.

## 12. Start immediately

1. Execute H01 in the current workspace. Read existing project instructions and inspect the repository without mutating unrelated work.
2. Create H02 harness and machine-readable ledger from all canonical tasks in §6. Include this roadmap as the source contract.
3. Execute H03/H04, then the dependency-ready tasks. Do not spend a session restating the plan.
4. Continue through release and extended work with the autonomous loop. Record blockers and make progress elsewhere instead of asking the owner to intervene.
5. Return only the evidence-based final handoff or a durable checkpoint if execution is interrupted by the host.

**Success means a working product with independently reproducible evidence. It does not mean every research hypothesis wins, that hardware access materializes, or that the agent bypasses external constraints. Build the runtime, measure it, and let evidence decide the next architecture.**
