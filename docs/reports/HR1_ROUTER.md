# HR1 Router â€” planner attribution, bounded caching and calibrated profiles

Status: **HR09â€“HR11 measured and passing on the current local tree.** This is
local engineering evidence; it is not live provider/QPU certification and it
does not claim hardware fidelity or universal speed.

Generated from actual runs on 2026-11-30. Source anchor: working tree at
`beff63b222a86521f817cdf2436e73f6b8b01ae8` plus the HR1 changes. Raw logs and
examples are reproducible with the commands below.

## Environment

| Item | Value |
|---|---|
| Host | Windows 11, AMD Ryzen 7 8845HS, 16 logical CPUs, 33.6 GB RAM |
| GPU | NVIDIA GeForce RTX 4060 Laptop GPU (~8 GiB), local CuPy bridge |
| Rust | rustc/cargo 1.85.0, Windows MSVC |
| Runtime | `qrt` 0.1.0, compiler `qrt-compiler-0.1.0` |
| External tools | Qiskit Aer / CuPy local bridge; provider fixtures stay offline |
| Source state | current dirty HR1 working tree (no commit/push performed) |

Laptop power/thermal state is uncontrolled. Twelve-to-fifty repetitions are
descriptive; p95 with small n is not a high-confidence tail estimate.

## HR09 â€” planner / Bell / adaptive attribution

Reproduce: `python tests/bench/hr09_planner_attribution.py`
Evidence: `artifacts/reports/hr09_planner_attribution.json`, raw
`artifacts/runs/hr09_planner_attribution/hr09_raw.json`.

The profiler records per-stage nanoseconds and counts actual work: circuit and
request hashes, optimizations/compilations, availability probes, support checks,
backend estimates, cache hits/misses and plan hashes. The plan hash and
explanation are stable across repeated identical plans at the same clock
second, with the cache both disabled and enabled.

Latest measured scopes (20 Bell plans unless noted):

| Scope | Cache off | Cache on |
|---|---:|---:|
| 20 plans | 2.333 ms | 0.428 ms |
| Bell E2E | 538 us | 198 us |
| Adaptive expectation | 357 us | 138 us |

Historical comparison (preserved artifacts, not old-binary reruns):

| Row | v1 | fcee573 | Current cache off | Current cache on |
|---|---:|---:|---:|---:|
| `planner_20_plans` | 259.1 us | 2.573 ms | 2.333 ms | 0.428 ms |
| `end_to_end_bell_run` | 241.6 us | 373.1 us | 538 us | 198 us |
| `adaptive_expectation_z` | 146.3 us | 444.2 us | 357 us | 138 us |

Attribution and explanation:

- **Planner ~9.93x historical ratio.** The v1 binary used a two-backend local
  registry. The post-v2 runtime registers five backends (local state-vector,
  local stabilizer, Aer noise, Aer MPS, local GPU). On the current tree the
  cache-off 20-plan median is 9.00x the v1 median and 0.91x the preserved
  fcee573 median, so the post-regression scope reproduces within ~9%.
  Availability probing for Python/GPU-backed candidates is ~92% of profiled
  cache-off plan time: 250 availability probes and 250 support checks over
  50 plans. The same planner over only the two v1-equivalent local backends is
  ~6â€“8x faster per plan than the five-backend registry.
- **Bell 1.54x historical ratio.** Repeated plan, compile, request-hash and
  availability work around a tiny job explains the historical delta. Cache-off
  Bell splits into plan-only ~0.18 ms and execute-after-prepare ~0.36 ms from a
  0.54 ms full run. The default HR10 cache removes the repeated planning work.
- **Adaptive 3.04x historical ratio.** This does not reproduce exactly on the
  current tree. The adaptive estimator/allocator source is unchanged between
  the v1 and post-v2 commits (`git diff` shows no estimator changes), and the
  cache-off adaptive scope is already below the preserved fcee573 median. The
  remaining delta is planner/availability overhead and host variance, not a
  changed adaptive algorithm.

The composition 9.93x/1.54x/3.04x is therefore attributable to registry growth,
repeated deterministic planning/compilation/hash work and measurement context,
with the adaptive row not exactly reproducible as an algorithmic regression.

