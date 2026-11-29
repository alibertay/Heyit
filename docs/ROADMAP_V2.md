# QRT v1.0 — Autonomous completion, independent certification and competitive engineering roadmap

**Version:** 2.0 — 2026-11-29  
**Starting point:** existing QRT 0.1.0 repository, not a greenfield project.  
**Target:** fully implemented, locally verified, distributable heterogeneous Quantum Runtime, including real IBM Quantum and Amazon Braket adapters ready for user-supplied credentials.  
**Owner input during implementation:** none.  
**Only planned verification exemptions:** authenticated external provider checks and actual physical QPU executions (IBM and Braket). No provider credentials or live spending will be supplied by the owner during this run.

This is an executable engineering contract for the coding agent. It supersedes the scope, optionality and terminal gates of the original roadmap. The original document is embedded as Appendix A to preserve the original product requirements, semantics and acceptance criteria; its historical instructions to bootstrap from scratch, defer extended/research work or declare a local-only release sufficient do not apply to this continuation. Where contracts conflict, this document wins. Existing safety constraints always remain in force.

## 0. Mission and non-negotiable instructions

Continue the existing repository. Do not start a replacement implementation. Build the full product, make every feasible engineering task real, exercise the harness, evaluate results, repair failures, and produce release artifacts. Do not ask the owner to choose libraries, approve routine design decisions, supply an API key, perform tests, or decide what to do next. Do not merely return a plan. Never fabricate an integration or a successful test.

**The only intentionally unverified capability at the end is live QPU/provider behavior requiring external authorization.** IBM and Braket implementation, SDK installation/import/build, real SDK object conversion, offline transport tests, job lifecycle, packaging, configuration, documented onboarding and conformance must all pass without credentials. An adapter that always returns `Unavailable`, contains only a mock, requires a developer to finish the implementation, or never actually calls the provider's supported SDK/API is not implemented.

GPU, noise, tensor networks, QIR, general QFT, distributed execution, process isolation, recovery, research experiments, security, cross-engine benchmarking and packaging are mandatory work. Do not use the old `extended`, `research` or `deferred` labels as an excuse not to implement them. If an objectively inaccessible dependency or hardware makes a mandatory test impossible after genuine nonprivileged recovery attempts, record the failure as `MANDATORY_ENV_BLOCKED` and continue independent tasks; **do not claim the full release is ready**. A research hypothesis need not win, but a working experimental algorithm and a reproducible experiment are required. No fake results, no quietly weakened thresholds.

The owner requested no questions, not unlimited authority. No external paid or free-tier quantum submissions, remote simulator submissions, provider login, credential harvesting, billing changes, public deployment, account creation, remote push, public package publishing, privileged installation, host-driver modification, or destructive operations. Public documentation/dependency download and local builds are permitted within host policy. Do not bypass network sandbox, security policies or access controls. Never use credentials found incidentally. Tests run with credential-free isolated environments and network denied except explicit dependency setup. No live QPU request of any kind during this project run, even if tokens are present. End users later enable and authorize their own real jobs explicitly.

Use Rust for the runtime and safe public interfaces. Retain the existing x86-64 assembly hot loop and scalar fallback; optimize additional measured hotspots using intrinsics/assembly where justified. Do not rewrite HTTP/SDK/storage/crypto in assembly. No blanket speed claim. Keep existing workspace layout unless a small change has a measured benefit and ADR. Prefer a single coordinator with local/remote workers, not premature microservices. Use supported, pinned upstream tools where they provide trustworthy numerical or protocol functionality. Do not build a full LLVM interpreter, custom TLS stack, general-purpose quantum programming language or new provider cloud from scratch.

### 0.1 Release definition

`QRT_V1_READY_PROVIDER_OFFLINE` means every mandatory task in this document passed on its applicable release environment, CPU/GPU correctness tested on actual authorized local GPU, both provider adapters fully implemented and offline-verified using real SDKs, multi-node protocol verified with real separate processes/network endpoints, all release gates on final tree green, no unresolved high/critical correctness/security findings, and exactly two provider live certification groups marked `NOT_RUN_NO_AUTHORIZATION` (or finer subchecks under those groups). It does **not** mean live hardware providers or public deployment are certified. Use the term release candidate until public publication by owner. If no real GPU is accessible, mark GPU verification blocked and use `QRT_V1_BLOCKED`, not a ready label. Distinguish local multi-node verification from physical multi-host deployment; do not require purchasing another physical machine: two independent worker nodes in isolated local namespaces/containers/VMs (or loopback separate processes with independent state and real TLS sockets) are the required reproducible topology. Physical multi-host WAN deployments outside this topology are not claimed or required for v1.0.

Mandatory tests are not allowed to be waived because an agent runs out of time. If host stops execution, persist checkpoint and use `INCOMPLETE_HOST_LIMIT`, then resume on the next invocation. An actual mandatory environment blocker is a non-green terminal report, not a scope reduction. If an internal failure persists, use `QRT_V1_FAILED`. Never report an aggregate percentage that hides failures.

## 1. Starting facts and audit scope

The implementation report dated 2026-11-29 claims 46/46 mandatory-local tasks, 53/64 total DONE, 7 BLOCKED_EXTERNAL, 4 DEFERRED_EXPERIMENTAL, final release 13/13 PASS, 182 Rust tests + 17 harness self-tests, 1,000 NumPy oracle circuits, max phase-aligned L2 ~5.3e-16. Reported baseline: 16q state preparation 16.6 ms; 100q stabilizer GHZ 10 shots 32.3 ms; Bell 1000-shot E2E 260 µs. These are unverified historical claims until reproduced against the code and evidence. Never copy them into new result fields as measured facts. Preserve historical artifacts.

Reported initial commits: `481c7dbd5daec954c0a9d048a5be5602d0b7a240` and `31fc762d126ac11896fa7e410d0dbab42ebae011`. Reported final run `20261129T103718Z-verify-release-600e1dc2`. Check whether those hashes exist and whether the checkout has advanced; do not reset or discard owner work. Reported workspace is a Windows checkout; discover actual path dynamically. The expected available owner machine may have an RTX 4060 Laptop (8 GB) and WSL2; do not assume the execution sandbox exposes either. Probe both native and already configured WSL if authorized. Do not request API keys or driver setup from the owner.

Specific gaps to close:

- DONE list contains 52 IDs when ranges are expanded; P05 is omitted although research outcome says `BASELINE_RETAINED` and headline says 53 DONE. Reconcile against actual ledger and evidence, not report prose.
- Qiskit/Aer not installed/tested; Stim comparison absent; dependency advisory DB unavailable. Reproduce and close.
- G02/G03 GPU implementation and actual GPU parity absent. S08 noise, G04 MPS absent.
- Q02/Q03/Q04 real provider adapters/conformance absent. Q05/Q06 live tests intentionally not run; Q07 research inconclusive.
- A06 online learning absent; A05/P05 baseline retained. Implement alternatives and evaluate even if they lose.
- D03 uses threads, queued jobs not resumed, in-flight local jobs categorized unknown. D04 remote TLS absent. D06 QIR feasibility only, no ingestion.
- Controlled phase missing, general QFT absent; QASM subset limited. Preserve strict errors while expanding supported subset.
- Native assembly 1q hot loop only, Windows tested, no comparative evidence of speedup. No GPU/QPU/multi-host verified claims.

Input files if present: `plan/QUANTUM_RUNTIME_AGENT_ROADMAP.md`, `QRT_IMPLEMENTATION_REPORT.md`, `harness/tasks.json`, `docs/HANDOFF.md`, `docs/reports/CERTIFICATION.md`, `artifacts/reports/{certification,status}.json`, original evidence directories. If names differ, discover them. This document includes the original roadmap to avoid a dependency on separate files. If the repository differs from the report, prioritize verified code and log discrepancy.

## 2. Product contract and target architecture

