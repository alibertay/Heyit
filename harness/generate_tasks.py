#!/usr/bin/env python3
"""Generate the canonical QRT task ledger from the roadmap task graph.

Stable IDs, dependencies, scopes and acceptance criteria mirror
docs/ROADMAP.md section 6. Run from the repository root:

    python harness/generate_tasks.py
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def cmd(*parts: str) -> list[str]:
    return list(parts)


CHECK_FILES = ["python", "harness/check_files.py"]


def checks_for(task_id: str) -> list[list[str]]:
    phase = task_id[0]
    mapping: dict[str, list[list[str]]] = {
        "H01": [cmd("cargo", "check", "-p", "qrt-core"), cmd(*CHECK_FILES, "H01")],
        "H02": [cmd("python", "-m", "unittest", "discover", "-s", "harness/tests")],
        "H03": [cmd(*CHECK_FILES, "H03")],
        "H04": [cmd(*CHECK_FILES, "H04")],
        "I01": [cmd("cargo", "test", "-p", "qrt-core", "circuit::tests")],
        "I02": [cmd("cargo", "test", "-p", "qrt-core", "hash::tests")],
        "I03": [cmd("cargo", "test", "-p", "qrt-core", "qasm::tests::parses_bell_and_measure_assignment"), cmd("cargo", "test", "-p", "qrt-core", "qasm::tests::unsupported_constructs_fail_with_spans")],
        "I04": [cmd("cargo", "test", "-p", "qrt-core", "qasm::tests::export_roundtrip_preserves_hash"), cmd("cargo", "test", "-p", "qrt-core", "circuit::tests::binding_rules")],
        "I05": [cmd("cargo", "test", "-p", "qrt-core", "result::tests")],
        "S01": [cmd("cargo", "test", "-p", "qrt-sim", "statevector::tests::bell_state_amplitudes"), cmd("cargo", "test", "-p", "qrt-sim", "statevector::tests::asymmetric_control_target")],
        "S02": [cmd("cargo", "test", "-p", "qrt-sim", "sampling::tests::bell_counts_only_correlated"), cmd("cargo", "test", "-p", "qrt-sim", "sampling::tests::zero_probability_outcomes_are_absent")],
        "S03": [cmd("cargo", "test", "-p", "qrt-sim", "statevector::tests::measurement_collapse_and_correlation"), cmd("cargo", "test", "-p", "qrt-sim", "sampling::tests::mid_circuit_circuit_uses_trajectory_path")],
        "S04": [cmd(*CHECK_FILES, "S04"), cmd("python", "tests/oracle/oracle.py", "--count", "100", "--seed", "20261128", "--cli", str(ROOT / "target" / "debug" / binary_name()))],
        "S05": [cmd("cargo", "test", "-p", "qrt-sim", "asm_kernel::tests::assembly_matches_scalar_reference_for_every_stride"), cmd("cargo", "test", "-p", "qrt-sim", "statevector::tests::optimized_and_reference_match")],
        "S06": [cmd("cargo", "test", "-p", "qrt-sim", "stabilizer::tests")],
        "S07": [cmd("cargo", "test", "-p", "qrt-sim", "statevector::tests::memory_budget_is_enforced_before_allocation"), cmd("cargo", "test", "-p", "qrt-engine", "executor::tests::memory_exhaustion_fails_closed")],
        "S08": [],
        "C01": [cmd("cargo", "test", "-p", "qrt-engine", "analyze::tests")],
        "C02": [cmd("cargo", "test", "-p", "qrt-engine", "compiler::tests")],
        "C03": [cmd("cargo", "test", "-p", "qrt-engine", "compiler::tests::line_lowering_preserves_count_distribution_and_adjacency"), cmd("cargo", "test", "-p", "qrt-engine", "compiler::tests::directional_lowering_emits_monotone_cx")],
        "C04": [cmd("cargo", "test", "-p", "qrt-engine", "capabilities::tests")],
        "B01": [cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::local_backends_conform"), cmd(*CHECK_FILES, "B01")],
        "B02": [cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::local_backends_conform")],
        "B03": [cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::lost_acknowledgement_stores_result_for_reconciliation"), cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::mock_conformance_is_explicitly_labelled")],
        "B04": [cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::registry_is_sorted_and_unique"), cmd("cargo", "test", "-p", "qrt-engine", "planner::tests::stale_capabilities_are_never_selected")],
        "P01": [cmd("cargo", "test", "-p", "qrt-engine", "planner::tests::hardware_mode_never_uses_a_simulator"), cmd("cargo", "test", "-p", "qrt-engine", "planner::tests::allowlist_is_a_hard_constraint")],
        "P02": [cmd("cargo", "test", "-p", "qrt-engine", "cost::tests")],
        "P03": [cmd("cargo", "test", "-p", "qrt-engine", "planner::tests")],
        "P04": [cmd("cargo", "test", "-p", "qrt-engine", "executor::tests")],
        "P05": [cmd(*CHECK_FILES, "P05")],
        "X01": [cmd("cargo", "test", "-p", "qrt-engine", "lifecycle::tests"), cmd("cargo", "test", "-p", "qrt-engine", "store::tests::result_commit_is_idempotent_and_fenced")],
        "X02": [cmd("cargo", "test", "-p", "qrt-engine", "store::tests")],
        "X03": [cmd("cargo", "test", "-p", "qrt-engine", "store::tests::reconciliation_path"), cmd("cargo", "test", "-p", "qrt-engine", "runtime::tests::lost_acknowledgement_is_reconciled_not_retried")],
        "X04": [cmd("cargo", "test", "-p", "qrt-engine", "runtime::tests::deadline_is_enforced_and_job_marked_timed_out"), cmd("cargo", "test", "-p", "qrt-engine", "executor::tests::shutdown_cancels_in_flight_work")],
        "X05": [cmd("python", "tests/e2e/test_cli.py")],
        "A01": [cmd("cargo", "test", "-p", "qrt-sim", "sampling::tests::exact_expectations_match_bell_signs"), cmd("cargo", "test", "-p", "qrt-sim", "sampling::tests::fixed_shot_interval_covers_exact_bell_values")],
        "A02": [cmd("cargo", "test", "-p", "qrt-sim", "estimator::tests")],
        "A03": [cmd("cargo", "test", "-p", "qrt-engine", "runtime::tests::adaptive_expectation_path_and_reservation")],
        "A04": [cmd("cargo", "test", "-p", "qrt-engine", "workflow::tests")],
        "A05": [cmd(*CHECK_FILES, "A05")],
        "A06": [],
        "G01": [cmd(*CHECK_FILES, "G01"), cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::optional_discovery_never_claims_unverified_capabilities")],
        "G02": [cmd(*CHECK_FILES, "G02")],
        "G03": [],
        "G04": [],
        "Q01": [cmd(*CHECK_FILES, "Q01"), cmd("python", "tests/provider_contract/contract_test.py")],
        "Q02": [],
        "Q03": [],
        "Q04": [cmd("cargo", "test", "-p", "qrt-engine", "backend::tests::mock_conformance_is_explicitly_labelled")],
        "Q05": [],
        "Q06": [],
        "Q07": [cmd(*CHECK_FILES, "Q07")],
        "D01": [cmd("python", "tests/sdk/test_sdk.py")],
        "D02": [cmd("python", "tests/e2e/test_http.py")],
        "D03": [cmd("python", "tests/e2e/test_workers.py")],
        "D04": [],
        "D05": [cmd(*CHECK_FILES, "D05")],
        "D06": [cmd(*CHECK_FILES, "D06")],
        "T01": [cmd("python", "tests/oracle/oracle.py", "--count", "1000", "--seed", "20261128", "--cli", str(ROOT / "target" / "debug" / binary_name()))],
        "T02": [cmd("python", "tests/security/security_suite.py")],
        "T03": [cmd("cargo", "run", "-q", "-p", "qrt-cli", "--", "benchmark", "--suite", "quick", "--output", "artifacts/benchmarks/raw/quick.json"), cmd(*CHECK_FILES, "T03")],
        "T04": [cmd(*CHECK_FILES, "T04")],
        "T05": [cmd("python", "scripts/package_release.py")],
        "T06": [cmd(*CHECK_FILES, "T06")],
    }
    return mapping.get(task_id, [])


def binary_name() -> str:
    return "qrt.exe" if sys.platform.startswith("win") else "qrt"


# id, title, deps, scope, acceptance
TASKS = [
    ("H01", "Inspect environment and create workspace", [], "mandatory-local",
     ["Doctor report records tested toolchain and resource facts", "CPU cargo check succeeds", "Original roadmap and owner files preserved"]),
    ("H02", "Engineering harness, ledger, profiles and resume", ["H01"], "mandatory-local",
     ["Harness self-tests cover invalid DAG, timeout, failing check and checkpoint integrity", "verify profiles fail closed", "resume emits exact next action"]),
    ("H03", "Semantic specs, architecture ADRs, license/security docs", ["H02"], "mandatory-local",
     ["docs/spec covers IR, bit order, results, planner, lifecycle and security", "ADRs record alternatives and reversal conditions", "Apache-2.0 proposed for new code only"]),
    ("H04", "Local CI, dependency inventory, lockfiles and reproducible build docs", ["H02"], "mandatory-local",
     ["Local CI mirror runs", "CPU build independent of CUDA/Python/provider credentials", "Advisory database availability documented"]),
    ("I01", "Typed circuit IR and validation", ["H03"], "mandatory-local",
     ["Invalid indices/arity/nonfinite angles fail", "Bit order tests", "Checked limits"]),
    ("I02", "Canonical serialization and stable hash", ["I01"], "mandatory-local",
     ["Roundtrip and golden hash", "Unknown major version rejected", "Malformed JSON rejected"]),
    ("I03", "OpenQASM 3 supported subset parser", ["I01"], "mandatory-local",
     ["Bell/GHZ/rotation examples parse", "Unsupported syntax reports line/column", "No arbitrary include loading"]),
    ("I04", "QASM exporter and parameter binding", ["I03", "I02"], "mandatory-local",
     ["IR<->QASM roundtrip preserves hash/semantics", "Missing/extra bindings defined", "Unsupported constructs fail explicitly"]),
    ("I05", "Typed result and observable contracts", ["I01"], "mandatory-local",
     ["Counts/Expectation/StateVector validation", "Provenance truthfulness rules", "Golden JSON shape tests"]),
    ("S01", "Reference state-vector kernel", ["I01"], "mandatory-local",
     ["Analytic gate matrices and asymmetric indices", "Bell/GHZ and normalization", "No full matrix allocation"]),
    ("S02", "Terminal sampling and deterministic RNG", ["S01", "I05"], "mandatory-local",
     ["Counts sum and zero-probability omission", "Fixed-version deterministic seed stream", "Pauli expectation checks"]),
    ("S03", "Mid-circuit measurement, reset and conditional control", ["S02"], "mandatory-local",
     ["Teleportation-style feed-forward semantics", "Reset tests", "Trajectory path tested"]),
    ("S04", "Independent Python NumPy oracle", ["S01", "H04"], "mandatory-local",
     ["Oracle does not reuse Rust kernel", "Deterministic corpus with pinned seed", "Mismatch thresholds published; Qiskit status reported separately"]),
    ("S05", "Optimized CPU kernel and assembly hot loop", ["S02", "S03", "S04"], "mandatory-local",
     ["Differential parity with reference for all strides", "Serial/parallel behaviour", "No unsafe beyond documented assembly boundary"]),
    ("S06", "Exact Clifford stabilizer backend", ["S01", "S04"], "mandatory-local",
     ["Seeded parity tests incl. phases", "100-qubit analytically verifiable GHZ", "Non-Clifford fail closed"]),
    ("S07", "Resource estimators, reservations and cancellation", ["S05", "S06"], "mandatory-local",
     ["Oversized qubit counts rejected before allocation", "Reservations never exceed budget", "Cancellation releases work"]),
    ("S08", "Noise/density simulator adapter", ["S05", "S06"], "extended",
     ["Explicit noise model and seed", "No calibrated-hardware claims", "Optional environment only"]),
    ("C01", "Circuit analysis", ["I02"], "mandatory-local",
     ["Exact gate/depth counts", "Clifford and dynamic classification", "Measurement/control statistics"]),
    ("C02", "Verified compiler passes", ["I02", "S04"], "mandatory-local",
     ["Inverse/no-op cancellation semantics preserved", "No unsafe transform across measurement/control", "Differential tests"]),
    ("C03", "Backend lowering and line routing", ["C02"], "mandatory-local",
     ["Nonadjacent CX routing", "Direction/layout remap", "Counts distribution preserved after lowering"]),
    ("C04", "Capability snapshot schema and expiry", ["I05", "C01"], "mandatory-local",
     ["Unknown fields rejected", "Stale snapshot invalidation", "No assumed zero prices or gate support"]),
    ("B01", "Backend trait and conformance", ["C04", "I05"], "mandatory-local",
     ["Conformance suite for local adapters", "Provider details isolated", "All failure states typed"]),
    ("B02", "Local state-vector and stabilizer adapters", ["B01", "S07"], "mandatory-local",
     ["Same circuits through both eligible backends", "Bit order/cancellation parity", "No external calls"]),
    ("B03", "Fault-injectable mock backend", ["B01"], "mandatory-local",
     ["Virtual queue/timeout/price/noise behaviour", "Lost acknowledgement path", "Explicit mock label"]),
    ("B04", "Backend registry and discovery", ["B02", "C04"], "mandatory-local",
     ["Local backends discoverable", "Unavailable GPU/QPU not eligible", "Secret-safe doctor output"]),
    ("P01", "Hard-constraint backend filter", ["C01", "B04"], "mandatory-local",
     ["Hardware never routes to simulator", "Missing cost fails closed", "No eligible backend typed error"]),
    ("P02", "Transparent heuristic cost model", ["P01"], "mandatory-local",
     ["Deterministic estimates with explicit units", "Unknown values stay unknown", "Calibration and holdout separation documented"]),
    ("P03", "Deterministic baseline planner", ["P02"], "mandatory-local",
     ["Candidate selection/rejection explained", "Stable plan hash", "Plan revalidation and TTL"]),
    ("P04", "Bounded queue and reservations", ["P03", "B02"], "mandatory-local",
     ["Concurrency stress no overcommit/deadlock", "Fair FIFO queue", "Cancel queued and running work"]),
    ("P05", "Uncertainty-aware planner experiment", ["P03"], "research",
     ["Reproducible replay experiment", "Holdout and failure analysis", "Promotion decision against section 8 thresholds"]),
    ("X01", "Typed job lifecycle and runtime API", ["P04", "B01"], "mandatory-local",
     ["Transition table incl. cancellation races", "Immutable events", "Invalid transitions rejected"]),
    ("X02", "Durable SQLite ledger and recovery", ["X01"], "mandatory-local",
     ["Kill/restart recovery tests", "Idempotent result commit", "No corrupted terminal results"]),
    ("X03", "Ambiguous submit and reconciliation", ["X02", "B03"], "mandatory-local",
     ["Lost acknowledgement never retried blindly", "Duplicate/stale attempt fenced", "Late costs visible"]),
    ("X04", "Timeout and cancellation propagation", ["X03"], "mandatory-local",
     ["Deterministic fake-clock tests", "Bounded worker time", "Reservation accounting correct"]),
    ("X05", "CLI, JSON contracts and exit codes", ["X04"], "mandatory-local",
     ["Bell run E2E", "Unsupported QASM and resource cap typed errors", "Plan performs no execution", "Job status and cancel"]),
    ("A01", "Pauli estimator and exact expectation", ["S02", "I05"], "mandatory-local",
     ["X/Y/Z eigenstates", "Bell XX/ZZ/YY signs", "Weighted sums and basis mapping"]),
    ("A02", "Adaptive confidence intervals and stopping", ["A01"], "mandatory-local",
     ["Mathematical derivation documented", "Coverage simulation and max-shots handling", "No naive repeated Wald intervals"]),
    ("A03", "Adaptive batch execution controller", ["A02", "X04"], "mandatory-local",
     ["Early stop when target proven", "Partial/unmet results labelled", "No budget overshoot under concurrency"]),
    ("A04", "Typed hybrid workflow DAG and VQE example", ["A03"], "mandatory-local",
     ["Cycles rejected", "Deterministic VQE compared to exact reference", "Typed host tasks only"]),
    ("A05", "Adaptive versus fixed-shot research", ["A03"], "research",
     ["Equal-quality comparison on held-out workloads", "Coverage and shots/cost/latency reported", "Negative results preserved"]),
    ("A06", "Online planner learning experiment", ["A04", "P05"], "research",
     ["Hard constraints always respected", "Cold start/bounded exploration/drift handling", "Disabled by default unless promoted"]),
    ("G01", "Safe CUDA/cuQuantum detection and design", ["B01", "S07"], "extended",
     ["CPU build unaffected", "Doctor handles missing SDK safely", "FFI isolation design documented"]),
    ("G02", "GPU state-vector adapter", ["G01", "S04"], "extended",
     ["Compiles only with SDK", "Bridge contract fixtures and CPU parity design", "Missing library returns unavailable"]),
    ("G03", "Actual local GPU verification", ["G02"], "live",
     ["Device/driver/SDK recorded", "F64/F32 timings separated", "Honest BLOCKED_EXTERNAL when unavailable"]),
    ("G04", "Tensor-network/MPS adapter experiment", ["B01", "S04"], "extended",
     ["Exact small-circuit parity", "Approximation opt-in and metadata", "Experimental deferral allowed"]),
    ("Q01", "Provider bridge protocol and contracts", ["B01", "X03"], "extended",
     ["Offline contract tests", "Credential references only", "Sanitized fixtures"]),
    ("Q02", "IBM Quantum adapter", ["Q01", "C03"], "extended",
     ["Lowering and sampler/status mapping", "Mocked SDK contract tests", "No fictitious job ids"]),
    ("Q03", "Amazon Braket adapter", ["Q01", "C03"], "extended",
     ["Device/task/shots/result mapping", "No bucket/account creation", "Unknown charge fails closed"]),
    ("Q04", "Provider-independent conformance and cost policy", ["Q02", "Q03"], "extended",
     ["Capability diff and rejection reasons", "Semantics remain distinct", "Adapter failure does not poison local mode"]),
    ("Q05", "Actual IBM QPU certification", ["Q02", "Q04"], "live",
     ["Only with explicit authorization and spending cap", "Real sanitized receipts", "Else BLOCKED_EXTERNAL"]),
    ("Q06", "Actual Braket QPU certification", ["Q03", "Q04"], "live",
     ["Same live gates as IBM", "No fabricated data", "Else BLOCKED_EXTERNAL"]),
    ("Q07", "Noise-aware routing proxy research", ["Q04"], "research",
     ["Compare proxy to available truth", "Calibration age and uncertainty reported", "No generic fidelity promise"]),
    ("D01", "PyO3/maturin Python SDK", ["X05", "A03"], "mandatory-local",
     ["Wheel builds/installs in isolated environment", "Bell/expectation/invalid policy tests", "GIL released around native execution"]),
    ("D02", "Local HTTP service", ["X04", "A04"], "mandatory-local",
     ["Loopback integration tests", "Versioned endpoints and request limits", "Unauthenticated non-loopback binding denied"]),
    ("D03", "Local multi-worker orchestration", ["D02", "P04"], "mandatory-local",
     ["Worker crash/restart recovery", "Stale attempt fencing", "Two-worker local demonstration"]),
    ("D04", "Remote classical worker mode", ["D03"], "extended",
     ["TLS/auth design and failure model", "Reject unauthorized workers", "Remain disabled if security incomplete"]),
    ("D05", "Examples and tutorials", ["D01", "D02", "A04"], "mandatory-local",
     ["Bell/GHZ/VQE/planner/budget/cancellation examples execute", "Clean install instructions", "Verified actual outputs"]),
    ("D06", "QIR ingestion feasibility", ["I04"], "research",
     ["Spec and feasibility documented", "Only explicit subset or deferral", "No full QIR claim"]),
    ("T01", "Full oracle, property and fuzz corpus", ["S05", "S06", "C02"], "mandatory-local",
     ["Thresholds from section 7", "Failures minimized and recorded", "No unresolved semantic mismatch"]),
    ("T02", "Fault injection and security suite", ["X04", "D03"], "mandatory-local",
     ["Safety invariants hold", "Adversarial inputs bounded", "No unmitigated critical/high issue"]),
    ("T03", "Benchmark harness and reproducible reports", ["P03", "A03", "T01"], "mandatory-local",
     ["Actual measurements with raw data", "Negative results preserved", "No requirement to beat Qiskit"]),
    ("T04", "Research synthesis and promotion decision", ["T03", "A05", "A06"], "research",
     ["Plots/tables, uncertainty, hashes and limitations", "Baseline retained if no supported win", "Next falsifiable experiment"]),
    ("T05", "Release packaging and clean-room install", ["D05", "T01", "T02", "T03", "H04"], "mandatory-local",
     ["Fresh package build and smoke test", "Checksums and SBOM/inventory", "No public release"]),
    ("T06", "Independent final review and certification", ["T05"], "mandatory-local",
     ["Final-tree evidence", "All mandatory gates PASS or honestly blocked", "Final status exact, no denominator inflation"]),
]


def main() -> None:
    tasks = []
    for task_id, title, deps, scope, acceptance in TASKS:
        checks = checks_for(task_id) if task_id not in {"S08", "A06", "G03", "G04", "Q02", "Q03", "Q05", "Q06", "D04"} else []
        tasks.append({
            "id": task_id,
            "title": title,
            "depends_on": deps,
            "scope": scope,
            "status": "TODO",
            "acceptance": acceptance,
            "checks": checks,
            "attempts": 0,
            "evidence": [],
            "blockers": [],
            "last_commit": None,
            "next_action": None,
        })
    path = ROOT / "harness" / "tasks.json"
    path.write_text(json.dumps(tasks, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {len(tasks)} tasks to {path}")


if __name__ == "__main__":
    main()