## HR10 â€” bounded deterministic planner cache

Reproduce: `python tests/bench/hr10_plan_cache.py`
Cache tests: `cargo test -p qrt-engine planner::tests`
Evidence: `artifacts/reports/hr10_plan_cache.json`, raw
`artifacts/runs/hr10_plan_cache/hr09_raw.json`.

Cache contents are limited to deterministic artifacts:

- compiled/analyzed circuit, candidate evaluations and the selected estimate;
- capability snapshot fingerprint and a short-TTL availability snapshot;
- keyed on semantic circuit hash, full request fingerprint, registry
  capability fingerprint, current availability signature, compiler version,
  limits fingerprint and cost-model fingerprint;
- bounded by entry count (128) and bytes (8 MiB), LRU eviction, TTL expiry,
  snapshot-expiry invalidation, availability refresh and integrity check;
- authorization, spend reservation, tenant quotas and final admission are
  never stored. Planning remains pure; execution still revalidates.

Measured before/after (same process, identical requests):

| Scope | Before p50 | After p50 | Reduction | Before p95 | After p95 |
|---|---:|---:|---:|---:|---:|
| 20 plans | 2.399 ms | 0.425 ms | **82.3%** | 3.455 ms | 0.444 ms |
| Bell E2E | 510 us | 221 us | 56.6% | 718 us | 363 us |
| Adaptive E2E | 342 us | 179 us | 47.8% | 653 us | 221 us |
| Bell prepare/compile/hash | 221 us | 41 us | 81.5% | 398 us | 78 us |
| Adaptive prepare/compile/hash | 150 us | 42 us | 71.8% | 333 us | 65 us |

Compilations in the 50-plan profile fall from 50 to 1; cache hits are 49 with
only one miss per distinct request. The cache held 2 entries / 4,146 bytes in
the measured run; process peak working set was ~5.3 MiB. No material (>10%)
regression was observed in the measured default warm scopes. Cache-off planner
remains the baseline only for comparison.

Tests cover hit/miss, explanation/hash stability, request/target/shot changes,
entry eviction, cache expiry, capability-snapshot staleness, topology/snapshot
fingerprint changes, concurrent requests, tenant/allowlist isolation, tamper
rejection, and refusal to cache budget-admission failures.

## HR11 â€” calibrated backend profiles and predictions

Reproduce: `python tests/bench/hr11_calibration.py`
Evidence: `artifacts/reports/hr11_calibration.json`,
`artifacts/reports/hr11_backend_profiles.json`,
`artifacts/reports/hr11_cost_traces.json`.

Registry profiles now expose typed methods, gates/results, actual availability
and reason, snapshot source/TTL/age/expiry, evidence class, location/region,
configured device IDs (local CPU, CUDA default device, Aer bridge, provider
device), concurrency, memory/resource limits, calibration epoch/source/TTL,
checked integer price quotes and explicit freshness. Distributed coordinators
reuse the same backend profile contract on each worker; the local registry does
not impersonate a distributed or hardware device. Provider fixture metadata is
`offline_fixture`/`configured_live`, never live observations. Unknown prices and
stale snapshots stay explicit. Price arithmetic applies activation fee, shot
granularity, minimum charge and checked overflow; synthetic fixture checks:
101 shots with 100-shot granularity, 3 micro-USD/shot, 1000 activation and 2000
minimum -> 2000 micro-USD; 1000 shots -> 4000 micro-USD; missing per-shot stays
unknown.

The cost model uses only actual local traces:
256 train rows, 148 independent validation/calibration rows and 108 untouched
holdout rows from measured HR03-style local workload families, with warm
in-process job wall times and a predeclared per-family repetition split. It fits
simple family/method models on train, uses validation absolute residuals for
split-conformal intervals at nominal 0.95, and refuses intervals
when fewer than 19 calibration residuals exist. Out-of-range queries are
conservatively refused; clock skew and expired models return `stale`; unseen
methods return `unknown`.

Latest holdout result (untouched for fitting/calibration):