QRT accepts validated circuits (OpenQASM 3 supported subset, QIR Base subset, Rust/Python builders), typed parameter bindings, sampler/estimator requests and bounded hybrid DAGs. It produces explainable plans and executes on eligible CPU state-vector, Clifford stabilizer, noise/trajectory or density, MPS/tensor, NVIDIA GPU state-vector, and configured physical-QPU backends. Results carry normalized bit order, actual method, device identity, precision, mode, errors/uncertainty, shot counts, timing, cost provenance, circuit/plan hashes and versioning. A user specifies explicit execution mode, exact/approximate permission, cost ceiling, deadline, precision, resource constraints and quality target. Do not conflate ideal, noisy, hardware and mock results. No implicit simulator replacement for hardware mode. No backend migration of an unknown coherent state; adapt only independently executable circuits, shots, batches or classical iteration boundaries. Do not silently pool non-identically distributed samples. Do not promise physical fidelity or general quantum advantage.

```
CLI / Python SDK / versioned HTTP API / bounded workflow DAG
                   |
    parser -> validated canonical IR -> analyzer -> compiler
                   |
  registry / capability snapshots / estimator / policy filter
                   |
   baseline + Pareto/uncertainty + experimental online planner
                   |
  durable execution coordinator + ledger + budget reservations
         |                  |                   |
 CPU reference/fast   isolated worker pool     provider bridge
 stabilizer/noise/MPS  CUDA/cuQuantum workers   IBM / AWS Braket
         |                  |                   |
       normalized results, provenance, reconciliation, metrics
                   |
  confidence/shot controller + benchmark/research feedback
```

Preserve original public interfaces and historical schema compatibility where possible. Version breaking changes deliberately, supply migrations and migration tests, preserve original user data; never reset production ledgers as a migration. Exact supported circuit/result semantics are documented per backend and independently tested. Default operation CPU/local, no remote execution. `plan`, `doctor`, `validate`, `compile`, `backends list` never submit jobs. Use explicit `--allow-remote` and separate live execute opt-in in end-user interface, with a configured provider/device allowlist and bounded budget. All example invocation defaults must be offline. Existing CLI names remain unless versioned; any examples in this document are target interfaces, adapt spelling to actual CLI and test docs.

## 3. Harness v2: implement before changing runtime

Extend existing harness, not a parallel disconnected task tracker. Keep historical original 64 IDs and evidence immutable; create a new versioned completion ledger referencing them. Every canonical task below has unique ID, dependencies, acceptance checks and a status. Make task scope mandatory except explicitly named `LIVE_EXEMPT` subchecks. Make validation check task graph, missing/cyclic IDs, required command registrations, evidence digest and final-tree applicability. Preserve old profiles as compatibility wrappers where possible. Store append-only run manifests with sanitized environment, commit/tree hash, commands, versions, start/end, timeouts, exit status, per-check outcome, logs/checksums and machine-readable metrics. Retain failed runs. Use atomic checkpoints and write-before-execution state to recover after termination.

Required commands (extend `python harness/run.py`; platform-equivalent commands allowed with docs):

```
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py next
python harness/run.py task <ID>
python harness/run.py verify --profile <name>
python harness/run.py report
python harness/run.py resume
```

`task` may print/execute registered verification for an implementation task; a script cannot magically implement missing code. `next`/`resume` must expose exact pending dependency-ready task, last failed command, current tree, blockers and evidence. Agent is responsible for editing and reviewing code. Never mark task done just by running a no-op command. Statuses: `TODO`, `IN_PROGRESS`, `FAILED`, `DONE`, `MANDATORY_ENV_BLOCKED`, `LIVE_EXEMPT`. Research decision field independent: `PROMOTED`, `BASELINE_RETAINED`, `INCONCLUSIVE` with evidence; no research task DONE for an unimplemented alternative. Original reports retained as historical. New ledger has `source_task_ids`, acceptance checks, evidence refs, last tested tree, task class and blocker attempts. No dependency on a live-exempt task for local release. A task dependent on a mandatory blocked task may still complete separable subchecks, but remains blocked if its mandatory acceptance not satisfied.

Profiles: `quick`, `full`, `oracle`, `fuzz`, `cpu-bench`, `gpu-build`, `gpu-live-local`, `advanced-sim`, `provider-contract`, `provider-packaging`, `adaptive-research`, `distributed`, `fault-injection`, `security`, `python`, `e2e`, `packaging`, `release-v1`. Add CI matrix for supported environments, explicit optional-feature compilation with no credentials, and GPU on actual accessible local device (not a hosted billable runner). Live provider profile commands exist but never execute in this agent run. Report skip by exact policy reason. A skipped subcheck cannot count PASS. Tests that expect typed unavailable errors may PASS, but do not imply positive capability verification.

Autonomous loop: discover next eligible task -> inspect prior code/contract -> add failing regression or independent acceptance oracle -> implement minimally -> run targeted checks -> inspect raw output and invariants -> repair -> run affected integration/regression profiles -> write evidence -> mark DONE only if criteria met -> update checkpoint/local commit -> next. On failure, diagnose root cause; up to three targeted attempts before switching approach, isolate external dependency failures, do not loop indefinitely. Keep working on unrelated tasks. Never stop at a milestone awaiting owner's response. If host limits interrupt, persist `docs/HANDOFF.md` with last command, reproduction and next exact action. A checkpoint is not a completed release.

## 4. Canonical v2 task graph

Ledger size: **61 tasks, 59 mandatory, 2 LIVE_EXEMPT** across eight phases.

IDs below are the authoritative implementation backlog. All are mandatory unless marked LIVE_EXEMPT. Dependencies list minimal ordering; existing verified foundation may be reused. Every row requires tests, evidence, documentation and task ledger update in addition to listed checks. Phases are sequencing guidance, not permission to stop early. Do not create a green status by marking a row satisfied from the report alone. Original acceptance criteria in Appendix A remain baseline regression requirements; original live Q05/Q06 must not run.

### Phase U — independent audit and foundations

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| U01 | — | Inspect repo, git history, environment (Windows, existing WSL, Rust/Python, RAM/disk, GPU, dependency access), protect owner changes; inventory real public APIs, features and test paths. | Sanitized doctor with actual versions, device accessibility and flags; report vs checkout discrepancies, no secrets; no reset. |
| U02 | U01 | Upgrade harness, task graph, state machine, profile definitions and final gate; crosswalk all original IDs. | All original 64 IDs reconciled; P05 verified or corrected; deliberate missing/cycle/stale-evidence/skip tests fail closed; interrupted task resumes. |
| U03 | U02 | Re-run original release and inspect source, test code, logs and artifact hashes independently; audit unsafe assembly, parsers, ledger, statistical and provider boundaries. | Baseline evidence on current tree; classified findings with file:line, repro, impact, remediation; missing evidence not marked verified. |
| U04 | U03 | Dependency/toolchain setup and locks: NumPy, Qiskit/Aer, Stim, Braket, IBM runtime SDK, QIR parser tooling, CUDA-compatible dependencies; safe local venv and CI. | Versions/imports and actual upstream signatures recorded; reproducible lock/build, no credentials; CPU build independent of optional stacks; advisory/license checks with fresh available DB. If network unavailable try permitted cache/public fetch; no fake version pins. |
| U05 | U03 | Fix all actionable baseline correctness/security issues and regressions; maintain API and ledger migrations. | Every high/critical finding closed with repro test and review; original mandatory checks pass or remain explicitly failed pending real fix; no blanket suppression. |
| U06 | U04,U05 | Independent differential suite: pinned Qiskit Statevector/Aer, Stim and NumPy reference. Include corpus generation, minimal counterexample persistence and bit-order contract. | >=2,000 deterministic diverse small unitary circuits across supported gates, >=1,000 Clifford cases, >=200 dynamic/reset cases against appropriate independent oracle; analytic Bell/GHZ/phase/teleportation; phase-aligned L2 <=1e-10 for small f64 unitary corpus, normalization within 1e-10; statistical tests in §6. |

