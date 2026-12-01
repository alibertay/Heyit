# HR1 Foundation Handoff Checkpoint

Status: **IN_PROGRESS — FOUNDATION, ROUTER, PROVIDER, SPLIT AND ADAPTIVE
WORKSTREAMS IMPLEMENTED (HR01-HR25 DONE)**. HR26-HR30 remain TODO. This is a
checkpoint, not a release certification and not
`HEYIT_ROUTER_READY_PROVIDER_OFFLINE`.

## Source and scope

- Repository HEAD at this checkpoint: `beff63b222a86521f817cdf2436e73f6b8b01ae8`
  (`main`), with the additive HR1 working tree changes described below.
- Reviewed baseline: `ec05f2446e24fc42cb30ddcbeac3966f14ace12e`.
- The inherited `QRT_SMART_ROUTING_AGENT_ROADMAP.md` contract is **MISSING**
  from the checkout. SR status is unverified and must not be fabricated.
- v2 E rows were reconciled individually: E01-E04 were rerun and marked DONE;
  E05-E08 remain TODO with explicit reasons. No bulk promotion was performed.
- HR1 ledger at this checkpoint: 30 tasks, 25 DONE (HR01-HR25), 0
  IN_PROGRESS, 5 TODO (HR26-HR30), 0 FAILED/BLOCKED_ENV. HR16-HR22 were
  promoted by their registered task checks. `docs/STATUS_HR1.md` is generated
  from the ledger. DAG fingerprint
  `6e960b76414a5ad1e08860da3940e86c49881f98eb35c63537444cfda9d55b69`.
- Owner-written assembly (`crates/qrt-sim/src/asm_kernel.rs`) and historical
  reports were preserved. No reset, stash, rebase, force-push, commit or push was
  performed.

## Delivered in this checkpoint

- `harness/tasks_hr1.json`: all 30 HR tasks with dependencies, scope, source
  references, legacy crosswalk, implementation files, acceptance, checks,
  status, evidence, blockers and attempts.
- `harness/run.py`: HR1 ledger support with deterministic DAG/ID/status/evidence
  validation, legal transitions, dependency invalidation, atomic checkpoint,
  profile aggregation and dual-ledger counting without double counting.
- `harness/config_hr1.json`: `review-quick`, `review-provider`, `review-gpu`,
  `review-router`, `review-perf`, `review-science`, `review-release`.
- `harness/tests_hr1/test_harness_hr1.py`: invalid DONE, corrupt/missing
  evidence, restart, dependency invalidation, dual-ledger counting, profile
  deduplication and stable status tests.
- `tests/tooling/hr1_audit.py`: HR01 inventory and review generator.
- `tests/tooling/hr1_reconcile_snapshot.py`: v2 before/after status snapshot.
- `tests/tooling/hr1_seal_foundation.py`: evidence-gated sealing of HR01-HR03.
- `tests/bench/hr1_baseline.py`: fair cold CLI, warm in-process, kernel-only,
  planner, loopback service and GPU bridge baseline protocol.
- `artifacts/reports/hr01_inventory.json`, `docs/reports/HR1_REVIEW.md`,
  `artifacts/reports/hr02_status_reconciliation.json`,
  `artifacts/reports/hr03_baseline.json`,
  `artifacts/benchmarks/hr1_baseline/raw/hr03_raw.json`.

## Router workstream (HR09-HR11)

- HR09 DONE: planner stage instrumentation attributes the historical 9.93x
  planner regression to the five-backend registry and Python/GPU availability
  probing (~92% of cache-off plan time). The cache-off 20-plan median is 9.54x
  the v1 two-backend median and 0.96x the preserved fcee573 median. Bell and
  adaptive deltas are repeated planning work plus host variance; the adaptive
  estimator is unchanged between v1 and post-v2. Evidence:
  `artifacts/reports/hr09_planner_attribution.json`.
- HR10 DONE: bounded deterministic cache keyed on semantic circuit/request,
  registry capability fingerprint, availability signature, compiler/limits/
  cost-model versions and calibration-bearing snapshots. It caches only
  compiled/evaluated artifacts, never authorization/spend/quota/admission.
  Measured 20-plan p50 2.399 ms -> 0.425 ms (-82.3%), Bell E2E 510 us -> 221 us
  (-56.6%), adaptive E2E 342 us -> 179 us (-47.8%), compilations 50 -> 1,
  2 entries / 4,146 bytes, peak process working set ~5.3 MiB. Tests cover hit/
  miss/eviction/stale/topology/concurrency/tenant isolation/expiry/tamper.
  Evidence: `artifacts/reports/hr10_plan_cache.json`.