| Metric | Value |
|---|---:|
| Interval samples / refused | 87 / 21 |
| Holdout interval coverage | **0.977** (Wilson 95%: 0.920-0.994) |
| Validation coverage | 0.975 (Wilson 95%: 0.930-0.992) |
| Holdout MAE | 3.20 ms |
| Holdout median absolute percentage error | 11.8% |

The refused 21 holdout rows are Aer/GPU families with only 9 independent
calibration residuals each; the model refuses a 95% finite-sample interval
instead of reporting an unreliable one. The prior reviewed negative result
(validation 0.818, holdout 0.909 vs nominal 0.95) is retained in
`artifacts/reports/adaptive_cost_calibration.json` and cross-referenced.

Distribution shift: train/validation/holdout share the same measured families
and feature ranges by construction (per-family repetition split), so the
reported coverage is in-distribution exchangeability evidence, not a claim
about future provider or hardware distributions. This is not a family-disjoint
generalization test; unseen families/ranges are OOD-refused instead. No live
provider queue, provider price or QPU fidelity is claimed;
Aer/GPU rows are actual local bridge executions only when present.

## Commands and gates

```powershell
cargo fmt --all
cargo test -p qrt-engine
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python tests/bench/hr09_planner_attribution.py
cargo test -p qrt-engine planner::tests
python tests/bench/hr10_plan_cache.py
cargo test -p qrt-engine adaptive_cost::tests
cargo test -p qrt-engine capabilities::tests
cargo test -p qrt-engine backend::tests
python tests/bench/hr11_calibration.py
python harness/run.py validate-ledger --ledger hr1
```

## Limitations and negative results

- One uncontrolled Windows laptop; small-N p95 is descriptive.
- Warm in-process timings are not provider queue or hardware latency.
- Historical artifacts are preserved evidence; only the current tree was rerun.
- Cache availability is refreshed on a short TTL and before execution; a
  concurrent environment change inside the TTL is caught by execution
  revalidation, not treated as authorization.
- Conformal coverage needs exchangeability; family/time shift and refused
  intervals are reported rather than hidden.
- Provider prices in the offline fixture are synthetic and never live quotes.
- No claim that calibrated local costs predict cloud queue/price or QPU
  fidelity.

## HR16 ??" policy schema and deterministic objectives

Reproduce: `python tests/tooling/hr16_18_evidence.py`
Evidence: `artifacts/reports/hr16_policy.json`,
`artifacts/reports/hr16_18_router_engines.json`.

`ExecutionPolicy` is schema version 2. It now carries the separated axes:

- objective `balanced` (default), `max_performance`, `min_cost`, `max_accuracy`,
  `custom`; legacy `min_time` remains accepted and keeps its semantics;
- custom weights `{cost,time,quality}` normalized by the positive sum, with
  finite/nonnegative/not-all-zero validation;
- allocation `single` (default), `split`, `noise_aware_split`,
  `redundant_validation`, `adaptive`, `hybrid`, `failover`; only `single` is
  executable by the HR17 single-backend router, the rest return a typed
  unsupported allocation error rather than being silently ignored;
- scope `any`, `local_only`, `qpu_only` as hard filters;
- manual backend override remains orthogonal but cannot bypass availability,
  allowlist, scope, capability, budget, deadline or required quality bounds;
- optional hard `max_abs_error` and `min_quality_confidence`.

Unknown quality is never treated as perfect: balanced/custom scoring uses the
worst normalized quality component, and max-accuracy refuses candidates whose
required accuracy bound or confidence is unknown. Unknown cost or total
qualified-result time is not zero; when a positive weight requires it the
candidate is ineligible. Selection uses hard filters, min-max normalization over
the eligible set, Pareto frontier restriction, and deterministic tie breaks
(cost, time, conservative error, confidence, backend id). The plan records the
policy hash, normalized weights, objective/allocation/scope, manual flag,
decision trace, frontier and baseline comparison. Plan schema version is 2 while
version-1 plans still deserialize (new fields default) and revalidate.

Acceptance checks include serialization/migration, invalid/NaN/negative/all-zero
weights, stable tie breaks, scope/manual adversarial cases, deterministic
repeat plans, a hand-computed three-candidate example, a 26-combination custom
weight oracle, and a no-dominated-selection assertion.