### Phase F — IR, compiler and standards

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| F01 | U06 | Add controlled phase (CP), controlled rotation/decomposition as necessary, general n-qubit QFT and inverse, canonical parameter math. | QFT n=1..8 vs independent DFT matrix on randomized complex vectors, inverse identity, swapped/unswapped documented; controlled global phase regressions. |
| F02 | F01 | Expand OpenQASM 3 subset: safe constants/parameters, register references, bounded static loop expansion and custom gate expansion, measurement/reset/conditionals, barrier semantics; exact supported syntax matrix. | Bounded expansion, recursion/cycle/overflow/path traversal rejection; roundtrip semantic parity; errors include source spans; no arbitrary includes/host code. |
| F03 | F01 | Implement compiler cancellation, safe gate fusion, basis decomposition and layout/routing, with target capabilities and controlled/dynamic boundaries. | 1,000 randomized before/after comparisons plus topology/directional/bit-remap tests; never commute across unsafe operations; optimize only if equivalent. |
| F04 | F01,U04 | Implement real QIR ingestion using vetted LLVM/QIR parser (e.g. PyQIR if compatible), explicitly pinned Base profile supported subset; parse `.ll` and `.bc` where tool supports; validate before lowering. | Execute Bell/GHZ/rotation/measurement fixtures and QIR generated by independent tooling; compare to equivalent QASM. Reject unbounded loops, unknown intrinsics, unsupported classical control/profile, unsafe LLVM operations and arbitrary code execution; no JIT of untrusted IR. |
| F05 | F02,F03,F04 | Version IR/schema/serialization/hash, stable CLI/SDK imports and capability discovery; document exact QASM/QIR/backend compatibility. | Historical fixtures still load or migrate; unsupported syntax errors consistent; end-to-end from each supported format. |

### Phase N — high-performance CPU and advanced simulation

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| N01 | U06 | Competitive baseline before optimizing: scalar vs SSE2 vs Qiskit Aer state-vector and Stim stabilizer. Build reproducible runner, corpus and environment manifest. | Raw repeated metrics, parity first, comparable timing scopes, thread count, memory, versions. Follow §6; no selectively excluded slow results. |
| N02 | N01,F01 | Runtime CPU dispatch scalar/SSE2/AVX2/FMA where supported, portable fallback, safe alignment and tails; retain reference implementation. | Feature detection not compile-only; forced dispatch tests including unsupported feature refusal; differential across strides/targets, random complex states, f64 tolerance; sanitizer/Miri where applicable and ABI/unsafe review. |
| N03 | N02,F03 | Specialized 1q/2q kernels, cache-aware iteration, bounded parallel state-vector execution, measured threshold and optional gate fusion. | No data race, no oversubscription, checked indexing, serial/parallel parity, deterministic seeds where promised; compare 1/2/4/... available threads and peak RSS; keep only measured beneficial default paths. |
| N04 | N01 | Optimize stabilizer tableau storage/phase updates and sampling where profiling justifies it. | Stim and analytic parity incl nontrivial Clifford signs, 100/500/1000q tractable cases, report latency/RSS and reject non-Clifford. |
| N05 | N03,N04 | Implement accurate resource estimator with checked arithmetic and cross-worker CPU/RAM limits; tune according to measured workloads. | No OOM from oversize requests; reservation vs observed peak headroom; cancellation and failure reclaim; large state output separately capped. |
| N06 | U06,F05 | Implement noise/density or trajectory backend via vetted Aer or equivalent. Expose explicit channel parameters, model version, seed, precision, capability and provenance. | Analytic bit/phase flip, depolarization, amplitude damping, trace/positivity checks for small cases, noisy Bell vs independent oracle; reject invalid channels and unsupported dynamic behavior. Not calibrated hardware unless actual calibration data supplied and validated. |
| N07 | U06,F05 | Implement MPS/tensor-network backend using vetted library (Aer MPS, cuTensorNet where appropriate, or equivalent). Exact mode bounded; approximate mode explicit. | Small exact parity; low-entanglement larger circuit; high-entanglement stress and bond/truncation limit; discarded-weight metadata where supported, no invented global error bound; no silent approximation. |
| N08 | N05,N06,N07 | Integrate all CPU/advanced methods into registry, compiler and planner; explicit selection and result kinds. | Auto method selects compatible resources; unsupported/noisy/exact cases fail closed; CLI/SDK/HTTP end-to-end, provenance distinguishes native from external engine. |
| N09 | N08 | Repeat fair competitive benchmarks, profile hot spots, retain old path if faster; document assembly scope, portability and actual wins/losses. | Raw paired comparison vs baseline and competitors; no release requirement to beat competitors; investigate regressions per §6; reproducible report and final dispatch defaults. |

### Phase G — real GPU runtime (mandatory)

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| G11 | U04,N05 | Probe actual CUDA driver/device and compatible cuQuantum SDK, native Windows or existing WSL Linux. Install compatible user-space dependencies in isolated env if allowed; pin actual tested versions. | `nvidia-smi`/driver and real context or equivalent successful probe; no host driver modification; CPU-only build succeeds with no CUDA; missing driver reported explicitly. |
| G12 | U04,F05 | Implement real cuStateVec or supported CUDA state-vector backend; isolated worker/FFI lifecycle, explicit matrix/layout/endianness, f64 and optional f32, asynchronous synchronization/error propagation. | Real production path calls CUDA/cuStateVec; feature build/import test, offline contract tests; no CPU fallback masquerading as GPU. Implement and build the SDK bridge even if G11 device verification is blocked; actual device tests belong to G14. |
| G13 | G12,N05 | Device residency, checked VRAM workspace/transfer estimation, reservation/concurrency, sampling/expectation, cancellation and cleanup. | Actual GPU memory management tested, too-large requests reject preallocation, bounded workers, device errors typed, no VRAM leak in repeated runs. Unsupported dynamic circuits explicitly rejected or truly implemented. |
| G14 | G11,G13,U06 | Real authorized local GPU verification (no external paid GPU). | Actual device/kernel proof and versions; CPU/GPU f64 state parity <=1e-9 on diverse small corpus, exact/sampled expectation parity, f32 separate documented tolerance, nonadjacent gates/bit order, OOM/cancel/restart tests; no fake device. |
| G15 | G14,N09 | CPU/GPU crossover calibration and benchmark incl transfer/initialization/queue, memory limits and repeated batches; planner uses measured uncertainty. | Comparable end-to-end and kernel timings, no VRAM overcommit, CPU wins small cases if measured, actual fallback only if policy allows equivalent method and provenance. |
| G16 | G15 | Ship GPU installation/doctor/feature package and examples across actually tested environment. | Clean isolated GPU setup smoke, CPU package unaffected; if WSL needed document executable path/bridge and test real CPU↔GPU worker connectivity. |