- HR11 DONE: typed registry profiles expose methods, gates/results, actual
  availability, snapshot source/TTL/age, evidence class, location, concurrency,
  resource limits, calibration metadata and checked integer price quotes with
  activation, granularity, minimum and overflow handling. The cost model fits
  on 256 actual local train rows, calibrates on 148 independent validation rows
  and evaluates 108 untouched holdout rows: coverage 0.977 (Wilson 0.920-0.994)
  with 21 explicit refusals where fewer than 19 calibration residuals exist.
  The prior 0.818/0.909 coverage gap is retained as negative evidence. Provider
  fixture prices remain synthetic/offline and no hardware-fidelity claim is
  made. Evidence: `artifacts/reports/hr11_calibration.json`,
  `artifacts/reports/hr11_backend_profiles.json`,
  `artifacts/reports/hr11_cost_traces.json`.
- Detailed report: `docs/reports/HR1_ROUTER.md`; performance summary also in
  `docs/reports/HR1_PERFORMANCE.md`.

## Provider workstream (HR12-HR15)

- HR12 DONE: pinned IBM/Braket SDK boundaries audited; registry now distinguishes
  offline fixture, live-configured, discoverable fixture snapshot, usable
  execution permission and unavailable; opt-in `qrt provider discover` is typed
  offline. Capability matrix: `artifacts/reports/hr12_capability_matrix.json`.
- HR13-HR15 are DONE: the registered provider checks were rerun after HR11
  became DONE. The generic provider lifecycle, durable budget ledger, admission
  object, reconcile path and CLI/SDK/HTTP surfaces are in `admission.rs`,
  `providers.rs`, `runtime.rs`, `store.rs`, `qrt-cli`, `qrt-python` and
  `python/qrt_providers`.
- Evidence: `docs/reports/HR1_PROVIDER.md`,
  `artifacts/reports/hr13_admission.json`,
  `artifacts/reports/hr14_provider_lifecycle.json`,
  `artifacts/reports/hr15_reconciliation.json`,
  `artifacts/reports/providers_runtime_tests.json`,
  `artifacts/reports/providers_runtime_egress_trap.json`.
- Active provider jobs use renewable durable worker leases so a separate
  status/reconcile process no longer claims another live process as crashed.
  Cancel/timeout retain uncertain funds; late results/usage are operator-visible.
- No live provider call, credential value, paid job or cloud write was used.

## Policy / router / external-engine workstream (HR16-HR18)

- HR16 DONE: versioned policy schema (2) with objective axes
  `BALANCED`/`MAX_PERFORMANCE`/`MIN_COST`/`MAX_ACCURACY`/`CUSTOM`, legacy
  `min_time` alias, normalized custom weights, allocation and scope axes,
  orthogonal manual override, hard accuracy bounds, deterministic normalization,
  Pareto frontier and stable tie breaks. Migration and plan schema v1
  compatibility are tested. Evidence: `artifacts/reports/hr16_policy.json`.
- HR17 DONE: `smart-router/1` performs main single-backend selection in the
  common planner with candidate scope/quality/cost/time/resource features,
  decision trace, frontier and baseline comparison. CLI, SDK and HTTP share the
  same prepare/revalidate/render path. `LOCAL_ONLY`/`QPU_ONLY` and adversarial
  manual overrides are hard-filtered. Intercepted IBM/Braket fixtures are
  selected by the router without `--backend` and executed through the admitted
  common provider lifecycle. Evidence: `artifacts/reports/hr17_router.json`,
  `artifacts/reports/providers_runtime_tests.json`.
- HR18 DONE: pinned Qiskit Aer statevector backend supports real counts,
  exact statevector and exact expectation with engine provenance; fixed-shot
  expectation is typed unsupported and automatic routing never selects an
  external engine silently. Optional Qiskit ingestion validates logical
  qubit/clbit/measurement mapping. CUDA-Q is a genuine `BLOCKED_ENV`: Python
  3.13 has no compatible `cudaq==0.17.0` wheel in the pinned environment; no
  CUDA-Q claim is made. Stim execution remains optional-not-exposed. Evidence:
  `artifacts/reports/hr18_engines.json`.