## HR17 ??" Smart Router in the common execution path

Evidence: `artifacts/reports/hr17_router.json`,
`artifacts/reports/providers_runtime_tests.json`.

The versioned `smart-router/1` now performs the main single-backend selection
inside `Planner::plan_inner`; the previous local CPU/GPU availability, provider
registry and common runtime prepare/revalidate/execute paths are reused. Each
candidate gets scope, method, cost, total qualified-result time, memory/resource
fit and method-specific quality features. Hard constraints run before Pareto
ranking. The plan includes a decision trace, alternative frontier, explicit
baseline single-backend choice and policy metadata.

CLI, Python SDK and HTTP use the same `QrtRuntime::prepare_job` plan and the same
planner revalidation before dispatch. Planning remains pure: no job, budget
reservation, credential read, provider network call or external execution.
`LOCAL_ONLY`/`QPU_ONLY` are enforced in both planning and revalidation; a manual
backend that fails scope is refused. Intercepted IBM and Braket offline fixtures
are selected by the router without a manual `--backend` and executed through the
existing admitted common provider lifecycle. The actual RTX 4060 GPU probe is
recorded in the evidence; automatic CPU/GPU policy retains the HR06 conservative
behavior (explicit GPU selection or opt-in facts), not a fabricated GPU win.

## HR18 ??" actual local external engines and Qiskit input

Evidence: `artifacts/reports/hr18_engines.json`.

- Added `local-aer-statevector` backed by the pinned Qiskit Aer statevector
  method: real counts, exact statevector results and exact expectation
  contraction. Provenance records
  `engine=qiskit-aer(statevector)` and Qiskit/Aer versions. Fixed-shot
  expectation is a typed unsupported request; the engine is never selected
  silently by automatic planning (explicit selection required).
- Native statevector parity: max absolute amplitude error 0.0 and expectation
  absolute error 0.0 on the Bell fixture; Aer Bell counts stayed in `{00,11}`.
- Added optional Qiskit circuit ingestion (`qrt.circuit_from_qiskit`) through
  Qiskit's documented OpenQASM 3 exporter, with logical qubit/clbit counts and
  measurement mapping validated before execution. Unsupported gates/dynamic
  control flow fail in the QRT parser rather than being approximated.
- CUDA-Q: genuine environment blocker. The pinned Python 3.13 `.venv-tools`
  environment has no `cudaq` module and `pip install --dry-run cudaq==0.17.0`
  found no compatible wheel for this interpreter/platform. No CUDA-Q target or
  GPU claim is made. The documented user install command is recorded.
- Stim remains an optional oracle/benchmark dependency; no parity-certified Stim
  execution backend is registered in HR18.
- Native-only install remains independent of optional Python engines: advanced
  and GPU backends are registered with explicit availability checks and fail
  closed when their optional environments are absent.

## HR16??"HR18 commands

```powershell
cargo fmt --all
cargo test -p qrt-engine request::tests
cargo test -p qrt-engine planner::tests
cargo test -p qrt-engine advanced::tests
cargo test -p qrt-engine capabilities::tests
python tests/tooling/hr16_18_evidence.py
& .venv-tools\Scripts\python.exe tests/providers/provider_runtime_tests.py RouterProviderSelectionTests
python harness/run.py task --task HR16 --ledger hr1
python harness/run.py task --task HR17 --ledger hr1
python harness/run.py task --task HR18 --ledger hr1
```
## HR19 — whole-shot parent/child plans

Reproduce: `python tests/split/hr19_22_evidence.py --task HR19`
Evidence: `artifacts/reports/hr19_split.json`.

- Added versioned `split-parent/1` plans (`crates/qrt-engine/src/split.rs`)
  carrying a complete logical result identity (circuit hash, binding hash,
  semantic request hash, Z basis, output mapping, result kind, postselection,
  mitigation) plus a target/device/noise identity separate from the compiled
  layout. Children carry distinct attempt ids, deterministic 63-bit seed streams
  and exact integer shot budgets.