### Phase Q — production provider adapters, offline verified, live tests excluded

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| Q11 | U04,F05 | Versioned bridge protocol and actual SDK contracts; credential-reference schema, secret isolation, dependency pinning, strict local message validation, transport injection boundary. | Real pinned SDK imports in isolated env; protocol/schema and hostile reply tests; no provider auth at import/discovery by default, no credentials in repo/logs/IPC. |
| Q12 | Q11 | Implement IBM Quantum Compute discovery, capabilities and supported IR→real Qiskit circuit→ISA transpilation using official SDK. | Actual `QuantumCircuit` and target/pass-manager types tested offline using local target fixtures; official SDK installed and signatures checked; mappings/parameter/classical register/layout semantics exact; reject unsupported features. |
| Q13 | Q12 | Implement IBM real submit/poll/cancel/retrieve/result/usage/reconciliation with actual `QiskitRuntimeService` and `SamplerV2` APIs (EstimatorV2 only for proven result contract). | Production call path reaches SDK method boundary in offline intercepted tests; build real SDK-compatible result objects where available; status mapping, multiple registers, shot counts, usage unknown, token expiry, timeouts, lost ack and restart. No fabricated idempotency. |
| Q14 | Q11 | Implement Braket discovery, device capability mapping, IR→actual Braket circuit/OpenQASM object, explicit region/device ARN, S3 destination configuration. | Real SDK circuit and local Braket simulator tests offline; QPU vs remote simulator distinction; output ordering normalized; no default S3 bucket creation or unapproved destination. |
| Q15 | Q14 | Implement Braket real quantum task creation, status/result/cancel/retrieve, AWS session/region, safe S3 result handling, documented client-token behavior. | Actual SDK task path exercised with stubbed transport/botocore and local fixtures; task ARN, structured result and error parsing; request idempotency verified against pinned API, retries never create fresh token after ambiguity; no credentials or live request. |
| Q16 | Q13,Q15 | Provider-independent conformance, job reconciliation, explicit cost reservation and unknown/stale policy, real configured registry. | Offline success path and fault injection for each adapter, pricing/usage distinctions, unsupported result kind, auth errors, throttling, job state transitions, cancellation/late results, malicious metadata; hardware-only never silently simulates. |
| Q17 | Q16 | Provider configuration, install extras/bridge packaging, CLI/SDK/HTTP integration and credential-free end-to-end tests. | Clean env installs actual IBM/Braket SDK; `doctor` detects installed vs configured; `plan` no auth/network when offline snapshot used; actual adapter process and transport boundary intercepted, not mock backend only; clear typed not-configured without keys. |
| Q18 | Q17 | Implement user-run live certification harness and onboarding runbook; separate read-only auth/discovery from explicitly armed submission. | Dry-run plan, strict authorization/cost/device gates tested; command defaults refuse paid/live access; no actual provider calls in agent run; generate test checklist and evidence schema for later owner/customer use. |
| Q19 | Q18 | LIVE_EXEMPT — IBM authenticated discovery/real physical QPU certification. | Record `NOT_RUN_NO_AUTHORIZATION`; no credential request, no fabricated receipt. User later runs documented live profile independently. |
| Q20 | Q18 | LIVE_EXEMPT — Braket authenticated discovery/real physical QPU certification. | Same exemption, independently recorded. No actual task/account/bucket/remote simulator submission. |

### Phase R — durability, process isolation and distributed operation

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| R01 | U05 | Durable queue rehydration and restart recovery; stable job IDs, atomic enqueue/claim/reservation and local replay semantics. | Kill at enqueue/claim/pre-dispatch/run/result-write/commit; queued jobs resume automatically; local pure idempotent compute retries bounded, external unknown never blind resubmit; no lost jobs/duplicate terminal results. |
| R02 | R01 | Replace thread-only isolation with supervised separate OS worker processes, versioned protocol, resource cap, shutdown and crash classification. | >=2 workers with separate PIDs and controlled process kills; unrelated jobs survive; worker panic/hang isolated; stale attempt results fenced, process exit cleans resources. |
| R03 | R02 | Coordinator leases, heartbeats, fencing epochs, bounded durable queue, fair dispatch and quota/reservation logic. | Deterministic clock and real-process expiry/reclaim, coordinator restart, clock skew handling, no duplicate terminal commit or reservation leak. |
| R04 | R03 | Remote worker protocol over established TLS (prefer mTLS), explicit trust roots and identity allowlist, scoped auth and configuration. | Real TLS socket handshake in isolated test topology, reject unknown/expired/mismatched/revoked-as-configured cert, plaintext and replay; no custom crypto; secure default loopback. |
| R05 | R04 | Independent network worker nodes with per-node capability snapshots and local resource reservations; typed remote jobs, bounded payload/result. | Coordinator plus >=2 independent worker nodes using real TCP/TLS and separate processes/state; Linux namespace/container/VM topology when available, otherwise actual separate processes and TLS endpoints; no shared-memory fake remote path. |
| R06 | R05 | Failure tolerance: worker loss, network partition, duplicate/out-of-order response, coordinator restart, drain and graceful cancellation. | Actual fault injection and repeatable e2e; late/stale results fenced, uncertain external work held, rescheduling only replay-safe local work; recover resources conservatively. |
| R07 | R06,G16 | Route distributed CPU/GPU jobs through same planner with explicit location, transfer cost, capability freshness and quotas. | Real local GPU worker plus CPU worker scheduling and result parity, unavailable resources reject correctly; no unauthenticated code execution or arbitrary remote command. |
| R08 | R07 | Deployment package (local compose or equivalent documented process launcher), health/readiness, metrics, config and backup/migration recovery. | Clean two-node launch and shutdown, restore from backup, rolling-compatible schema where supported; actual topology labeled precisely; no public deployment. |

### Phase A — adaptive intelligence and research (implementation mandatory, superiority not guaranteed)

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| A11 | U06,N08 | Verify existing Hoeffding union-bound adaptive estimator, derive confidence guarantees, support statistically valid fixed-shot and prespecified-look/anytime alternative. | Coverage protocol in §6, endpoint/degenerate distributions, bounded outcomes, weighted observable and precision semantics; no naive repeated Wald CI. |
| A12 | A11 | Implement variance-aware adaptive shot allocation for weighted Pauli terms, batch sizing and conservative confidence composition. | Actual controller runs; pilot/production sample accounting, global alpha/error budget, compatible samples only, caps, partial/unmet outcomes; compare against fixed and original Hoeffding. |
| A13 | A12,N09 | Benchmark adaptive estimators on held-out ideal/noisy workloads; measure total shots, overhead, target attainment and coverage. | Deterministic replayable seeds, paired comparison and negative results retained; if no safe improvement, retain baseline default but ship alternative feature flag. |
| A14 | N09,G15,Q16 | Calibrated cost/time/uncertainty model with local measured traces and provider synthetic/replay fixtures clearly labeled. | Train/validation/holdout split by workload family/time; separate actual vs synthetic, queue/transfer/compute units, unknown costs not zero, OOD/stale handling. |
| A15 | A14 | Implement Pareto/uncertainty-aware planner beyond scalar heuristic, hard feasibility filtering before ranking; explain rejected/selected candidates and tradeoffs. | Stable plan hashes, property tests all hard constraints, deterministic tie-break, conservative budget/quality predictions, offline replay and local real execution. |
| A16 | A15 | Implement experimental online prediction update and contextual bandit or bounded equivalent with cold-start, deterministic exploration seed, drift detection, logging and kill switch. | Real runnable strategy (not research memo), learning trace and holdout replay; no remote exploration or spending; hard constraints pre-filter every action; rollback/baseline default if not promoted. |
| A17 | A16,Q16,N06 | Implement noise-aware routing proxy, calibration-age and uncertainty policy, explicit limitations. | Test with local known noise model and clearly synthetic/recorded provider snapshots; rank/quality error measured against available ground truth; unknown fidelity not promised; actual QPU validation remains exempt. |
| A18 | A12,A15,R07 | End-to-end typed hybrid workflow DAG (VQE and at least one parameter sweep or QAOA small example), adaptive shots/planning at independent iteration boundaries, exact classical reference. | DAG rejects cycles/unbounded tasks, cancellation/checkpoint/resume, parameter provenance; VQE energy agrees with exact small Hamiltonian within declared statistical error; no silent ideal/noisy/hardware mixing. |
| A19 | A13,A16,A17,A18 | Reproducible research report: compare baseline, proposed methods and prior art; promotion decision by preregistered gates. | Raw data, scripts, figures/tables, environment and holdout hashes; local actual vs synthetic separated; no invented quantum advantage. Negative or inconclusive result valid only when all experimental implementations and tests exist. |

### Phase E — user-facing product, certification and release

