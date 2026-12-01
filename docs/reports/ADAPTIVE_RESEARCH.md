# Adaptive Research (A11–A19)

Status: implementation and local measured evaluation complete; **no promotion of an
experimental default beyond the existing deterministic baseline**. Everything below is
local simulation/data. No QPU, provider account, cloud job, or paid resource was used.
No quantum-advantage or hardware-fidelity claim is made.

## Scope and code map

| Task | Implementation | Main tests |
|---|---|---|
| A11 adaptive Pauli engine | `crates/qrt-engine/src/adaptive.rs` | unit coverage/cancellation/replay tests |
| A12 variance-aware allocation | `crates/qrt-engine/src/adaptive.rs` | allocation/no-starvation and coverage tests |
| A13 held-out protocol | `crates/qrt-engine/src/adaptive_eval.rs` | 2,000-replication synthetic and statevector holdouts |
| A14 calibrated cost model | `crates/qrt-engine/src/adaptive_cost.rs` | split/unknown/staleness + actual trace fit |
| A15 Pareto planner | `crates/qrt-engine/src/adaptive_planner.rs` | hard-constraint, hash, approximation tests |
| A16 online bandit | `crates/qrt-engine/src/adaptive_planner.rs` | disabled default, safety, regret, drift, resume |
| A17 noise proxy | `crates/qrt-engine/src/noise_proxy.rs` | Aer depolarizing validation, calibration policy |
| A18 hybrid VQE/sweep/QAOA | `crates/qrt-engine/src/adaptive_workflow.rs` | exact VQE, adaptive VQE, QAOA, checkpoint resume |
| A19 synthesis | this report + `tests/adaptive/*` | reproduction script |

The existing predeclared-look Hoeffding estimator in `qrt-sim` remains the default
`estimate` path. The new engine is selected only by explicit backend options:

```text
--backend-option adaptive_estimator=baseline|prespecified|anytime|variance_anytime|variance_prespecified
--backend-option adaptive_stop_rule=fixed_n|prespecified_looks|anytime_cs
--backend-option adaptive_allocation=uniform|variance_aware
--backend-option adaptive_pilot_shots=<int>
--backend-option adaptive_min_term_shots=<int>
```

## A11 — Deterministic adaptive Pauli engine and confidence guarantee

`adaptive.rs` implements three interval families over independent bounded Pauli
outcomes in `[-1, 1]`:

1. **Fixed-N per term**: Hoeffding radius
   `h_i = sqrt(2 ln(2 m / alpha_i) / n_i)` with a global error split
   `sum_i alpha_i = alpha`.
2. **Prespecified looks**: the same bound with each term/look pair receiving
   `alpha / (m K)`; all `m*K` looks are declared before data collection, so an
   early data-dependent stop at one of those looks remains valid.
3. **Anytime confidence sequence**: for each term, with `S_n = sum(X_i - mu)`,
   the fixed-grid mixture
   `M_n(mu) = sum_k w_k exp(lambda_k S_n - n lambda_k^2 c^2 / 2)`
   is a nonnegative supermartingale at the true mean because each fixed
   `lambda_k` term is a Hoeffding supermartingale (`c = 2`, bounded range 2)
   and a convex combination of supermartingales is a supermartingale. Ville's
   inequality gives simultaneous coverage over all `n`, and the interval is
   obtained by inverting `M_n(mu) < 1/alpha_i`. The grid and prior weights are
   fixed before observing data. This is not a repeated fixed-N Wald interval.

A weighted observable uses the conservative joint composition
`[sum_i min(w_i l_i, w_i u_i), sum_i max(w_i l_i, w_i u_i)]` and one global
`alpha = 1 - confidence` split over terms. Per-term intervals, weights, pilot
counts, production counts, sample variance, alpha, and stop reasons are returned.

Other properties:

- checked `u64` shot arithmetic, bounded chunking, finite/range checks on every
  outcome, typed `Budget`/`Cancelled`/`InvalidInput` errors;
- deterministic seed handling in the statevector adapter and replayed tests;
- explicit `max_shots`, `min_shots`, `max_looks`, pilot budget and a positive
  per-term production floor;