- Every child is a whole-circuit execution, including in-shot classical
  feed-forward. Gate/state-vector fragments are rejected; exact state-vector and
  expectation splits are typed unsupported. Mismatched bindings, bases, logical
  mappings, targets/noise strata, mitigation, duplicate children and shot
  overflow/under-conservation are typed rejections.
- Public CLI/SDK/HTTP paths: `qrt plan|run --allocation split --split-shots ...`
  (comma-separated child shots), Python `Runtime.plan_split`/`run_split`, and
  `POST /v1/split/run`.
- Measured public CLI run: 100,000 Bell shots split 40,000/50,000/10,000;
  child seeds `5250561962876745382`, `3919930244185596943`,
  `5704149203866180270`; parent id
  `a8fff3d792ced49989458cec6181251b5e09ffd4d20bbad479673423c0a7a15a`;
  pooled counts `00=50,155`, `11=49,845` (sum 100,000). All three independent
  local child jobs completed whole circuits and conserved shots exactly.
- Dynamic feed-forward and local/whole-child tests pass. Target identity is kept
  separate from the compiled layout; provider targets remain labelled by
  provenance rather than inferred from a circuit hash.

## HR20 — integer constrained allocation

Reproduce: `python tests/split/hr19_22_evidence.py --task HR20`
Evidence: `artifacts/reports/hr20_allocation.json`.

- Added deterministic integer allocation (`crates/qrt-engine/src/allocation.rs`)
  over activation/minimum fees, per-shot prices, min/max shots, granularity,
  per-job capacity, max jobs, concurrent slots, queue/makespan, deadline and
  total cost reservation. Unknown/stale cost and unknown latency are never
  zero; unrepresentable totals return typed `ALL_INFEASIBLE`.
- Small problems use exact enumeration; larger problems retain a feasible
  incumbent from bounded greedy/local search and disclose
  `ProvenOptimal`/`HeuristicIncumbent`/`NodeLimitTimeout`, nodes and elapsed
  time. Best-single and naive-equal-split baselines are reported.
- Evidence: activation fee makes `a` alone better (1,000 micro-USD, one
  backend); a 6 s deadline makes 5,000/5,000 split useful (makespan 5.0 s, best
  single infeasible); capacity/granularity split 4,500/4,500 with each job at or
  below 5,000 and multiple of 100; 9,050 is typed infeasible rather than rounded;
  stale cost is typed unknown/infeasible. The 100k fixture chose
  71,000/17,000/12,000 (cost 148,500 micro-USD, makespan 0.36 s) as a disclosed
  heuristic incumbent; best single was 0.5 s at 102,000 micro-USD. The
  noise-aware objective allocated 5,000/5,000 using only declared
  bias/uncertainty sources. An independent Python brute-force oracle matches
  the small deadline solution.

## HR21 — scientific aggregation

Reproduce: `python tests/split/hr19_22_evidence.py --task HR21`
Evidence: `artifacts/reports/hr21_aggregation.json`.

- Equivalent counts are summed only after validating the full logical identity,
  unique verified independent batches, complete shot counts and noise/target
  stratum. Heterogeneous strata remain separate and are combined only as an
  explicit weighted mixture; observed allocation weights are reported separately
  from fixed target weights. Cross-validation pooling, untested mitigation and
  fidelity-from-Bell-counts are typed unsupported. Unknown bias stays unknown.
- Weighted observable estimation uses a stratified weighted mean with a joint
  independent-Hoeffding union bound, per-stratum plug-in variance and an
  explicit sampling-vs-systematic-bias distinction.
- Bell fixture A/B/C = `[.49,.01,.01,.49]`, `[.45,.05,.05,.45]`,
  `[.35,.15,.15,.35]` at weights .4/.5/.1 gives invalid-outcome probability
  0.088 vs 0.02 for A alone. Independent pinned Qiskit Aer readout-error runs
  measured 0.087985 (absolute error 1.5e-5) and explicitly make no fidelity
  claim. An independent NumPy simulation of the weighted estimator covered
  400/400 repetitions at nominal 95% (conservative Hoeffding bound).

## HR22 — split plans through the real coordinator