| ID | Dependencies | Implementation | Acceptance / evidence |
|---|---|---|---|
| E01 | F05,N08,G16,Q17,R08,A18 | Unify CLI commands, Python SDK and versioned HTTP APIs; feature discovery, errors, JSON/schema, plan explanations, cancellation, durable jobs, policy config. | All entry points use same core; local CPU/GPU/noise/MPS/QIR and offline providers verified; no GIL deadlock; external execution never enabled by default. |
| E02 | E01 | Secure multi-user HTTP mode with TLS/auth/ownership/quotas, separate worker trust; retain loopback single-user default. | Unauthorized access, cross-tenant IDs/results, token rotation, payload/resource limits, replay, log redaction, fail-closed nonloopback settings. No custom auth crypto; explicit bounded single-user alternative. |
| E03 | E01,Q18 | User docs, compatibility matrix, provider onboarding, SDK typing, tested tutorial examples, migration from v0.1.0, product limitations. | All commands copied into docs run in clean environment; provider examples dry-run only; live steps clearly future-user-authorized. |
| E04 | E02,R06 | Adversarial/fault/fuzz suite and independent security audit (unsafe SIMD/FFI, parser, QIR, TLS, providers, SQLite, authorization, budget, dependency CVEs/licenses). | Bounded fuzz corpus and sanitizer/static checks where supported, no unresolved high/critical findings; actual dependency advisory check, SBOM, redaction; no suppressing failures. |
| E05 | N09,G15,A19,E01 | Final benchmark suite and scientific certification, versioned raw metrics and reproducibility instructions; run on release tree. | Full §6 methodology, comparative results incl regressions; preserve historical measurements separately; report actual GPU and distributed tests, provider offline only. |
| E06 | E03,E04,E05 | Build local release binaries, optional GPU/provider extras, Python wheel, source archive, worker/coordinator launcher, signed-by-checksum manifest, SBOM and LICENSE/NOTICE. | Isolated clean-room install and smoke per package, actual dependencies included/declared, no hidden dev path; CPU build works without optional SDKs; checksums verified; no public publish. |
| E07 | E06 | Fresh reviewer pass: inspect evidence, code, gates, artifact integrity, task crosswalk, docs vs actual commands and known limitations; fix findings. | Review not just prior summary; new regression tests for findings; rerun release on final tree. Only claim independent agent review if distinct reviewer actually used; otherwise separate self-review pass documented. |
| E08 | E07,Q19,Q20 | Final certification and handoff with all mandatory gates, exempt live statuses, source tree hash and exact user commands. | Terminal policy in §9; exemption statuses count as prerequisite recorded, not PASS; no other intentionally deferred features, no unresolved internal failures; all final evidence current. |

## 5. Provider implementation contract — no API key is required to finish engineering

This section is especially important: a real integration is not a fake provider that happens to satisfy a Rust trait. Implement production calls, prove the adapter offline, and leave only live network/auth/QPU validation to future users. Users must not need to modify source code, implement an adapter, replace mock methods or edit Python to execute real jobs.

### 5.1 Separate verification layers

| Layer | Required now? | Meaning |
|---|---|---|
| L0 — core contract | YES | Typed IR, capability, policy and result contracts, explicit hardware mode. |
| L1 — actual upstream SDK installed | YES | Real pinned packages import, ABI/API signatures verified, production bridge builds and starts. |
| L2 — real SDK serialization and local compiler | YES | Real circuit and target objects, actual transpilation/lowering, result mapping and official local simulator where available. |
| L3 — intercepted provider transport | YES | Production adapter functions invoke real SDK methods or actual official API client; SDK boundary/HTTP or botocore stubbing intercepts all network. Verify request shapes, responses, failure and lifecycle handling. |
| L4 — integrated offline QRT E2E | YES | CLI/SDK/API -> coordinator -> real adapter -> intercepted SDK transport -> normalized result -> durable ledger; genuine executable production adapter code, no fake live result. |
| L5 — authenticated provider account/device discovery | NO | `NOT_RUN_NO_AUTHORIZATION` for IBM and Braket. |
| L6 — physical QPU submit/poll/result/cancel/usage where applicable | NO | `NOT_RUN_NO_AUTHORIZATION` for IBM and Braket. Actual user runs only when they deliberately authorize. |

Mock results retain `mock`/`provider_contract_test` provenance; offline provider fixtures never appear to application callers as hardware measurements. L3 fixtures derive from pinned SDK models/official docs; use realistic errors and response objects, not invented endpoints. If the SDK has no stable transport injection mechanism, use an explicit narrow boundary with actual SDK objects, patch genuine SDK entrypoints and also test request/response parsing against published models. Explain residual verification gap. Never alter SDK internals to make an unsupported call appear successful. Keep fake provider (B03) distinct from provider contract tests. Tests cannot require real API keys, cannot make outbound provider requests, and cannot incur costs. Use network-denied subprocess where feasible, dummy credentials only in test fixtures with no egress and unmistakable non-secret values, SDK metadata discovery disabled (e.g. cloud instance metadata), and a trap test that fails on attempted provider traffic.

### 5.2 Backend configuration and end-user onboarding

Propose a versioned configuration file and typed CLI/SDK config, with examples validated in tests. Use only credential *references*, never store secret values in repository or command-line flags. Support an explicit env var / provider-native credential profile reference, not opportunistic scanning of default accounts. Provider SDK may use explicitly selected native credential mechanism at user runtime; automatic fallback to unrelated accounts prohibited. User must select provider/device/region/instance where applicable; endpoints must be official or explicitly approved via validated allowlist. Distinguish `SDK_MISSING`, `NOT_CONFIGURED`, `CONFIGURED_NOT_VERIFIED`, `OFFLINE_CONTRACT_VERIFIED`, `AUTHENTICATION_FAILED`, `AUTHORIZATION_REQUIRED`, `LIVE_VERIFIED` with evidence; installing SDK is not account verification. `backends list` and default doctor run without credentials or provider network. User-initiated authenticated discovery later is separately opt-in.

Illustrative config (adapt to validated schema, include an actual example in repo):

```toml
[execution]
allow_remote = false
allow_live_qpu = false

[providers.ibm]
enabled = false
credential_env = "QRT_IBM_TOKEN"
# instance/channel/region according to pinned supported IBM SDK
# device_allowlist = ["<user-selected-device>"]

[providers.braket]
enabled = false
# aws_profile = "<explicitly-selected-user-profile>"
# region = "<user-selected-region>"
# result_s3_uri = "s3://<existing-user-bucket>/<approved-prefix>"
# device_allowlist = ["<user-selected-arn>"]
```

Do not invent actual backend names, ARN, instances, cloud pricing or credentials. Use placeholders clearly labeled in user docs; defaults stay disabled. User fills configuration and provides credentials outside source code. Provide `qrt providers doctor` (offline by default), `qrt providers discover` (explicit authenticated future-user command), `qrt plan` (no submit), `qrt run` (requires opt-in for live), `qrt job status/result/cancel` and live certification commands. Test exact implemented syntax. Dry-run can use fixture snapshots clearly labeled; execution requires fresh real metadata where needed. Explain that configured credentials alone do not authorize submissions. On a user-authorized live invocation require deliberate opt-in, backend allowlist, explicit mode, shot/task/concurrency limits, validated currency/budget and conservative reservation; if enforceable upper cost bound unavailable, fail closed under hard cost policy. Avoid claiming provider estimates prevent all provider-side charges. Do not enable a setting for users automatically.

### 5.3 IBM concrete implementation target

- Use official pinned `qiskit`, `qiskit-ibm-runtime`, Qiskit Runtime service and supported V2 primitive interfaces (verify exact APIs and installed versions). Prefer SamplerV2 for measured counts; add EstimatorV2 only where semantic mapping and uncertainty/mitigation options are explicitly supported and tested. Never guess V1/V2 result layout. Provider options that alter semantics must be explicit. No sessions/batches with implicit cost or hidden retries by default.
- Translate supported QRT IR into Qiskit circuits with correct classical register/bit mapping, param bindings, mid-circuit/control support checks, observable layout if applicable. Use provider ISA target and supported transpilation; keep mapping/provenance and reject unsupported gates/results before submit. `Target` fixtures offline should exercise connectivity/direction and multiple registers; no remote target lookup in tests. Explicitly capture calibration timestamp and unknown fields, not assumed ideal fidelity.
- Discover actual backend properties/capabilities/limits on authorized future user runs, classify quantum vs simulator. Submit through real service + primitive path, return actual SDK job ID, persist before returning success; poll via documented status, retrieve via service/job API, cancel via supported method. Preserve raw sanitized metadata and QRT attempt IDs. Use actual result objects/fixtures in contract tests, include multi-register ordering, partial/error/cancelled states, shot count, usage. Reject unknown job status conservatively.
- Document official API semantics on idempotency and job lookup. If submit response is lost and no stable idempotency/reconciliation key is guaranteed, retain `submission_unknown` and hold reservation, do not retry creation or switch provider. Use job tags/metadata only if pinned SDK supports them; ambiguous matching is not proof of identity. Retry safe reads with bounded backoff/jitter; no blind retries on paid writes. Provider queue and cost metadata can be missing; unknown is not zero.

