# Planner Evaluation

Status: **BASELINE_RETAINED**. No uncertainty-aware promotion.

Raw data: `artifacts/benchmarks/planner_evaluation.json`
Reproduce: `python tests/research/planner_experiment.py` after building the CLI.

## Design

Real CLI planner estimates for local backends were replayed with seeded
multiplicative lognormal latency noise (`sigma=0.45`, 300 replications/workload,
seed 20261128). The baseline chooses the minimum estimated total time. The
experimental candidate multiplies each estimate by 1.15 for ranking (a synthetic
risk inflation, since the two local simulators expose the same queue uncertainty).
Regret is measured against the oracle best actual latency per replay. No hard
constraint was relaxed; this is an offline replay, not a provider experiment.

## Results

| Workload | Eligible backends | Baseline mean regret (s) | Risk-inflated regret (s) | Relative improvement | Baseline oracle win rate |
|---|---:|---:|---:|---:|---:|
| Bell 2q | 2 | 0.000265 | 0.000265 | 0% | 52% |
| GHZ 16q | 2 | 0.000406 | 0.000406 | 0% | 96.7% |
| GHZ 32q | 1 | 0 | 0 | — | — |
| GHZ 100q | 1 | 0 | 0 | — | — |
| Rz 12q (non-Clifford) | 1 | 0 | 0 | — | — |

The synthetic risk factor does not change the ranking between local state-vector
and stabilizer when both are eligible, so there is no measured benefit. The
baseline is transparent, deterministic and already respects hard constraints.

## Limitations and next experiment

- Only two local backends exist; there is no observed queue, calibration or cost
  uncertainty to learn from. Provider/GPU candidates are unavailable.
- Synthetic noise is not a hardware benchmark and cannot establish a scientific
  or commercial advantage.
- A real promotion study would need authorized provider replay with queue/cost
  spikes, distribution shift, stale snapshots and unknown costs, plus a
  predeclared holdout and the section 8 promotion thresholds. Until then the
  uncertainty-aware policy remains disabled/experimental.