Reproduce: `python tests/split/hr19_22_evidence.py --task HR22`
Evidence: `artifacts/reports/hr22_distributed_split.json`.

- Added `qrt-distributed/src/split.rs`: parent child-batch dispatch over the
  durable coordinator and mutual-TLS worker protocol. Global shot/cost caps are
  checked before any submission; concurrency is bounded; timeouts cancel;
  partial/unresolved children stay visible and are never pooled as a complete
  requested result; replay is limited to explicitly replayable local simulation
  payloads (same deterministic job id); only undispatched children may be
  replanned; plan revision history is retained. Provider/hardware children are
  rejected by this distributed path, and no state migration is performed.
- Real loopback-TLS evidence: two or three worker processes plus coordinator/supervisor
  executed independent whole-circuit children; duplicate result delivery
  committed once; a worker process kill fenced and requeued the child and the
  batch completed; a coordinator restart in the middle of a durable batch
  reconstructed all queued/running children exactly once. The intercepted IBM
  provider split lifecycle executed two 10-shot children under the common
  parent with settled budget usage of 100 micro-USD; a late provider
  reconciliation observed the result without a second commit. The provider
  runtime egress trap recorded zero blocked network attempts and no live calls.
- This is loopback local-process evidence, not WAN or live-QPU certification.

## HR19–HR22 commands

```powershell
cargo fmt --all
cargo test -p qrt-engine split::tests
cargo test -p qrt-engine --test split_runtime
cargo test -p qrt-engine allocation::tests
cargo test -p qrt-engine aggregation::tests
cargo test -p qrt-distributed --test split
python tests/split/hr19_22_evidence.py --task all
python harness/run.py task --task HR19 --ledger hr1
python harness/run.py task --task HR20 --ledger hr1
python harness/run.py task --task HR21 --ledger hr1
python harness/run.py task --task HR22 --ledger hr1
```

## HR23 — adaptive allocation and confidence production controller

Reproduce: `python tests/adaptive/hr23_25_evidence.py --task HR23`
Evidence: `artifacts/reports/hr23_controller.json`,
`artifacts/reports/hr23_controller_calibration.json`,
`artifacts/reports/hr23_aer_noise_controller.json`.

- `crates/qrt-engine/src/adaptive_controller.rs` adds a production controller over
  the existing independently derived bounded-mean interval engine. It performs an
  initial pilot (excluded from inference), then replans only future cumulative
  production targets from current per-term variance/marginal information. A
  previously executed batch is never rerun or rescored. The requested shot
  reservation is a hard upper bound; budget exhaustion, drift suspicion and
  unknown systematic bias are separate outcomes.
- Fixed-N, predeclared-look and anytime-valid mixture interval families are
  reused. Allocation/interval overhead per batch is measured separately from shot
  execution; a declared bias bound is reported separately from sampling
  uncertainty. Abrupt batch-mean drift and block-correlation are detected as a
  diagnostic and suspend the confidence claim instead of silently keeping an
  exchangeability-dependent interval.
- The controller is opt-in with
  `--backend-option adaptive_controller=production`; the previous adaptive engine
  path and the baseline estimator remain unchanged. Additional options:
  `adaptive_replan_variance`, `adaptive_batch_overhead_ms`,
  `adaptive_drift_threshold`, `adaptive_drift_window`, `adaptive_bias_bound`.
- Preregistered calibration uses 2,000 repetitions per family at epsilon 0.3 and
  confidence 0.95 for `p=0.5`, rare `p=0.99`, degenerate `p=0.0`, and
  weighted-disparate outcomes. Fixed-N, predeclared-look, uniform-anytime and
  variance-replanned-anytime all exceeded the 0.92 coverage floor; the controller
  covered 1.0/1.0/1.0/0.9605 respectively. The exact-truth statevector protocol
  and the actual local Aer depolarizing noise run remain in their existing
  artifacts; the controller was also run directly over actual local Aer
  depolarizing-noise counts (`hr23_aer_noise_controller.json`), where its
  interval covered the analytic 0.81 reference and it still reported unknown
  systematic bias. That is proxy simulation, not a QPU measurement. The known
  conservative-cost negative result remains: the anytime families used the full
  512 shots and did not meet epsilon 0.3 in these small families
  (`target_attainment=0`), while fixed/predeclared looks did.