### 5.4 AWS Braket concrete implementation target

- Use pinned official Amazon Braket SDK and AWS client stack, with configured explicit profile/session/region. Verify `AwsDevice`, supported circuit/OpenQASM classes, `AwsQuantumTask` (or documented equivalent) and `CreateQuantumTask` contract. Do not blindly assume a high-level SDK forwards an idempotency token: inspect pinned implementation/API; use supported official lower-level client if necessary for stable client token. Preserve token per attempt before submission. No new token on uncertain retry; use provider idempotency only within documented scope and matching payload. No invented APIs.
- Validate real device ARN and capability snapshots, task action type and supported gates/shots, explicit S3 destination (existing user-approved bucket/prefix), region, and actual device category. No bucket creation, cloud provisioning, cross-account fallback, remote simulator submission or external cloud credential lookup during tests. Use local Braket simulator to test supported lowered circuits and normalization. Keep S3 access bounded to expected destination, enforce size/schema, do not follow arbitrary URLs or read attacker-chosen locations from untrusted result metadata.
- Actual future-user submit/poll/result/cancel/retrieve via official SDK/API; durable task ARN, statuses, read/late/cancel handling and result decoding. Stub real AWS client operations and verify request parameters including token, shots, device, action and destination. Exercise completed/failed/queued/unknown tasks, permission errors, throttling, lost response and restart, unavailable results, actual task-result classes where available. Costs include known per-task/per-shot and storage/other applicable components; actual billing may be delayed. Hard budget rejects unknown or stale upper estimates. Store estimated/reserved/reported/billed separately; do not treat local estimate as invoice.

### 5.5 Shared financial and operational safety

Use durable dispatch intent with canonical plan hash, provider identifier, attempt key, bounded reservation and state before any side effect. Transaction boundaries ensure only a fenced active attempt may submit. Serialize duplicate submissions; support caller idempotency keys as QRT contract without asserting provider idempotency. Unknown submission is a first-class nonterminal state with explicit reconciliation workflow; no auto-fallback to another hardware/sim. Cancel request is not cancellation confirmation, and cancellation is not a guarantee of no billing. Do not release reservations prematurely. If actual charge exceeds estimate, account for it and block subsequent jobs as appropriate; report policy violation. Treat real provider responses as untrusted bounded input. Every result must preserve origin/backend/mode/job ID and capability/compile/parameter/shot provenance; do not pool incompatible observations.

The live certification harness must require explicit invocation, configured account, allowlist, spending ceiling and tiny workload, and never run under release-v1 profile. Build/test dry-run and refusal gates with credential-free fixtures. Actual user may choose read-only verification, then explicit real execution, and optionally explicitly authorized cancellation scenario; never claim live validation from offline tests. Report Q19 and Q20 exactly as exempt in this run.

## 6. Independent correctness, performance and research protocol

### 6.1 Mathematical correctness

Reference implementation must remain independent of optimized kernels. Use NumPy dense matrices for small cases, Qiskit Statevector/Aer for external numerical oracle and Stim for independent Clifford comparison. Do not compare only the same transpiled/lowered IR in two engines if lowering is what is under test: generate independent source fixtures and compare original semantics. Cover asymmetric target/control order, nonadjacent qubits, Y/phase signs, global phase vs controlled phase, register order, reset, measurements, branching, parameter binding, compiler transformations and unsupported feature rejection. Include zero/one/many gates, qubit boundaries, nonfinite parameters, oversized indices and invalid state. Compare normalized complex state up to global phase when allowed, exact probability and observable values, not only measurement counts (which can hide phase errors). Numerical tolerances declared before runs, tighter historic tests retained where appropriate. For small f64 unitary corpus phase-aligned L2 <=1e-10 and norm error <=1e-10; actual GPU f64 <=1e-9; f32 separate explicit tolerance and no f64 claim. Any relaxation requires scientific justification, retained old failing evidence and review, not just to obtain pass. Track maximum, percentiles and counterexamples. Dynamic/trajectory tests compare exact branch distributions where possible or statistically calibrated sampling; independent RNGs need not give identical shots.

Run deterministic seed corpus and fuzz parser/IR/deserialization/QIR/result messages. Include deep recursion/expansion, huge requests without allocation, NaN/inf, path traversal, malformed UTF-8 where accepted, cancellation and memory pressure. Use bounded fuzz runs with fixed regression seed plus variable seeds; preserve crash repro. Rust unsafe review and supported sanitizers/Miri for applicable code; don't run Miri on unsupported assembly path and pretend it checked it. Test both SIMD-disabled and enabled, actual hardware feature dispatch, platform ABI and safe wrapper preconditions. No unchecked allocation or unsound FFI.

### 6.2 Statistical contract

Declare estimand, sample range, independence/conditional assumptions, confidence and absolute error. For independent bounded Pauli outcomes in [-1,1], a fixed-N two-sided Hoeffding half-width can be `sqrt(2 * ln(2/alpha) / N)` (clip interval to valid range). At repeated looks use a prespecified alpha allocation with sum <= total alpha (e.g. alpha_j = alpha/(j*(j+1))) or a mathematically justified anytime-valid confidence sequence. Do not reuse a fixed-N interval at optional stopping. If estimating Bernoulli [0,1], use the correct distinct factor. Weighted sum of terms needs a global alpha allocation and conservative weighted error composition, e.g. sum |w_i| h_i when each interval holds jointly; exploit covariance only with valid derivation. Separate pilot selection and inference or use appropriate valid adaptive construction. Changing devices, noise models, mitigation settings or parameter values can change estimand; do not aggregate without equivalence proof and policy. Sampling uncertainty does not bound hardware bias. Return actual achieved interval, stop reason, shots and any unmet target. For exact simulator expectation, do not assign fake sampling confidence.

Before comparing algorithms register dataset split, seeds, estimands, target error/confidence, budgets, looks, max shots and stopping rules. At least 2,000 repeated trials per core scenario (increase when needed for uncertainty), with p near 0/1 and 0.5, Pauli ±1/deterministic cases, multiple weighted terms, disparate variances and max-budget termination. Use binomial confidence intervals for observed coverage and disclose Monte Carlo error; compare nominal 95% against empirical coverage with a predeclared tolerance (e.g. lower one-sided 99% coverage bound >=0.93 for this finite simulation protocol, with any persistent undercoverage investigated). A numerical coverage experiment does not replace proof. No selective dropping of budget failures. Report attainment rate, bias, interval widths, total shots, time and overhead for all trials; conditional metrics separately. Keep fixed, existing Hoeffding and variance-aware approaches runnable. If new estimator fails coverage, fix or disable as unsafe; a broken estimator cannot satisfy implementation gate just because baseline passes.

### 6.3 Benchmark design

Before optimization measure baseline checkout and preserve original measurements. Same workload, result semantics, precision, shot count, observable, transpilation/optimization level, seed policy, thread limits, process isolation, warmup, machine power state and memory budget as far as practical. Record actual Rust compiler flags, CPU/GPU model, clocks if available, OS/driver, Python package versions, thread counts, SIMD path, RAM/VRAM, corpus hashes. Avoid simultaneous unrelated workloads where possible; record contention. Use release builds, no debug vs release comparisons. Measure separate kernel-only (where equivalent), circuit preparation/compile, transfer/init, sampling, end-to-end and service overhead. Qiskit Aer and Stim baseline use native optimized methods and explicit thread settings; do not force competitors to slow Python per-gate loop. Compare Python SDK E2E separately from native Rust API. GPU compare actual CPU/GPU; include H2D/D2H and warm/cold timings, synchronization. For noise/MPS use compatible precision, truncation and model; compare error and time together. Do not compare exact results against approximate ones without disclosing.

