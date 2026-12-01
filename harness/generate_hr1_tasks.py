#!/usr/bin/env python3
"""Generate the canonical 30-task HR1 ledger.

The ledger is the source of truth after generation. This script intentionally
refuses to overwrite an existing ledger unless --force is supplied, so status
and evidence are never silently reset.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "harness" / "tasks_hr1.json"

TASKS = [
    {
        "id": "HR01", "title": "Current-tree audit and work preservation",
        "depends_on": [], "scope": "foundation",
        "mapped_legacy_ids": ["U01", "SR01", "SR06"],
        "implementation_files": [
            "tests/tooling/hr1_audit.py",
            "artifacts/reports/hr01_inventory.json",
            "docs/reports/HR1_REVIEW.md",
        ],
        "acceptance": [
            "Inventory branch/HEAD/dirty files, modules, public schemas, dispatch paths and owner ASM.",
            "Classify every roadmap section 1 finding as confirmed/already-resolved/changed/cannot-reproduce.",
            "Run baseline cargo test --workspace and quick harness with original failures preserved.",
            "Emit sanitized hr01_inventory.json and HR1_REVIEW.md with immutable source links.",
        ],
        "checks": [["python", "tests/tooling/hr1_audit.py", "--check"]],
    },
    {
        "id": "HR02", "title": "Ledger/evidence reconciliation and resumable harness",
        "depends_on": ["HR01"], "scope": "foundation",
        "mapped_legacy_ids": ["U02", "U03", "U04", "U05", "U06", "E07", "SR02", "SR06"],
        "implementation_files": [
            "harness/run.py",
            "harness/tasks_hr1.json",
            "harness/config_hr1.json",
            "harness/hr1_checks.json",
            "harness/tests_hr1/test_harness_hr1.py",
            "docs/HANDOFF_HR1.md",
        ],
        "acceptance": [
            "Register all 30 HR tasks with dependencies, source refs, legacy crosswalk, files, acceptance, checks and evidence.",
            "Validate DAG, IDs, transitions, evidence files/hashes and dependency invalidation deterministically.",
            "Register review-quick/provider/gpu/router/perf/science/release profiles with aggregation, atomic checkpoint and report generation.",
            "Self-test invalid DONE, corrupt/missing evidence, restart, dependency invalidation, dual-ledger counting and stable status.",
            "Reconcile stale v2 status only after rerunning acceptance; snapshot before/after with per-row reasons.",
        ],
        "checks": [
            ["python", "-m", "unittest", "discover", "-s", "harness/tests_hr1", "-v"],
            ["python", "harness/run.py", "validate-ledger"],
            ["python", "harness/run.py", "validate-ledger", "--ledger", "hr1"],
        ],
    },
    {
        "id": "HR03", "title": "Freeze fair baseline and workload protocol",
        "depends_on": ["HR01"], "scope": "foundation",
        "mapped_legacy_ids": ["N01", "E05", "SR47", "SR49"],
        "implementation_files": [
            "tests/bench/hr1_baseline.py",
            "artifacts/reports/hr03_baseline.json",
            "artifacts/reports/hr03_baseline.md",
            "artifacts/benchmarks/hr1_baseline/raw/hr03_raw.json",
        ],
        "acceptance": [
            "Freeze circuit hashes, seeds, shots, precision, threads, versions, memory caps and workload families.",
            "Measure cold CLI, warm in-process, kernel-only and service scopes with warmups, interleaved bounded repeats and p50/p95.",
            "Record CPU scalar/SSE2/AVX2/ASM, GPU bridge and planner baselines without OOM.",
            "Preserve historical reports and emit runnable tests/bench/hr1_baseline.py plus raw/curated evidence.",
        ],
        "checks": [["python", "tests/bench/hr1_baseline.py", "--profile", "quick"]],
    },
    {
        "id": "HR04", "title": "Profile GPU execution boundaries",
        "depends_on": ["HR03"], "scope": "gpu-native",
        "mapped_legacy_ids": ["G11", "G12", "G13", "G14", "G15", "G16", "SR10", "SR49"],
        "acceptance": [
            "Measure process launch, imports, CUDA context, allocation, transfers, compilation/cache, kernel, sampling and serialization separately.",
            "Use the actual local GPU and record device, driver, memory, SDK, f64 parity, per-stage timing and peak memory for at least three sizes.",
            "Explain cold/warm overhead and bottlenecks; do not infer a universal CPU/GPU crossover.",
        ],
    },
    {
        "id": "HR05", "title": "Persistent GPU worker and versioned IPC",
        "depends_on": ["HR04"], "scope": "gpu-native",
        "mapped_legacy_ids": ["G12", "G13", "G14", "G15", "G16", "R02", "SR07", "SR33", "SR49"],
        "acceptance": [
            "Implement a bounded long-lived GPU worker with versioned framed IPC, request IDs, deadlines and deterministic shutdown.",
            "Zero logical state between jobs; reuse buffers only under safe lifetime/isolation contracts; preserve f64 semantics.",
            "Test sequential circuits, concurrency, cancellation, malformed/duplicate frames, child exit, restart, idle timeout and no silent fallback on actual GPU.",
        ],
    },
    {
        "id": "HR06", "title": "GPU admission, memory and crossover model",
        "depends_on": ["HR05"], "scope": "gpu-native",
        "mapped_legacy_ids": ["G14", "G15", "G16", "R07", "SR07", "SR10", "SR15", "SR21"],
        "acceptance": [
            "Add device identity/freshness, available-memory-aware conservative workspace estimates, typed OOM/driver-loss failure and safe caps.",
            "Fit latency prediction from measured cold/warm traces and route only when feasible and objective-warranted.",
            "Acceptance includes real CPU/GPU parity, forced/automatic selection, unavailable/insufficient-memory refusal and no CPU result labeled GPU.",
        ],
    },
    {
        "id": "HR07", "title": "Native kernels and owner assembly audit",
        "depends_on": ["HR03"], "scope": "performance",
        "mapped_legacy_ids": ["N02", "N03", "N04", "SR46", "SR49"],
        "acceptance": [
            "Profile scalar, SSE2, AVX2/FMA and owner ASM across strides, targets, gate arities, fusion, stabilizer, sampling and memory bandwidth.",
            "Preserve owner assembly and independent scalar references; check calling convention, alignment, bounds, aliasing, feature detection and fallback.",
            "Run randomized differential tests, serial/parallel parity and paired before/after measurements; retain prior fast kernels when new ones lose.",
        ],
    },
    {
        "id": "HR08", "title": "Fair native vs external simulator benchmark",
        "depends_on": ["HR06", "HR07"], "scope": "performance",
        "mapped_legacy_ids": ["N01", "E05", "SR49", "SR51"],
        "acceptance": [
            "Implement fair in-process and independent end-to-end comparisons with the same compiled workload, precision, shots, threads and result semantics.",
            "Record startup separately, mark unsupported features explicitly and include real GPU/local engine measurements.",
            "Publish raw paired timings, parity, p50/p95, peak memory and honest speedup uncertainty; no CLI-vs-in-process marketing ratio.",
        ],
    },
    {
        "id": "HR09", "title": "Attribute planner / Bell / adaptive regressions",
        "depends_on": ["HR03"], "scope": "planner",
        "mapped_legacy_ids": ["A14", "SR10", "SR49", "SR52"],
        "acceptance": [
            "Instrument planner, compiler/analyzer, registry discovery, request hashing/serialization, allocation, snapshot handling and execution.",
            "Reproduce 20-plan, Bell end-to-end and adaptive-estimation scopes and count compilations/hashes/probes.",
            "Explain the historical 9.93x/1.54x/3.04x regressions or document why exact reproduction differs.",
        ],
    },
    {
        "id": "HR10", "title": "Eliminate redundant planner work safely",
        "depends_on": ["HR09", "HR06"], "scope": "planner",
        "mapped_legacy_ids": ["SR08", "SR10", "SR12", "SR19", "SR49"],
        "acceptance": [
            "Cache only deterministic analyzed/compiled artifacts and validated capability snapshots bounded by count/bytes.",
            "Key on semantic identity, bindings, target, topology, versions, limits and calibration epoch; invalidate on relevant changes.",
            "Never cache authorization/admission; test hit/miss/eviction, stale snapshots, topology change, concurrency, tenant isolation and tamper.",
            "Measure warm/cold p50/p95 and memory before/after against the reproduced HR09 baseline.",
        ],
    },
    {
        "id": "HR11", "title": "Calibrated backend profiles and predictions",
        "depends_on": ["HR06", "HR10"], "scope": "planner",
        "mapped_legacy_ids": ["SR07", "SR08", "SR09", "SR10", "SR11", "SR12", "A14", "A17"],
        "acceptance": [
            "Expose typed registry capabilities, actual availability, snapshot source/TTL, cost, calibration, concurrency and evidence class.",
            "Train simple measured local models on the HR03 split with independent calibration, residual/conformal intervals and OOD refusal.",
            "Report coverage and distribution shift honestly; address the reviewed 0.818 holdout coverage versus nominal 0.95.",
        ],
    },
    {
        "id": "HR12", "title": "Audit existing real SDK adapters and capability registry",
        "depends_on": ["HR01", "HR02"], "scope": "provider",
        "mapped_legacy_ids": ["Q11", "Q12", "Q13", "Q14", "Q15", "Q16", "Q17", "Q18", "SR07", "SR08", "SR35"],
        "acceptance": [
            "Inspect pinned IBM/Braket SDK object creation, transpilation, mappings, status/result parsing, cancel, usage and idempotency boundaries.",
            "Distinguish configured offline fixture, live-configured device, capability snapshot, usable execution permission and unavailable.",
            "Rerun the 39 offline provider tests or current equivalent, egress-denied tests and capability matrix; no provider network call.",
        ],
    },
    {
        "id": "HR13", "title": "Explicit authorization and unified admission",
        "depends_on": ["HR11", "HR12"], "scope": "provider",
        "mapped_legacy_ids": ["Q16", "Q17", "Q18", "SR15", "SR19", "SR31", "SR32"],
        "acceptance": [
            "Design one typed authorization/admission object bound to job, tenant, device allowlist, scope, explicit consent, cost ceiling, expiry and retries.",
            "Integrate atomic cost reservation with durable jobs and unknown/stale quote refusal; default zero spend and simulation.",
            "Test missing credentials, no-network, stale/tampered/expired plans, wrong tenant/device, overflow, concurrency and split reservations.",
        ],
    },
    {
        "id": "HR14", "title": "Connect provider adapter to actual Backend execution lifecycle",
        "depends_on": ["HR13"], "scope": "provider",
        "mapped_legacy_ids": ["Q13", "Q15", "Q16", "Q17", "SR17", "SR33", "SR35"],
        "acceptance": [
            "Replace generic refusal-only provider execution with conditional authorized execution through real SDK bridge paths, preserving default refusal.",
            "Implement durable submit/poll/result/cancel, persisted intent/attempt IDs, actual device/session metadata and normalized provenance.",
            "Test generic CLI/SDK/HTTP provider paths under intercepted offline SDK transport, malformed results, unsupported features, disconnects and budget refusal.",
        ],
    },
    {
        "id": "HR15", "title": "Reconciliation, crash recovery and billing safety",
        "depends_on": ["HR14"], "scope": "provider",
        "mapped_legacy_ids": ["R01", "R02", "R03", "R04", "R05", "R06", "Q16", "SR31", "SR32", "SR33", "SR34", "SR35", "SR36"],
        "acceptance": [
            "Implement real common reconciliation where provider evidence allows; preserve same-token Braket retry and no invented IBM idempotency.",
            "Persist external handles, classify ambiguous submissions, never blindly resubmit and keep unresolved usage operator-visible.",
            "Fault-inject before send, after external acceptance before local ack, duplicate/late results, restart, cancellation races, throttling and budget exhaustion.",
        ],
    },
    {
        "id": "HR16", "title": "Policy schema, migration and deterministic objectives",
        "depends_on": ["HR10", "HR11"], "scope": "router",
        "mapped_legacy_ids": ["SR03", "SR04", "SR05", "SR15", "SR16", "SR17", "SR18", "SR19", "SR20"],
        "acceptance": [
            "Implement BALANCED/MAX_PERFORMANCE/MIN_COST/MAX_ACCURACY/CUSTOM plus legacy aliases and manual/scope separation in actual request schemas.",
            "Use deterministic normalization, hard filters before Pareto ranking, stable tie breaks and explicit unknown fallback.",
            "Test serialization/migration, invalid weights, API equivalence, all policy combinations and a small exhaustive oracle.",
        ],
    },
    {
        "id": "HR17", "title": "Wire single-backend router into common execution path",
        "depends_on": ["HR14", "HR16"], "scope": "router",
        "mapped_legacy_ids": ["SR15", "SR16", "SR17", "SR18", "SR19", "SR20", "SR21", "A15"],
        "acceptance": [
            "Replace baseline-only main selection with a versioned Smart Router on all public plan/execute routes while preserving baseline comparison/fallback.",
            "Compare candidate-specific compilation, cost/latency/uncertainty, scope and resource fit with a decision trace and Pareto frontier.",
            "Test automatic CPU/GPU selection, stabilizer/native eligibility, manual override, fixture/intercepted provider selection and CLI/SDK/HTTP equivalence.",
        ],
    },
    {
        "id": "HR18", "title": "Integrate actual local external engines and Qiskit input",
        "depends_on": ["HR11", "HR16"], "scope": "router",
        "mapped_legacy_ids": ["SR13", "SR14", "SR46"],
        "acceptance": [
            "Add actual pinned Aer state-vector/counts/expectation paths and CUDA-Q local target where supported, with capability matrix and refusal.",
            "Support Qiskit circuit ingestion with logical-order validation and unsupported-construct rejection.",
            "Test actual engine invocation, independent parity, bounded worker lifecycle and provenance; keep native-only installation independent.",
        ],
    },
    {
        "id": "HR19", "title": "Whole-shot partition and compatibility gate",
        "depends_on": ["HR17", "HR18"], "scope": "router",
        "mapped_legacy_ids": ["SR03", "SR22", "SR24", "SR26", "SR27", "SR28", "SR29", "SR30"],
        "acceptance": [
            "Introduce/reuse a versioned parent/child plan with semantic identity, distinct child attempts, seed derivation and whole-circuit execution.",
            "Reject gate-sequence/statevector fragments, incompatible bindings/basis/noise/postselection and overflow/duplicate children.",
            "Test shot conservation, unique seeds, 40k/50k/10k Bell plan, real small independent local jobs and exact-statevector split rejection.",
        ],
    },
    {
        "id": "HR20", "title": "Integer constrained multi-backend allocation",
        "depends_on": ["HR19", "HR11", "HR13"], "scope": "router",
        "mapped_legacy_ids": ["SR23", "SR24", "SR25", "SR27", "SR28", "SR29"],
        "acceptance": [
            "Optimize integer shots/jobs with activation fees, min/max/granularity, capacity, queue/deadline/makespan and total cost reservation.",
            "Use deterministic exact enumeration for small cases and a bounded heuristic with disclosed optimality/timeout for large cases.",
            "Test exhaustive oracle, randomized feasibility, activation-cost crossover, tight deadlines, capacity/rounding and all-infeasible typed results.",
        ],
    },
    {
        "id": "HR21", "title": "Scientifically valid aggregation and verification",
        "depends_on": ["HR19", "HR20"], "scope": "router",
        "mapped_legacy_ids": ["SR24", "SR25", "SR26", "SR27", "SR28", "SR29", "SR30", "SR38", "SR46"],
        "acceptance": [
            "Implement validated count pooling, explicit heterogeneous mixtures with strata/weights, stratified weighted observables and valid joint confidence.",
            "Keep actual allocation weights separate from intended target weights; return typed unsupported/unknown where assumptions fail.",
            "Test Bell mixture fixture, asymmetric mappings, drift, duplicates/partial batches, unknown bias refusal and an independent NumPy/Aer oracle.",
        ],
    },
    {
        "id": "HR22", "title": "Execute split plans through real coordinator",
        "depends_on": ["HR15", "HR20", "HR21"], "scope": "router",
        "mapped_legacy_ids": ["SR31", "SR32", "SR33", "SR34", "SR35", "SR36", "SR37", "R03", "R04", "R05", "R06", "R07", "R08"],
        "acceptance": [
            "Dispatch child batches through real worker/TLS and local execution plus intercepted provider SDK paths under one parent lifecycle and reservation.",
            "Enforce fencing, backpressure, timeout, cancellation, partial results, safe replay and undispatched-only replanning with global caps.",
            "Test two real loopback TLS processes, actual local engines, failure/failover, restart mid-batch, lost ack, duplicate/late usage and partial target-unmet.",
        ],
    },
    {
        "id": "HR23", "title": "Adaptive allocation and confidence engine",
        "depends_on": ["HR21", "HR22"], "scope": "adaptive",
        "mapped_legacy_ids": ["A11", "A12", "A13", "SR38", "SR39", "SR40", "SR50"],
        "acceptance": [
            "Audit adaptive alpha accounting, bounded observations, fixed/predeclared/anytime stopping, pilot separation and weighted composition.",
            "Implement a production controller over the common execution path that replans only future independent work within reservations.",
            "Evaluate with at least 2,000 repetitions per preregistered family, rare/degenerate cases, weighted observables, drift and budget exhaustion.",
        ],
    },
    {
        "id": "HR24", "title": "Quantum Execution Analysis and observation feedback",
        "depends_on": ["HR22", "HR23"], "scope": "adaptive",
        "mapped_legacy_ids": ["SR41", "SR42", "SR43", "SR53", "A14"],
        "acceptance": [
            "Record per-job/child timeline, decisions, rejected alternatives, predicted/observed stage times, money, quality, intervals and model versions.",
            "Expose concise human and machine-readable QEA via the public API with bounded tenant-isolated retention and no default secrets/circuit data.",
            "Test ledger reconciliation, unknown/partial cases, deterministic frozen replay, schema/retention/cross-tenant isolation and distinct evidence classes.",
        ],
    },
    {
        "id": "HR25", "title": "Online decision research and safe promotion",
        "depends_on": ["HR24", "HR17"], "scope": "adaptive",
        "mapped_legacy_ids": ["A15", "A16", "A17", "A18", "A19", "SR43", "SR44", "SR45", "SR50", "SR51", "SR52"],
        "acceptance": [
            "Reuse Pareto/bandit code with contextual features, hard eligibility masks, uncertainty-aware reward, bounded state, deterministic replay and kill switch.",
            "Compare static/best-single, heuristics, Pareto, split and adaptive strategies on frozen local measurements and labeled replay including drift.",
            "Record PROMOTED/BASELINE_RETAINED/INCONCLUSIVE per strategy; production default remains deterministic BALANCED/SINGLE unless promotion is proven.",
        ],
    },
    {
        "id": "HR26", "title": "Public product integration and tested user journeys",
        "depends_on": ["HR17", "HR18", "HR22", "HR24", "HR25"], "scope": "release",
        "mapped_legacy_ids": ["E01", "E02", "E03", "SR20", "SR21", "SR53", "SR54", "SR55"],
        "acceptance": [
            "Complete coherent CLI/Python SDK/HTTP UX for discovery, plan, execute, policies, split, lifecycle, explanation/QEA, manual override and scope constraints.",
            "Preserve backward-compatible flags/imports; version and migrate schemas; examples use actual accepted syntax.",
            "Verify clean-environment CLI/wheel/HTTP parity, all policies, actual GPU and compatible multi-engine jobs, intercepted providers and tiny classical references.",
        ],
    },
    {
        "id": "HR27", "title": "Integrated science, competitive and regression benchmark",
        "depends_on": ["HR08", "HR10", "HR21", "HR23", "HR25", "HR26"], "scope": "release",
        "mapped_legacy_ids": ["U05", "E05", "SR46", "SR47", "SR48", "SR49", "SR50", "SR51", "SR52"],
        "acceptance": [
            "Freeze the final protocol before evaluation with actual local workloads and separately labeled synthetic/replay provider traces.",
            "Compare equivalent semantics/cost against native, Aer/Stim/CUDA-Q, best-single, naive split, Pareto and adaptive policies.",
            "Run at least 1,000 seeded planner scenarios and the inherited 2,000 unitary + 1,000 Clifford + 200 dynamic oracle with CPU/GPU parity.",
            "Report cold/warm/kernel/whole-job p50/p95, peak memory, planning overhead, coverage, bias, cost error and all regressions.",
        ],
    },
    {
        "id": "HR28", "title": "Security, evidence hygiene and dependency audit",
        "depends_on": ["HR15", "HR22", "HR24", "HR26"], "scope": "release",
        "mapped_legacy_ids": ["E02", "E04", "E06", "SR37", "SR56"],
        "acceptance": [
            "Audit SDK/IPC/worker/native unsafe boundaries, untrusted inputs, auth, tenant isolation, quotas, cancellation, budget atomicity and secret redaction.",
            "Run available fuzz/sanitizer/static tools, dependency advisories and license checks; produce an SBOM and report unsupported tooling.",
            "Scan curated evidence/manifests for personal paths, credentials and secret references; preserve historical hashes locally and sanitize new artifacts.",
        ],
    },
    {
        "id": "HR29", "title": "Independent review, documentation and clean-room packaging",
        "depends_on": ["HR02", "HR26", "HR27", "HR28"], "scope": "release",
        "mapped_legacy_ids": ["E03", "E06", "E07", "SR55", "SR56", "SR57"],
        "acceptance": [
            "Perform a fresh independent-pass review of implementation, public-path tests, formulas, evidence freshness and remaining limitations.",
            "Reconcile stale status/handoff/README/version metadata with the actual tree while preserving dated historical reports.",
            "Build local binaries/wheel/source/optional extras, verify clean-environment install, checksums and SBOM without publishing.",
        ],
    },
    {
        "id": "HR30", "title": "Final certification and autonomous handoff",
        "depends_on": ["HR02", "HR27", "HR28", "HR29"], "scope": "release",
        "mapped_legacy_ids": ["E08", "SR58"],
        "acceptance": [
            "Validate all 30 HR tasks and inherited 59 v2 + 58 SR mandatory tasks against actual acceptance evidence.",
            "Run aggregate review-release/release-v1/router-release equivalents on the frozen candidate and hash source/config/evidence.",
            "Generate the final feature/certification matrix, before/after performance, provider offline/live boundaries, research decisions and onboarding.",
            "Report the terminal section 7 status honestly; Q19/Q20 remain LIVE_EXEMPT and are not counted as passes.",
        ],
    },
]


def task_record(spec: dict) -> dict:
    return {
        "id": spec["id"],
        "title": spec["title"],
        "depends_on": list(spec["depends_on"]),
        "scope": spec["scope"],
        "mandatory": True,
        "source_refs": [
            f"plan/HEYIT_DEVELOPMENT_ROADMAP.md#HR{spec['id'][2:]}",
            "docs/ROADMAP_V2.md",
        ],
        "mapped_legacy_ids": list(spec["mapped_legacy_ids"]),
        "implementation_files": list(spec.get("implementation_files", [])),
        "acceptance": list(spec["acceptance"]),
        "checks": [list(command) for command in spec.get("checks", [])],
        "status": "TODO",
        "evidence": [],
        "blockers": [],
        "attempts": 0,
        "task_class": "audit" if spec["id"] == "HR01" else (
            "research" if spec["scope"] == "adaptive" else (
                "release" if spec["scope"] == "release" else "implementation"
            )
        ),
        "next_action": None,
        "last_tested_tree": None,
        "last_source_fingerprint": None,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--force", action="store_true")
    args = parser.parse_args()
    if OUT.exists() and not args.force:
        raise SystemExit(f"{OUT.relative_to(ROOT)} already exists; use --force to replace it")
    tasks = [task_record(spec) for spec in TASKS]
    OUT.write_text(json.dumps(tasks, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"ok": True, "ledger": str(OUT.relative_to(ROOT)), "tasks": len(tasks)}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