- pilot samples are excluded from inference. Allocation uses independent pilot
  data only, so the confidence guarantee is unaffected by the allocation rule.

## A12 — Variance-aware allocation

Pilot draws estimate each term's variance. Production allocation is proportional
to `|w_i| * sigma_i`, the minimizer of weighted estimator variance for a fixed
shot budget. Allocations are normalized deterministically, summed with checked
integer arithmetic, distributed by largest remainder with index tie-breaking, and
every term receives at least the configured floor unless the total budget is
smaller than one sample per term (typed `Budget` error).

The uniform and variance-aware paths were compared with paired seeds on the same
held-out circuits. Results are mixed and retained in
`artifacts/reports/adaptive_research_summary.json`:

- weighted-disparate synthetic workload: mean absolute error `0.0425 -> 0.0410`
  and mean interval width `1.0961 -> 1.0117` (about 3.5% and 7.7% better);
- simple one/two-term workloads: variance-aware is slightly worse because the
  pilot draws are inside `max_shots` and the conservative interval does not
  shrink with variance;
- no predeclared `>=10%` median held-out improvement was reached.

Decision: **BASELINE_RETAINED** for the default. The variance-aware path is
implemented, tested, feature-flagged, and safe to run explicitly.

## A13 — Held-out interval calibration

Protocol (frozen before execution, hash-bound in the report):

- epsilon `0.30`, confidence `0.95`, `min_shots=32`, `max_shots=512`,
  `max_looks=6`, pilot `8`, per-term floor `4`, fixed-N `128`, seed `20261129`,
  **2,000 replications per workload**;
- exact truth from the native statevector for four small circuits
  (`bell-zz`, weighted `0.5ZZ+0.5XX`, `H`/`Z`, near-deterministic `Ry`/`Z`);
- separate 2,000-replication Bernoulli protocol for `p=0.5`, `p=0.99`,
  deterministic, and weighted-disparate terms;
- no parameter was changed after seeing holdout outcomes; the config hash is
  checked by `EvaluationProtocol::verify`.

Measured coverage floor across every workload and strategy: **0.9955** (both
synthetic and statevector protocols). Exact confidence intervals and per-strategy
shot counts are in the JSON artifacts below. The anytime confidence sequence did
not reach the `0.30` target at 512 shots in any statevector workload; it used the
full budget and reported `max_shots_reached`. This is a real conservative-cost
negative finding, not hidden.

Artifacts:

- `artifacts/reports/adaptive_synthetic_calibration.json`
- `artifacts/reports/adaptive_statevector_calibration.json`
- `artifacts/reports/adaptive_research_summary.json`

## A14 — Calibrated cost model from actual local traces

`tests/adaptive/measure_costs.py` timed actual CLI invocations on this host:
2-node and 8/12-qubit statevector counts, 16/32-qubit stabilizer GHZ, exact and
adaptive estimates, real Aer noise (`depolarizing p=0.1`), real Aer MPS, and the
real local GPU bridge (the cost trace records that the bridge executed; device
identity is in the existing GPU probe artifacts). Each family has five
repetitions split by time: three train, one validation, one holdout. Process
startup is included; this is not kernel-only time.

Measured rows: **55 traces** (11 families × 5). Train/validation/holdout:
**33/11/11**; non-actual rows: **0**. Family models use the training mean because
repeat variation is process noise; method-level linear fits are used only for
out-of-distribution families and marked `OutOfDistribution`.

| Split | Samples | Mean absolute error | Median absolute percentage error | Interval coverage |
|---|---:|---:|---:|---:|
| Validation | 11 | 0.01143 s | 7.64% | 0.909 |
| Holdout | 11 | 0.01868 s | 5.36% | 0.818 |

The holdout interval coverage is below nominal 95%; this is reported as a
calibration gap, not silently fixed. Providers have no measured queue or billing
data here: those costs remain `Unknown`, never zero. Local provider fee is
recorded as zero but excludes electricity/equipment.

Artifacts: `artifacts/reports/adaptive_cost_traces.json`,
`artifacts/reports/adaptive_cost_calibration.json`.

## A15 — Pareto/uncertainty-aware planner

`adaptive_planner.rs` performs hard feasibility filtering before ranking:

- unavailable/stale candidates rejected; approximation rejected unless explicitly
  opted in; confidence/error/memory/cost/deadline constraints are hard;
- unknown cost or latency is rejected when the corresponding hard cap/deadline
  exists, and is never treated as zero;
- remaining candidates form a Pareto frontier over conservative error upper bound,
  cost, and latency; selection is deterministic by objective and then
  `(error, cost, latency, candidate id)`;
- plans carry a stable content hash, frontier, rejected candidates with typed
  reasons, and an `approximation_opt_in` flag.

The scalar `Planner` remains the default. The Pareto planner is an explicit
experimental API; evidence: `artifacts/reports/adaptive_pareto_plan.json` and the
property/constraint tests.

## A16 — Online bandit, disabled by default

The online policy is off by default (`enabled=false`), has a kill switch, rejects
billable arms unless explicitly allowed, and only chooses from the caller's
hard-feasibility-filtered arm list. Cold start and seeded exploration are
deterministic; state is versioned and serializable; drift events are counted.

Offline replay (2,000 trials, seed 7, two non-billable arms with reward
probabilities 0.3/0.8): online regret **426.0** versus always-weak baseline
**1397.0** (69.5% lower), 1,952/2,000 selections of the strong arm, **zero**
feasible-arm violations. This is synthetic local evidence only. With no
authorized provider traces, the decision is **INCONCLUSIVE / disabled by
default**.

Evidence: `artifacts/reports/adaptive_bandit_replay.json`.

## A17 — Noise-aware proxy

`noise_proxy.rs` builds explicit measurement-rotation circuits for each Pauli term
and executes them through the existing `local-aer-noise` or `local-aer-mps`
backend. Results are labeled `proxy_simulated_noise_not_hardware`; a missing
bridge fails with `BackendUnavailable` and never falls back to ideal simulation.
Identity terms are exact. Calibration snapshots are ranked only when fresh and
known; missing/stale error fields are rejected.

Validation against the pinned Aer `depolarizing_error(p,1)` convention on
`Ry(pi/2)` then `X` basis rotation (observable `X`, two noisy 1q gates):

| Quantity | Value |
|---|---:|
| Noise parameter | 0.1 |
| Shots | 20,000 |
| Seed | 2026 |
| Proxy estimate | 0.8118 |
| Analytic reference `(1-p)^2` | 0.8100 |
| Absolute difference | 0.0018 |
| Documented tolerance | 0.02 |
| 95% interval | [0.79259, 0.83101] |

This validates the local proxy against a known simulated model only. It is **not**
hardware fidelity, not a calibrated device, and not a routing-quality claim.
Evidence: `artifacts/reports/adaptive_noise_proxy.json`.

## A18 — Typed VQE/sweep/QAOA workflow

`adaptive_workflow.rs` provides parameterized ansatzes, an optimizer callback
trait (`GradientDescentOptimizer`, `SweepOptimizer::grid_1d/grid_2d`), exact and
adaptive evaluators, checked evaluation/shot/term budgets, cancellation,
atomic artifacts and hash-bound checkpoint/resume. Optimizer state is serialized;
resume at an evaluation boundary reproduces the uninterrupted history exactly.

Measured examples:

- adaptive VQE sweep on `H = 0.5Z + 0.5X`, 11 evaluations, 2,816 shots, best
  energy `-0.46552`; exact reference at the best parameters `-0.5` lies inside the
  reported 95% interval `[-0.71172, 0.78068]`; completed;
- exact gradient VQE test converges and matches the exact reference within
  `1e-10`;
- two-node MaxCut QAOA grid (153 exact evaluations) reaches cost `-1.0000000004`
  at `gamma=pi/2`, `beta=3pi/4`, equal to the exact reference.

Evidence: `artifacts/reports/adaptive_hybrid_vqe.json`,
`artifacts/reports/adaptive_hybrid_vqe_checkpoint.json`,
`artifacts/reports/adaptive_hybrid_qaoa.json`.

## A19 — Findings, limitations, decision

Implemented and locally validated: A11/A13 interval engine and calibration,
A12 allocation, A14 local measured cost model, A15 Pareto planner, A16 bandit,
A17 local noise proxy, A18 hybrid workflow.

