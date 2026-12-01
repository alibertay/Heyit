# HR1 Review — current-tree audit and work preservation

Generated (UTC): 2026-12-01T12:46:12Z

## Provenance

- Current HEAD: `da7d6cdc074d40e74d21b1a3ffc43c563472fdca` on branch `main`
- Reviewed baseline: `ec05f2446e24fc42cb30ddcbeac3966f14ace12e`
- Dirty files: 137 (none discarded, stashed, reset or rebased)
- Committed diff from reviewed baseline: 313 file(s)
- Source: https://github.com/alibertay/Heyit/blob/da7d6cdc074d40e74d21b1a3ffc43c563472fdca

## Baseline gates

| Command | Exit | Duration | Log | SHA256 |
|---|---:|---:|---|---|
| `cargo test --workspace` | 0 | 42710 ms | `artifacts/reports/hr01_baseline/cargo_test_workspace.log` | `eda850cf88bca9d5c3d919fc6eb80bd8e90fc4b7ce442e01010b48e5e3591571` |
| `python harness/run.py validate-ledger` | 0 | 143 ms | `artifacts/reports/hr01_baseline/validate_v2.log` | `c2bac08bf8e1feaa7a1f4894e1e57213c18a56a3eef00bb1b51d8fbc8a302927` |
| `python harness/run.py validate-ledger --ledger hr1` | 0 | 136 ms | `artifacts/reports/hr01_baseline/validate_hr1.log` | `0ceb60d771759914168a3a9b5b97fa25e6d99f0cafaf60f357f0a62b07025fad` |
| `python harness/run.py verify --profile quick` | 0 | 29160 ms | `artifacts/reports/hr01_baseline/harness_quick_v2.log` | `4b83f45019905675549cf714d2589d3847f1d315b66705164bf629fe521d35f0` |

- `cargo test --workspace`: 294 passed, 0 failed.
- v2 quick harness: `PASS` (run `20261130T101952Z-verify-quick-b885330f`).
- Known local failures: none.
- Remote CI status is owner-managed and was not queried or modified; these are local results only.

## Inventory

- Rust files indexed: 99 across 6 crates.
- Python provider/GPU modules indexed: 13.
- Public schema snapshots: 7.
- Owner ASM: `crates/qrt-sim/src/asm_kernel.rs` (7793 bytes, `e8bedcb4f7f37bdb3fe636cd9ab64e4149984a550753639b7a058179b4ea5ef0`), preserved.

## Real dispatch paths

| Entry | Steps |
|---|---|
| CLI qrt run / plan | `crates/qrt-cli/src/main.rs:367 Commands::Run dispatch`<br>`crates/qrt-engine/src/runtime.rs:522 QrtRuntime::run`<br>`crates/qrt-engine/src/planner.rs:102 Planner::plan`<br>`crates/qrt-engine/src/runtime.rs:416 execute_direct`<br>`crates/qrt-engine/src/backend.rs:95 Backend::execute`<br>`crates/qrt-sim/src/statevector.rs:20 KernelMode dispatch` |
| CLI durable/HTTP jobs | `crates/qrt-cli/src/main.rs:374 Commands::Serve`<br>`crates/qrt-cli/src/server.rs:675 POST /v1/jobs`<br>`crates/qrt-engine/src/executor.rs:150 JobService::submit`<br>`crates/qrt-engine/src/executor.rs:289 worker_loop`<br>`crates/qrt-engine/src/runtime.rs:272 execute_recorded` |
| Python SDK | `crates/qrt-python/src/python.rs runtime methods`<br>`crates/qrt-engine/src/runtime.rs QrtRuntime`<br>`crates/qrt-engine/src/executor.rs JobService` |
| GPU explicit backend | `crates/qrt-engine/src/backend.rs:558 GpuBackend registration`<br>`crates/qrt-engine/src/gpu.rs:193 GpuBackend::execute`<br>`crates/qrt-engine/src/gpu.rs:94 run_worker process-per-job`<br>`python/qrt_gpu/gpu_worker.py` |
| Provider offline fixture | `crates/qrt-cli/src/main.rs:1318 ProviderCommand::RunOffline`<br>`crates/qrt-engine/src/providers.rs:1533 run_offline_provider`<br>`python/qrt_providers/bridge.py`<br>`python/qrt_providers/ibm_adapter.py and braket_adapter.py` |
| Distributed coordinator/worker | `crates/qrt-distributed/src/bin/qrtd.rs`<br>`crates/qrt-distributed/src/coordinator.rs`<br>`crates/qrt-distributed/src/worker.rs`<br>`crates/qrt-engine/src/runtime.rs execute_direct/execute_recorded` |

## Section 1 findings classification

