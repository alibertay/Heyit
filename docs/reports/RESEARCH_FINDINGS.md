# Research Findings and Promotion Decisions

This synthesis covers optional research tasks and must be read with the raw
artifacts. No positive scientific novelty or quantum advantage is claimed.

## A05 — Adaptive sampling

Status: **BASELINE_RETAINED**. See `ADAPTIVE_SAMPLING.md`,
`artifacts/benchmarks/adaptive_comparison.json`.

Actual CLI adaptive runs at epsilon=0.1, confidence=0.9 used 1600 shots per
scenario versus 600 for a fixed-N Hoeffding baseline at the same nominal error.
Empirical coverage was at least nominal in the 30-replication smoke test, but the
union-bound method is conservative and gives no measured shot savings. The
mathematical guarantee remains the primary validity property. Next falsifiable
experiment: implement a cited exact anytime-valid empirical-Bernstein confidence
sequence and compare equal-coverage shot counts, including weighted terms.

## P05 — Planner uncertainty

Status: **BASELINE_RETAINED**. See `PLANNER_EVALUATION.md`,
`artifacts/benchmarks/planner_evaluation.json`.

Real planner estimates for two local backends were replayed with seeded synthetic
latency noise. A simple risk-inflated ranking produced exactly the same decisions
and zero regret improvement. There is no provider queue/cost/calibration signal in
this environment. The transparent deterministic baseline remains default.

## A06 — Online planning/bandit

Status: **DEFERRED_EXPERIMENTAL**. A contextual-bandit planner would need
observable provider traces and an authorization/live environment. Implementing it
against two deterministic local simulators would produce a misleading experiment
with no operational generalization. It remains disabled and no online exploration
is performed. Revisit only after authorized multi-backend traces exist and a
predeclared holdout protocol with bounded exploration is approved.

## Q07 — Noise-aware proxy

Status: **INCONCLUSIVE**. No calibration ground truth or provider hardware is
available. The planner does not claim noise-aware routing. See `NOISE_PROXY.md`.

## D06 — QIR import

Status: **DEFERRED_EXPERIMENTAL**. Feasibility and required rejection rules are in
`QIR_FEASIBILITY.md`; no QIR implementation or compatibility claim exists.

## Promotion rule

No experimental policy is promoted. Any future promotion requires zero hard
violations, no semantic change, coverage consistent with the stated guarantee,
at least 10% median improvement on a predeclared held-out metric with a paired
uncertainty interval excluding no-improvement, and no unacceptable tail/failure
regression. Parameters must be frozen before holdout.