- Detailed report: `docs/reports/HR1_ROUTER.md`.
## Split / aggregation / coordinator workstream (HR19-HR22)

- HR19 DONE: versioned whole-shot parent/child plans with semantic identity,
  separate target/compiled layout, deterministic 63-bit child seed streams,
  exact shot conservation, whole-circuit children (including dynamic
  feed-forward), logical mapping validation, and typed rejection of
  state-vector/expectation splitting, incompatible bindings/basis/noise/
  mitigation/postselection, duplicate children and overflow. Public CLI
  `--allocation split --split-shots`, Python `plan_split`/`run_split` and
  `POST /v1/split/run` share the runtime path. The 100k Bell fixture splits
  40k/50k/10k and conserves all shots.
- HR20 DONE: deterministic integer allocation with activation/minimum fees,
  granularity, min/max shots, capacity/jobs, concurrency, deadline/makespan and
  total cost reservation. Exact enumeration covers small fixtures, bounded
  heuristic keeps a feasible incumbent and discloses optimality/timeout;
  best-single and naive-equal-split baselines are retained. Unknown/stale cost
  and unrepresentable totals are typed, never silently rounded. Noise-aware
  allocation uses only declared bias/uncertainty, not synthetic fidelity.
- HR21 DONE: equivalent count pooling and explicit heterogeneous mixtures;
  observed vs fixed target weights are separate; stratified weighted observable
  with a joint independent-Hoeffding bound; unknown bias remains unknown;
  cross-validation pooling, untested mitigation and fidelity-from-Bell-counts
  are typed unsupported. The A/B/C Bell mixture gives 0.088 invalid probability
  vs 0.02 for A alone; independent Aer measured 0.087985.
- HR22 DONE: split child dispatch over the durable coordinator and mutual-TLS
  workers. Global caps, bounded concurrency, leases/fencing, timeout/cancel,
  partial/unresolved visibility, replay only for provably repeatable local
  simulation, undispatched-only replan and revision history are enforced.
  Loopback TLS tests cover two real worker processes, duplicate results, worker
  process failure, coordinator restart mid-batch and intercepted provider
  children. This is not WAN or live-QPU certification.
- Evidence: `docs/reports/HR1_ROUTER.md`,
  `artifacts/reports/hr19_split.json`, `hr20_allocation.json`,
  `hr21_aggregation.json`, `hr22_distributed_split.json`.
## Adaptive / QEA / research workstream (HR23-HR25)

- HR23 DONE: `adaptive_controller.rs` is an explicit production controller over
  the verified bounded-mean interval engine. It separates an inference-excluded
  pilot, replans only future cumulative production targets from current
  variance/marginal information, enforces the reservation as an upper bound,
  measures per-batch allocation/interval overhead, and reports precision
  attained / max shots / drift-suspected / unknown systematic bias separately.
  Preregistered calibration: 2,000 repetitions per family, coverage 0.9605-1.0
  for the controller and >=0.92 for fixed/predeclared/anytime comparators; exact
  statevector truth and actual local Aer depolarizing noise evidence retained.
  The anytime conservative-cost target-attainment negative result is preserved.
- HR24 DONE: `qea.rs` records per-job/child timelines, chosen/rejected
  alternatives (counterfactual estimates are labelled), predicted vs observed
  stage times, reserved/estimated/actual/unknown money, quality/interval,
  systematic-bias status and model/calibration versions. Public `qrt qea`,
  `Runtime.qea` and `GET /v1/jobs/{id}/qea` use the common runtime; default QEA
  omits circuit data, secrets, receipts and raw external ids. The observation
  store is tenant-isolated, bounded, retention/export opt-in and replayable.
  Actual local CPU and RTX 4060 GPU jobs reconciled; intercepted-provider labels
  and counterfactual alternatives are distinct.
- HR25 DONE: `adaptive_research.rs` is a contextual, uncertainty-aware learner
  over caller-provided eligible arms with hard masks, bounded state, drift
  counters, deterministic replay, shadow mode, kill switch and rollback. Frozen
  labelled replay and 30 actual local measured jobs show zero invariant
  violations, including a frozen unseen-family drift holdout (static 0.20/0.60
  regret, adaptive 0.30/0.50, post-hoc time heuristic 0.80/0.0, not used for
  tuning). Adaptive is INCONCLUSIVE; actual local holdout shows 0.50 vs static
  0.55. Static best is BASELINE_RETAINED and the
  production default remains deterministic BALANCED/SINGLE.