Corpus minimum:

- Bell/GHZ, product states, random shallow and deep generic circuits, QFT/inverse, parameter sweeps, small VQE/QAOA, different control/target strides, dynamic/terminal measurement, Clifford, low/high entanglement MPS stress and noise models.
- State-vector 8, 12, 16, 20, 24, 26, 28 qubits only if memory estimator and real headroom permit; try smaller configurations when limits apply. Do not allocate unsafe size just to hit number. Report max tested, not theoretical limit. Stabilizer 100/500/1000 qubits on appropriate Clifford circuits, not universal. GPU sizes spanning actual memory/crossover. CPU/GPU exact f64 vs f32 separately. Fixed/adaptive shots across several budgets. Distributed queue under mixed job sizes, crashes and backpressure.
- Warmup >=3, measured repetitions >=10 for quick/expensive and >=30 for representative fast cases (adaptive repetition based on duration documented); randomized/interleaved execution order, paired workloads, raw measurements, median/p95 and variability, memory and throughput, confidence intervals where meaningful. Long tasks may use bounded repetitions with transparent uncertainty. Never discard outliers silently. Reproduce on release candidate after changes.
- Compare QRT scalar, SSE2, AVX2/FMA, serial/parallel, old release and optimized build, Qiskit Aer state-vector, Stim Clifford, GPU actual, advanced simulation backends. Show speedup ratios only same semantics/timing scope. If competitor uses a different method, label it separately. Investigate >10% median regression on representative previously supported workload under paired conditions; fix, retain faster old path, or document a reviewed correctness/resource tradeoff. No requirement that QRT beat incumbents, no fabricated benchmark target. If no measurable improvement, baseline remains default and optimized path must still be safe/functional if shipped.

### 6.4 Planner and online learning experiments

Use measured local CPU/GPU/advanced simulator traces for real metrics; provider trace may be synthetic or public replay, clearly labeled. Never invent real calibration, billing or queue data. Use grouped holdout by circuit family/time/device and predeclare objectives, cost estimates, constraints, drift patterns and metrics. Compare first-eligible/static heuristic, fastest estimated, min cost, Pareto uncertainty strategy, online model and contextual bandit. Include cold-start, unavailable/unknown costs, OOD workloads, stale snapshots, overload and drift. Hard feasibility filter before exploration and every dispatch, zero hard policy violations in tests. Exploration never on billable or unauthorized resources. Use virtual clock and deterministic replay; no future holdout labels fed into online predictions. Report regret relative to known feasible oracle only where replay makes that well-defined, prediction error/calibration, tail latency, cost, success rate, overhead and failure modes. Online state versioned and recoverable, no leakage of tenant/secret data. Promotion gate: valid correctness/coverage, zero hard-policy violations and evidence of practically meaningful improvement (predeclare >=10% median primary metric improvement with paired confidence interval supporting improvement, no material failure/tail regression). Keep baseline if inconclusive. Mandatory experiment can end `BASELINE_RETAINED`; mandatory implementation cannot be omitted. Same for noise-aware routing: proxy quality validated in controlled simulated/replay conditions only; live real-world quality remains explicitly unverified.

### 6.5 Evidence outputs

Write raw machine-readable JSON/CSV and scripts, not only formatted summary. `docs/reports/{AUDIT,SIMULATOR_PARITY,COMPETITIVE_CPU,GPU,ADVANCED_SIM,PROVIDER_OFFLINE,DISTRIBUTED,ADAPTIVE_SAMPLING,PLANNER_EVALUATION,RESEARCH_FINDINGS,SECURITY,CERTIFICATION}.md`; `artifacts/benchmarks/{raw,summary}/`; corpus/seeds/fixture hashes and provenance, failed trials and exact rerun commands. Each table states measured vs estimated vs simulated. No quantum advantage claim, no scientific novelty claim without prior-art study and evidence. Cite primary literature and exact upstream revisions in repo. Include a short falsifiable next hypothesis even if no win.

## 7. Integration and user acceptance matrix

Run these from clean installs with actual target CLI and SDK; update examples when interface changes. Include exact commands in docs and harness. Real execution only on local permitted hardware; provider examples offline/intercepted.

| Scenario | Required verification |
|---|---|
| First-time install | CPU-only clean-room CLI binary + wheel, no CUDA/provider SDK or credentials required for CPU; simple Bell counts and JSON provenance. |
| General program | OpenQASM and QIR supported subset, builder APIs, analyzer/compile/plan, QFT, unsupported syntax/semantics typed errors. |
| Auto simulator | State-vector vs Clifford vs MPS/noise eligibility, explicit approximate policy, observed memory and result contract. |
| Local GPU | Actual GPU program via CLI/Python, parity, actual device label, resource enforcement and cancellation; no simulator mislabeled GPU. |
| Adaptive | Fixed and adaptive Pauli estimate, achieved interval, caps, partial results; VQE/sweep workflow with exact reference and resume. |
| IBM offline | Install real optional SDK, construct/transpile actual supported circuit, exercise adapter production lifecycle with network interception, no key; not-configured errors outside test harness. |
| Braket offline | Install real optional SDK, actual SDK local simulator and production adapter transport tests, explicit region/device/storage; no key; no AWS traffic. |
| Future live use | Docs and dry-run verify setup/authorization controls, Q19/Q20 not executed. No code changes required for configured supported devices. |
| Durability | Stop/restart coordinator with queued/running work, reclaim safe local work, fence stale attempts, ambiguous external work held, no double commit/spend. |
| Distributed | Two separate process nodes via TLS, real CPU/GPU execution, network/worker fault recovery, no unauthorized workers. |
| Service | Versioned HTTP, authenticated user isolation and limits, local-only default, TLS for nonloopback, no arbitrary remote code. |
| Security | Parser/IR/worker/provider adversarial inputs, dependency scan, secrets redacted, budget and resource hard constraints, no unresolved high/critical issue. |
| Release | Package, install, examples, checksums, migrations, compatibility matrix and evidence on final tree; no public publish. |

CLI UX minimum: help/version, doctor, backends list, analyze, compile/export, plan, run, estimate, jobs list/status/result/cancel/reconcile, serve, worker, benchmark and provider configuration/verification commands. Do not break existing spelling unnecessarily. Stable JSON and exit codes, human-readable explanations, no secrets. SDK should expose equivalent typed methods and exceptions; ship type stubs/examples. HTTP routes versioned, request and result sizes bounded, no raw shell/Python over network, support idempotency keys and pagination/ownership for job listings. Metrics include queue, execution, transfer, memory, reservations, errors and state counts without sensitive payload. Keep a single source of capability/policy enforcement across interfaces.

## 8. Original task crosswalk and mandatory closure

Reconcile original IDs individually against real source/evidence; table below is minimum mapping, not permission to ignore original criteria. Preserve old statuses historically and use v2 statuses independently. No original `DEFERRED_EXPERIMENTAL` or `BLOCKED_EXTERNAL` task stays unimplemented except original Q05/Q06 live checks. Do not count research-only D06 feasibility as ingestion.

| Original IDs | v2 closure |
|---|---|
| H01–H04 | U01–U05, E04, E06 |
| I01–I05 | U06, F01–F05, E01 |
| S01–S07 | U06, N01–N05, N08–N09 |
| S08 | N06,N08 |
| C01–C04 | F03,F05,N05,N08,A14–A15 |
| B01–B04 | N08,Q11,Q16,R02,R07 |
| P01–P04 | A14,A15,R01–R03 |
| P05 | A14,A15,A19; reconcile missing historical ID in U02 |
| X01–X05 | R01–R06,Q16,E01 |
| A01–A05 | A11–A13,A18,A19 |
| A06 | A16,A19 — working online method + evidence mandatory |
| G01–G03 | G11–G16 — actual GPU verification mandatory |
| G04 | N07,N08 — real tensor/MPS backend |
| Q01–Q04 | Q11–Q17 — real production IBM/Braket adapters offline verified |
| Q05–Q06 | Q19,Q20 — live authorization exemption only |
| Q07 | A17,A19 — implemented proxy and offline experiment |
| D01–D03 | R01–R03,E01,E03,E06 |
| D04 | R04–R08,E02 — real TLS network workers |
| D05 | E03,E06 |
| D06 | F04,F05 — working supported QIR import |
| T01–T06 | U06,N09,A19,E04–E08 |