| ID | Finding | Status | Current evidence |
|---|---|---|---|
| F1 | Generic live-provider execution is disconnected | **confirmed** | crates/qrt-engine/src/providers.rs:1811 ProviderBackend::execute refuses generic execution<br>crates/qrt-engine/src/providers.rs:2244 returns Ok(None)<br>crates/qrt-engine/src/providers.rs:2720 registry only adds fixture-backed providers |
| F2 | Main policy is baseline single-backend routing | **confirmed** | crates/qrt-engine/src/request.rs:26 exposes MinTime/MinCost only<br>crates/qrt-engine/src/request.rs:None default MinTime<br>crates/qrt-engine/src/planner.rs selects one eligible backend; adaptive_planner Balanced/Pareto remains experimental |
| F3 | GPU bridge overhead / process-per-job | **confirmed** | crates/qrt-engine/src/gpu.rs:633 spawns a worker process inside GpuBackend::run_worker<br>historical E05 end-to-end CLI GPU rows are about 2.4-2.6 seconds for 8-20q<br>HR03 remeasures the current bridge scope separately; no persistent worker exists yet |
| F4 | Planner and small-workload regressions | **changed** | docs/reports/FINAL_BENCHMARKS.md records planner 20 plans 2.573 ms, Bell E2E 373.1 us and adaptive 444.2 us<br>HR03 records a fresh current-tree baseline with distinct cold/warm/kernel/service scopes<br>No optimization is claimed in HR01-HR03; attribution belongs to HR09/HR10 |
| F5 | Native engine competition/assembly | **confirmed** | Owner-written x86-64 assembly exists for the single-qubit strided kernel only<br>Scalar/SSE2/AVX2/ASM modes are runtime-dispatched with scalar fallback<br>Historical QRT-vs-Aer/Stim comparisons mix CLI and in-process timing scopes |
| F6 | Adaptive performance not established | **confirmed** | docs/reports/ADAPTIVE_RESEARCH.md records 0.818 holdout coverage versus nominal 0.95<br>The anytime confidence sequence is conservative and the bandit has synthetic replay evidence only<br>Experimental components remain non-default |
| F7 | Stale release bookkeeping | **changed** | docs/STATUS_V2.md was generated before later v2 work and did not match the live ledger<br>v2 E01-E04 were rerun individually during HR02; E05-E08 remain open with per-row reasons in hr02_status_reconciliation.json<br>No bulk promotion was performed |
| F8 | Documentation/privacy | **confirmed** | README still presents QRT local-first identity rather than Heyit Smart Quantum Runtime<br>Historical reports contain workstation path strings; new HR curated artifacts are sanitized<br>Historical files are preserved and labeled rather than rewritten |

## Ledger and inherited-contract traceability

- v1: 64 tasks, preserved (`harness/tasks_v1.json`); counts {'BLOCKED_EXTERNAL': 7, 'DEFERRED_EXPERIMENTAL': 4, 'DONE': 53}.
- v2: 61 tasks; counts {'DONE': 59, 'LIVE_EXEMPT': 2}; missing v1 crosswalk IDs: none.
- v2 status report timestamp: 2026-12-01T12:20:19Z; handoff status: INCOMPLETE_HOST_LIMIT.
- HR1: 30 tasks in `harness/tasks_hr1.json`; counts {'DONE': 30}.
- SR: PRESENT — QRT_SMART_ROUTING_AGENT_ROADMAP.md is absent; SR status is unverified and not fabricated.

### v2 E rows

| ID | Status | Attempts | Evidence entries | Note |
|---|---|---:|---:|---|
| E01 | DONE | 1 | 4 | see hr02_status_reconciliation.json |
| E02 | DONE | 2 | 1 | see hr02_status_reconciliation.json |
| E03 | DONE | 1 | 1 | see hr02_status_reconciliation.json |
| E04 | DONE | 1 | 4 | see hr02_status_reconciliation.json |
| E05 | DONE | 1 | 1 | see hr02_status_reconciliation.json |
| E06 | DONE | 1 | 1 | see hr02_status_reconciliation.json |
| E07 | DONE | 1 | 1 | see hr02_status_reconciliation.json |
| E08 | DONE | 1 | 1 | see hr02_status_reconciliation.json |

## Stale or duplicate paths

| Path | Classification | Reason |
|---|---|---|
| `harness/run_v1.py and harness/tasks.json/tasks_v1.json` | historical-preserved | v1 harness remains runnable for historical evidence; v2/HR1 use separate ledgers. |
| `tests/oracle/oracle.py versus tests/oracle/oracle_v2.py` | historical-preserved | v1 oracle is retained; v2 oracle adds Qiskit/Aer/Stim/dynamic coverage. |
| `docs/ROADMAP.md versus docs/ROADMAP_V2.md` | historical-preserved | v1 roadmap is historical; v2 and the external HR roadmap are additive. |
| `tests/bench/final_benchmarks.py versus tests/bench/hr1_baseline.py` | different-scope | E05 final protocol is preserved; HR03 freezes a new named-scope foundation baseline. |
| `crates/qrt-engine/src/planner.rs versus adaptive_planner.rs` | experimental-not-wired | The main planner remains baseline single-backend; Pareto/bandit code is experimental. |
| `crates/qrt-distributed coordinator/worker versus in-process JobService` | intentional-companion | Distributed topology is a separate deployment path over the same engine runtime. |
| `python/qrt_providers versus crates/qrt-engine/src/providers.rs` | layered-provider-boundary | Rust provider registry/config and Python pinned-SDK bridge are complementary layers, not duplicate planners. |
| `harness/config_v2.json security/release-v1 profile references` | fixed-stale-reference | The profiles referenced a non-existent tests/security/security_v2.py; HR02 replaced it with the existing test_http_multiuser.py. |

## Privacy and preservation

- No owner change was discarded; no reset, stash, rebase or force operation was run.
- Historical reports and raw evidence remain byte-preserved.
- New HR curated output is sanitized. Historical reports with personal path strings: [{'path': 'docs/reports/HR2_CERTIFICATION.md', 'personal_path_occurrences': 1}].

## Evidence

- Machine-readable inventory: `artifacts/reports/hr01_inventory.json`
- Baseline logs: `artifacts/reports/hr01_baseline/`
- Current HR03 baseline summary: `artifacts/reports/hr03_baseline.json`
