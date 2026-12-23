# Release work log

Local candidate 0.1.1 · 24 December 2026 · starting commit 66075a8

| Stage | Outcome |
| --- | --- |
| Inventory | Reviewed Cargo workspace and lock, PyO3 0.23.5, Maturin metadata, binding APIs, workflows, SDK docs and 0.1.0 artifacts. |
| Baseline | 501 Rust tests passed. The first isolated SDK run could not load an optional worker from the Desktop working directory. The full candidate check passed from the project root. |
| Packaging | Updated 0.1.1 versions and release description. Limited metadata to regular CPython 3.9–3.13 after the 3.14 build failed. Checked sdist contents, native dependencies and personal path strings. |
| Candidate iteration | Corrected Python indentation, the global context used by conditional inserts and stale distribution references before the final tests. |
| Platform tests | Five interpreter versions on Windows x64 and Linux x64. See [per-file results](PLATFORM_SUPPORT.md). |
| Integration | Validated Bell amplitudes, a qubit-order probe, input mutation, probabilities, conditional expectation, updates and persistence against NumPy. |
| Automation | Manual dispatch, required build checks, artifact manifest and isolated OIDC publisher prepared. Workflow lint passed. Hosted checks started on main. |
| Decision | Hold publication until approval and all mandatory checks pass. See [open items](RELEASE_CHECKLIST.md) and the [validation report](RELEASE_VALIDATION_REPORT.md). |

## GitHub validation

[Initial run at ee7dafa](https://github.com/alibertay/Heyit/actions/runs/51442284633) passed all five interpreter jobs on Linux ARM64. The distributed failover test exposed an interrupted frame read during concurrent outbound traffic. A pinned read now survives writes and heartbeat ticks. A regression test checks partial headers and bodies. The five split-dispatch tests passed on Linux and Windows after the fix. The full Linux workspace suite passed all 502 tests including the new regression case.

No Git history rewrite, account changes or package publication. No paid or live quantum jobs were run.