- Evidence: `docs/reports/HR1_ROUTER.md`,
  `artifacts/reports/hr23_controller.json`,
  `artifacts/reports/hr23_controller_calibration.json`,
  `artifacts/reports/hr24_qea.json`, `artifacts/reports/hr24_qea_labels.json`,
  `artifacts/reports/hr25_research.json`,
  `artifacts/reports/hr25_strategy_comparison_replay.json`,
  `artifacts/reports/hr25_local_workloads.json`.

## Baseline gates

- `cargo test --workspace` (current HR23-HR25 tree): 405 passed, 0 failed.
- `cargo fmt --all -- --check`: PASS.
- `cargo clippy --workspace --exclude qrt-python --all-targets -- -D warnings`: PASS.
- `cargo check -p qrt-python`: PASS.
- `python harness/run.py task --task HR23|HR24|HR25 --ledger hr1`: PASS.
- `python tests/adaptive/hr23_25_evidence.py --task all`: PASS.
- `python harness/run.py validate-ledger`: PASS.
- `python harness/run.py validate-ledger --ledger hr1`: PASS (25 DONE).
- `python harness/run.py verify --profile quick`: PASS (v2 quick).
- `python harness/run.py verify --profile review-quick`: PASS (HR1 profile).
- `python tests/bench/hr1_baseline.py --profile quick`: PASS on the current tree.
- Historical guard: historical benchmark reports and raw E05 artifacts were
  unchanged by the HR03 run.
- Remote CI remains owner-managed; it was not queried or modified.

## HR03 measured baseline summary (current tree)

All values are local Windows laptop measurements; p95 with small n is
descriptive, not a high-confidence tail estimate.

| Scope | Result |
|---|---|
| Cold CLI `qrt --version` | p50 8.3 ms, p95 9.8 ms (n=8) |
| Cold CLI layered 8q / 12q / 16q / 20q | p50 11.5 / 13.3 / 20.2 / 175.4 ms (n=5/5/3/2) |
| Cold CLI layered 23q | p50 851.6 ms (n=1) |
| 24q statevector | typed `backend_unavailable` refusal at the 512 MiB default cap; no OOM |
| Warm in-process planner 20 plans | median 1.616 ms, p95 1.681 ms |
| Warm in-process Bell E2E | median 0.358 ms, p95 0.470 ms |
| Kernel 20q 1q scalar / SSE2 / AVX2 / ASM | 1.880 / 0.730 / 0.740 / 1.110 ms |
| Kernel 24q 1q scalar / SSE2 / AVX2 / ASM | 32.650 / 14.620 / 13.040 / 18.170 ms |
| Kernel 24q 2q scalar / SSE2 / AVX2 / ASM | 25.910 / 26.070 / 26.770 / 26.710 ms |
| Loopback service warm Bell job | p50 30.2 ms, p95 41.2 ms (n=5) |
| GPU bridge 8q / 12q / 16q / 20q | p50 2.285 / 2.430 / 2.220 / 2.416 s (process-per-job) |
| GPU bridge 23q | p50 3.489 s (10 shots, actual RTX 4060) |
| GPU 24q | typed refusal before allocation at the default 512 MiB state cap |

Metric details, sample arrays, circuit hashes, seeds, shots, memory caps,
versions and checks are in `artifacts/reports/hr03_baseline.json` and its raw
companion. GPU timing is bridge end-to-end, not a kernel claim.

## Known limitations and blockers

- No live IBM/Braket/QPU calls, credentials, paid jobs or cloud writes.
- The inherited SR roadmap is absent, so SR gates cannot be assessed.
- HR26-HR30 remain outside this checkpoint; HR16-HR25 are now promoted.
- E05-E08 remain TODO: E05 rerun would overwrite preserved historical E05
  reports and belongs to HR27; E06 depends on E05; E07/E08 depend on E06.
- GPU cold overhead is still process-per-job; persistent worker work is HR05.
- This checkpoint is not `HEYIT_ROUTER_READY_PROVIDER_OFFLINE`.

## Exact next actions

```powershell
python harness/run.py next --ledger hr1
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py validate-ledger --ledger hr1
python harness/run.py report --ledger hr1
```