Negative/inconclusive findings:

- the anytime confidence sequence is conservative: at the tested budgets it uses
  the full 512 shots and does not meet epsilon 0.30, while fixed-N/prespecified
  looks are often narrower for one/two-term workloads;
- variance-aware allocation helps the deliberately disparate weighted case but
  pays pilot overhead on simple cases and misses the `>=10%` promotion gate;
- cost holdout interval coverage is 0.818, below the nominal 0.95; the model is
  useful as a relative local estimator, not a hard guarantee;
- the online bandit has only synthetic offline evidence and stays disabled;
- the noise proxy is validated only against an explicit local depolarizing model;
- QAOA is a fixed two-node grid example, not a general optimizer;
- no physical QPU/provider validation is claimed; sampling uncertainty does not
  bound hardware bias.

Prior art (not claimed as novel): Hoeffding (1963) bounded-mean bounds; Ville
(1939) supermartingale inequality; Howard et al. (2021) time-uniform confidence
sequences; normal-mixture/ Robbins-style confidence sequences; Pauli shot
allocation for weighted observables.

## Exact reproduction commands

```powershell
# full adaptive Rust tests (deterministic; run twice in the final gate)
cargo test -p qrt-engine adaptive

# actual local cost trace collection (requires built target/debug/qrt)
cargo build -p qrt-cli
python tests/adaptive/measure_costs.py

# artifact validation + research summary (runs tests again unless --skip-tests)
python tests/adaptive/adaptive_v2.py --repeat 2

# workspace gates exercised for this scope
cargo fmt --all -- --check
cargo test --workspace --exclude qrt-distributed
cargo clippy --workspace --exclude qrt-python --all-targets -- -D warnings
cargo check -p qrt-python
```

`cargo test --workspace` (without the exclusion) was blocked during this run by a
concurrently started, still-running `qrt-distributed` test process owned by other
work: the linker could not replace its test executable and the unrelated suite
did not terminate within the check window. That crate is outside A11–A19
ownership and was not modified here. All other workspace crates and every
A11–A19/provider test available in this checkout passed.

Measured environment: Windows, rustc 1.85.0, Python 3.13.1, Qiskit 2.6.2,
Qiskit Aer 0.18.4. GPU trace is actual local CuPy/CUDA bridge execution.

## HR23-HR25 continuation (2026-11-30)

- HR23 production controller: `adaptive_controller.rs` adds pilot separation,
  future-only variance replanning, hard reservation, per-batch overhead, drift
  suspension and explicit attainment/bias status. 2,000-repetition preregistered
  families cover fixed/predeclared/anytime/variance-replanned at equal
  epsilon/confidence; coverage stays >= 0.92, with the controller at 0.9605-1.0.
  The controller was also run over actual local Aer depolarizing-noise counts
  (proxy simulation, not a QPU). The anytime conservative-cost negative result
  remains. Decision: BASELINE_RETAINED for the default; explicit opt-in only.
- HR24 QEA: `qea.rs` provides auditable per-job/child execution analysis through
  CLI, SDK and HTTP, with bounded tenant-isolated opt-in observation retention and
  deterministic replay. Actual local CPU/GPU traces and intercepted-provider
  labels are distinct; counterfactual alternatives are explicitly labelled.
- HR25 contextual research: `adaptive_research.rs` provides a safety-masked,
  bounded, deterministic, shadow/kill-switch learner. Frozen labelled replay
  (including an unseen-family drift holdout) and 30 actual local jobs showed zero
  invariant violations. On the drift holdout static best scored 0.20/0.60 regret,
  adaptive 0.30/0.50, and the post-hoc time heuristic 0.80/0.0; the latter was not
  used to tune or promote a strategy. Decision: adaptive strategy INCONCLUSIVE,
  BASELINE_RETAINED, production default deterministic BALANCED/SINGLE.
- Evidence: `artifacts/reports/hr23_controller.json`,
  `artifacts/reports/hr23_aer_noise_controller.json`,
  `artifacts/reports/hr24_qea.json`, `artifacts/reports/hr25_research.json`;
  details in `docs/reports/HR1_ROUTER.md`.
