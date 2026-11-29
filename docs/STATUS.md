# QRT Status

Generated (UTC): 2026-11-29T10:37:58Z

Derived strictly from `harness/tasks.json` evidence. A task is DONE only
when its recorded checks passed; blocked and deferred work is shown
separately and is not counted as a pass.

## Totals by scope and status

| Scope | BLOCKED_EXTERNAL | DEFERRED_EXPERIMENTAL | DONE | FAILED | IN_PROGRESS | TODO | Total |
|---|---|---|---|---|---|---|---|
| extended | 4 | 3 | 2 | 0 | 0 | 0 | 9 |
| live | 3 | 0 | 0 | 0 | 0 | 0 | 3 |
| mandatory-local | 0 | 0 | 46 | 0 | 0 | 0 | 46 |
| research | 0 | 1 | 5 | 0 | 0 | 0 | 6 |

## Blocked and failed work

- **G02** (BLOCKED_EXTERNAL, extended): No authorized CUDA/cuQuantum SDK or GPU device is available; an isolated GPU adapter and contract tests cannot be built or verified in this environment.
- **G03** (BLOCKED_EXTERNAL, live): dependency G02 is BLOCKED_EXTERNAL; Actual local GPU verification requires authorized GPU hardware, driver, CUDA/cuQuantum SDK and timing run; unavailable.
- **Q02** (BLOCKED_EXTERNAL, extended): IBM Quantum official SDK is not installed, no live authorization exists, and offline adapter construction was not feasible without the pinned SDK.
- **Q03** (BLOCKED_EXTERNAL, extended): AWS Braket official SDK is not installed, no live authorization exists, and no bucket/account/storage configuration may be created.
- **Q04** (BLOCKED_EXTERNAL, extended): dependency Q02 is BLOCKED_EXTERNAL; dependency Q03 is BLOCKED_EXTERNAL; Provider-independent conformance depends on blocked IBM/Braket adapters; local mock contract tests pass but provider semantics cannot be verified.
- **Q05** (BLOCKED_EXTERNAL, live): dependency Q02 is BLOCKED_EXTERNAL; dependency Q04 is BLOCKED_EXTERNAL; Actual IBM QPU certification requires explicit live authorization, credentials and a spending cap; none were supplied.
- **Q06** (BLOCKED_EXTERNAL, live): dependency Q03 is BLOCKED_EXTERNAL; dependency Q04 is BLOCKED_EXTERNAL; Actual Braket QPU certification requires explicit live authorization, credentials and a spending cap; none were supplied.

## Evidence

Run logs and per-command JSON evidence live under `artifacts/runs/`.
Certification claims are only in `docs/reports/CERTIFICATION.md` and
`artifacts/reports/certification.json` when generated with final-tree evidence.
