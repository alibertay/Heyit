# Adaptive Sampling Evaluation

Status: **BASELINE_RETAINED** (no demonstrated sample savings).

Raw artifact: `artifacts/benchmarks/adaptive_comparison.json`
Reproduction: `python tests/research/adaptive_experiment.py` (built
`target/debug/qrt`).

## Experiment

- Actual CLI `estimate` runs using the predeclared-look Hoeffding union bound:
  epsilon=0.10, confidence=0.90, max_shots=2048, 30 independent seeds per scenario.
- Scenarios: deterministic Bell ZZ (truth 1), H/Z (truth 0), near-deterministic
  Ry with P(0)=0.99 (truth 0.98, Z), and weighted Bell `0.5*ZZ+0.5*XX` (truth 1).
- Fixed-N baseline: analytic Hoeffding with the same epsilon/alpha and
  `n = ceil(2 ln(2/alpha)/epsilon^2) = 600`; coverage simulated independently with
  the same 30 replications per scenario.

## Results

| Scenario | Truth | Adaptive coverage | Adaptive mean shots | Adaptive target-met rate | Fixed-N shots | Fixed-N simulated coverage |
|---|---:|---:|---:|---:|---:|---:|
| Bell ZZ | 1.00 | 30/30 | 1600 | 100% | 600 | 30/30 |
| H, Z | 0.00 | 30/30 | 1600 | 100% | 600 | 30/30 |
| Ry, Z (P0=0.99) | 0.98 | 30/30 | 1600 | 100% | 600 | 30/30 |
| 0.5ZZ+0.5XX Bell | 1.00 | 30/30 | 1600 | 100% | 600 | 30/30 |

The adaptive schedule stops at the first look meeting the conservative bound:
1600 shots (100, 200, 400, 800, 1600; the 2048 cap was available). Fixed-N at the
same nominal error needs 600 shots. Empirical coverage is at least nominal in this
small deterministic experiment, but 30 replications cannot prove coverage; the
mathematical union bound is the primary guarantee. The larger unit-test coverage
experiment (500 replications per representative distribution) is in
`qrt-sim::estimator` and includes p near 0/1, deterministic, and weighted terms.

## Conclusion and next experiment

The mandatory baseline is retained. The union-bound adaptive controller is
statistically valid but conservative and provides no measured sample advantage;
observing low variance does not legitimately shrink its radius. A future
experiment may implement a cited, exact anytime-valid empirical-Bernstein
confidence sequence with correct constants and compare it at equal coverage and
maximum error, including weighted observables and hardware batch overhead. Such a
method must be feature-flagged, pass the section 8 promotion criteria and preserve
zero hard-constraint/semantic violations.
