# Noise-Aware Routing Proxy Research

Status: **INCONCLUSIVE / BLOCKED_EXTERNAL** (no calibration ground truth).

## Question

Can dated calibration/capability snapshots and explicit uncertainty improve
backend/route selection without overclaiming fidelity?

## Status of implementation

v1 has no provider adapter, live calibration feed or device. The planner therefore
does not expose noise-aware routing claims. A future offline replay layer would
store calibration snapshots with source, timestamp, age and per-qubit/edge
metadata; the planner would treat stale or unknown data as ineligible under hard
constraints and report a proxy decision with uncertainty.

## Evaluation plan (not executed)

1. Pin and sanitize calibration snapshots; never include tokens or account ids.
2. Compare proxy ranking to a held-out measured outcome for the same circuits.
3. Report calibration age, missing-edge behavior, out-of-distribution routes and
   the proxy's uncertainty; preserve failures.
4. Do not expose a generic minimum-fidelity guarantee. Distinguish offline replay
   from real hardware evidence.

## Conclusion

No comparison to ground truth was possible because no authorized hardware or
calibration data existed. The local planner remains noise-blind and honest about
it; it does not claim that ideal simulation predicts hardware quality.