- Drift detection is a diagnostic, not a proof of independence; gradual or
  uncorrelated-magnitude drift can be missed. No total-error guarantee is made
  when systematic bias is unknown. Decision: **BASELINE_RETAINED** for the
  default; the controller is explicit, tested and safe to run.

## HR24 — Quantum Execution Analysis

Reproduce: `python tests/adaptive/hr23_25_evidence.py --task HR24`
Evidence: `artifacts/reports/hr24_qea.json`,
`artifacts/reports/hr24_qea_labels.json`.

- `crates/qrt-engine/src/qea.rs` defines `qrt-qea/1` records with the per-job
  lifecycle timeline, chosen backend/method and rationale, rejected alternatives
  labelled as counterfactual estimates, predicted vs observed stage times,
  reserved/estimated/actual/unknown money, statistical interval and quality
  assumptions, systematic-bias status, plan revision, model/calibration versions
  and failures. Default records contain no circuit contents, credentials,
  provider receipt payloads or raw external ids (external ids are SHA-256
  hashed).
- Public APIs: `qrt qea <job> --tenant ...`, `Runtime.qea(job_id)` in the Python
  SDK, `GET /v1/jobs/{id}/qea`, and per-child QEA in the split CLI/SDK/HTTP
  responses. Durable plan snapshots are stored in the same SQLite ledger under a
  separate bounded table; they are decision evidence, never authorization.
  `QeaObservationStore` is tenant-keyed, record/tenant bounded, retention and
  export opt-in, content-hash verified and deterministically replayable without
  re-execution. Model provenance rejects synthetic/replay rows as production
  training evidence, holdout-calibrated models, unchecked/suspected drift, stale
  calibration and unseen families (conservative fallback).
- Measured: an actual local CPU job and an actual RTX 4060 GPU job each produced
  `actual_local` QEA with reconciled reserved/actual ledger money; no circuit data
  or secrets are present. The intercepted provider fixture suite is retained as
  its own evidence class and the label test proves local, intercepted-provider and
  counterfactual alternatives serialize distinctly. Unknown/partial usage,
  retention/export cross-tenant isolation and replay are covered by Rust tests.
  This is local/offline evidence, not live QPU billing certification.

## HR25 — online decision research and safe promotion

Reproduce: `python tests/adaptive/hr23_25_evidence.py --task HR25`
Evidence: `artifacts/reports/hr25_research.json`,
`artifacts/reports/hr25_strategy_comparison_replay.json`,
`artifacts/reports/hr25_local_workloads.json`,
`artifacts/reports/hr25_hybrid_dag.json`.

- `crates/qrt-engine/src/adaptive_research.rs` adds a contextual learner over the
  caller's hard-feasibility-filtered arms. It rejects ineligible and billable
  arms, uses coarse bounded circuit/resource contexts, uncertainty-aware UCB,
  drift counters, serializable deterministic state, feature-flag/disabled
  default, shadow mode, kill switch and rollback. It cannot override semantic
  constraints, scope, authorization, admission or budget; it only orders arms
  already admitted by the caller. The existing Pareto/bandit and hybrid VQE/QAOA/
  sweep boundaries are reused; sequential optimizer boundaries are not split.
- Frozen labelled replay includes an unseen-family drift holdout: static-best
  retained as baseline (mean reward 0.20, regret 0.60 vs oracle), split
  0.1833/0.6167, adaptive 0.30/0.50, cost and Pareto heuristics 0.30/0.50, time
  heuristic 0.80/0.0. The time-heuristic row is a post-hoc observation and was not
  used to select any strategy parameter. An actual 30-job local workload
  comparison (measured in-process wall times) produced zero invariant violations;
  static and split tied at 0.55/0.0 on six holdout scenarios. Adaptive is
  **INCONCLUSIVE** because no holdout large enough to support promotion exceeded
  static best by the predeclared margin. Production default remains deterministic
  **BALANCED/SINGLE**; no default promotion is claimed.