## 9. Final release gate and handoff

Run all relevant profiles from final code tree. Suggested aggregate (implement as actual harness target, do not merely paste output):

```sh
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py verify --profile release-v1
python harness/run.py report
```

`release-v1` includes formatting, all workspace tests and lint (no silent exclusion of Python/optional feature code; if incompatible feature matrix, lint/check separate configurations), independent NumPy/Qiskit/Aer/Stim, full IR/QIR/compiler, real GPU build+run, advanced simulator tests, provider SDK and production adapter offline conformance with egress trap, real process/TLS topology, recovery fault injection, statistical and research verification, security/advisory scan and SBOM, competitive benchmarks, CLI/SDK/HTTP E2E, release packaging and clean install. Q19/Q20 intentionally exempt and excluded from execution; aggregate report must list them with reason. Mandatory gates require positive evidence, not only tests asserting unavailable. For hardware-dependent numerical benchmark gates use real local measurements; if device truly inaccessible, full release is blocked. No mandatory gate allowed status `DEFERRED_EXPERIMENTAL`. Ensure final code and all artifacts relevant to gate share same code tree hash; documentation-only evidence commit may follow with explicit content hash scope. Verify no code changes after gate without rerun.

Machine-readable certification schema includes `release_state`, `source_commit`, `source_tree_hash`, `verified_platforms`, `mandatory_task_total`, `mandatory_done`, `mandatory_failed`, `mandatory_blocked`, `live_exempt`, `profiles`, `provider_verification_matrix`, `research_decisions`, `artifact_hashes`, `known_limitations`, `blocker_attempts`, `reproduction_commands` and historical crosswalk. Use exact counts from validated ledger. Provider states are separate from product gate:

- `IBM_ADAPTER_IMPLEMENTED` / `IBM_OFFLINE_VERIFIED` only when Q12–Q17 evidence passed; `IBM_LIVE_NOT_RUN_NO_AUTHORIZATION` this run.
- `BRAKET_ADAPTER_IMPLEMENTED` / `BRAKET_OFFLINE_VERIFIED` only when Q14–Q17 evidence passed; `BRAKET_LIVE_NOT_RUN_NO_AUTHORIZATION` this run.
- `GPU_VERIFIED` only actual local GPU evidence; `GPU_NOT_VERIFIED` otherwise.
- `MULTINODE_TLS_VERIFIED` only actual separate nodes and TLS; physical host count reported, no `MULTIHOST_VERIFIED` claim if one physical machine.
- Research outcomes independent of implementation done, default algorithm promotion separately documented.

Final deliverables: existing README improved; architecture/spec/security/ADR/compatibility; complete runnable CLI/SDK/provider/GPU/worker docs; release notes and migration from v0.1.0; v2 task ledger and source crosswalk; raw evidence and reports; source/binaries/wheels and feature extras with SHA256 and SBOM; `docs/HANDOFF.md` and a new `QRT_V1_IMPLEMENTATION_REPORT.md` (owner-readable Turkish or English) with actual task counts, final gate state, exact paths/commands, measured improvements/regressions, deviations, blocker attempts and live-only limitations. Do not claim public publishing. Do not erase original artifacts.

Terminal states:

| State | Required condition |
|---|---|
| `QRT_V1_READY_PROVIDER_OFFLINE` | All mandatory rows DONE with evidence, release-v1 PASS, GPU and multi-node actual verification PASS, both real adapters offline verified, only Q19/Q20 LIVE_EXEMPT; no unresolved high/critical findings. |
| `QRT_V1_BLOCKED` | Genuine external environment prevents a mandatory gate despite documented recovery attempts; every independent feasible task completed. No ready claim. |
| `QRT_V1_FAILED` | Mandatory internal failures or unremediated correctness/security issues; preserve repro and exact next work. No ready claim. |
| `INCOMPLETE_HOST_LIMIT` | Host stopped before feasible tasks finished; persisted exact resume. Not a completed release. |

Agent must not voluntarily stop after audit, performance, adapter phase or initial green. Continue until terminal conditions, repair failures, and avoid asking owner. Exempt live checks must not trigger follow-up credential request. If user later supplies credentials to their own installed product, user-run instructions suffice; no additional implementation should be necessary for supported device features. Full live certification remains unearned until user-authorized tests actually run.

## 10. Upstream references and version verification

Use authoritative docs for actual installed/pinned versions. These are starting references, not a guarantee that a given method signature/version is supported. Record actual version, reference URL and retrieval date; use package metadata, official source and documented API, not invented versions. No need to ask owner which version; choose a mutually compatible supported set and lock it. Public dependency retrieval within environment authorization only.

- IBM Sampler quickstart: https://quantum.cloud.ibm.com/docs/en/ibm-quantum-compute/get-started-with-sampler
- IBM RuntimeJobV2: https://quantum.cloud.ibm.com/docs/en/api/qiskit-ibm-runtime/runtime-job-v2
- IBM monitor/cancel: https://quantum.cloud.ibm.com/docs/en/ibm-quantum-compute/monitor-job ; retrieve results: https://quantum.cloud.ibm.com/docs/en/ibm-quantum-compute/save-jobs
- AWS Braket task SDK: https://docs.aws.amazon.com/braket/latest/developerguide/braket-monitor-tasks-sdk.html ; building circuits: https://docs.aws.amazon.com/braket/latest/developerguide/braket-get-started-run-circuit.html ; cost policy: https://docs.aws.amazon.com/braket/latest/developerguide/braket-pricing.html ; official API CreateQuantumTask: https://docs.aws.amazon.com/braket/latest/APIReference/API_CreateQuantumTask.html
- Braket SDK source: https://github.com/amazon-braket/amazon-braket-sdk-python ; verify exact pinned source/SDK docs.
- NVIDIA cuStateVec: https://docs.nvidia.com/cuda/cuquantum/latest/custatevec/index.html ; installation: https://docs.nvidia.com/cuda/cuquantum/latest/getting-started/index.html ; WSL: https://docs.nvidia.com/cuda/wsl-user-guide/index.html
- QIR Alliance specification: https://github.com/qir-alliance/qir-spec ; Base profile: https://github.com/qir-alliance/qir-spec/blob/main/specification/profiles/Base_Profile.md
- Qiskit Aer: https://qiskit.github.io/qiskit-aer/stubs/qiskit_aer.AerSimulator.html ; Stim: https://github.com/quantumlib/Stim ; OpenQASM: https://openqasm.com/versions/3.0/intro.html
- Research: Aaronson & Gottesman (2004) stabilizer simulation; Hoeffding (1963) bounded sums; Howard et al. (2021) time-uniform confidence sequences; adaptive measurement allocation, MPS, Qonductor/heterogeneous scheduling literature. Validate actual papers and compare prior art before novelty claims. Original references preserved below.

## 11. Start now

Read this complete contract and historical appendix, inspect current repo and old evidence, then execute U01 followed by U02. Generate the machine-readable task graph from the v2 task tables. Work through every dependency-ready task, continuously running verification and preserving checkpoints. Do not ask the owner any questions. Do not request provider credentials. Finish all feasible mandatory implementation and tests. The only planned missing tests are the real authorized IBM/Braket live groups. Deliver evidence, not another plan.

---

# Appendix A — original roadmap (historical baseline, not current completion policy)

The following is the original roadmap reproduced in full for self-contained requirements traceability. Its engineering requirements and regression contracts remain applicable except where explicitly expanded or superseded above. Its scope tags, optional deferrals, bootstrap instructions, live authorization options and terminal states are historical: the v2 main body governs. Do NOT restart the project, run Q05/Q06, or declare a local-only release sufficient based on this appendix. The existing repo and v2 ledger are the execution targets.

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
