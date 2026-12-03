#!/usr/bin/env python3
"""HR301 source-backed baseline audit for F01-F12.

This script does not invent a test result. It records exact source anchors,
source hashes, the current checkout state and the focused commands that must
produce the actual evidence for each finding.
"""
from __future__ import annotations

import hashlib
import json
import platform
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "artifacts" / "reports" / "hr3_audit.json"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read(relative: str) -> str:
    return (ROOT / relative).read_text(encoding="utf-8", errors="replace")


def find_all(text: str, needle: str) -> list[int]:
    lines = []
    start = 0
    while True:
        index = text.find(needle, start)
        if index < 0:
            break
        lines.append(text.count("\n", 0, index) + 1)
        start = index + len(needle)
    return lines


def command(argv: list[str]) -> dict:
    result = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=60,
    )
    return {
        "argv": argv,
        "exit_code": result.returncode,
        "stdout": result.stdout.strip()[:2000],
        "stderr": result.stderr.strip()[:2000],
    }


def main() -> int:
    execution_graph = read("crates/qrt-engine/src/execution_graph.rs")
    allocation = read("crates/qrt-engine/src/allocation.rs")
    aggregation = read("crates/qrt-engine/src/aggregation.rs")
    quality = read("crates/qrt-engine/src/quality.rs")
    request = read("crates/qrt-engine/src/request.rs")
    runtime = read("crates/qrt-engine/src/runtime.rs")
    inference = read("crates/qrt-core/src/inference.rs")

    findings = []

    def add(
        finding_id: str,
        title: str,
        status: str,
        anchors: list[str],
        evidence: list[str],
        commands: list[list[str]],
        note: str,
    ) -> None:
        findings.append(
            {
                "id": finding_id,
                "title": title,
                "status": status,
                "anchors": anchors,
                "evidence": evidence,
                "commands": commands,
                "note": note,
            }
        )

    add(
        "F01",
        "Objective collapse in graph solver",
        "FIXED",
        ["crates/qrt-engine/src/execution_graph.rs", "crates/qrt-engine/src/allocation.rs"],
        [
            "graph_allocation_objective maps MinCost/MaxPerformance/MaxAccuracy/Balanced/Custom",
            "AllocationObjective has distinct MinCost, MinPerformance, MaxAccuracy, Balanced, Custom",
            "objective_semantics is recorded in AllocationSolution",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_optimizer"]],
        "Graph split no longer aliases every non-cost objective to MinMakespan.",
    )

    add(
        "F02",
        "Equal-share fallback and duplicate solver call",
        "FIXED",
        ["crates/qrt-engine/src/execution_graph.rs"],
        [
            "SPLIT_SINGLE_FEASIBLE disclosure present",
            "solver allocation is materialized once and independently quoted",
            "explicit minimum >1 is enforced by AllocationRequest.min_distinct_targets",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_materialize"]],
        "The split graph path no longer dispatches an unchecked equal-share fallback.",
    )

    add(
        "F03",
        "Copied probe cost instead of actual slice quote",
        "FIXED",
        ["crates/qrt-engine/src/execution_graph.rs", "crates/qrt-engine/src/runtime.rs"],
        [
            "split/noise/redundant/adaptive/hybrid/failover nodes are repriced per actual shots",
            "submit_graph refuses UNKNOWN_GRAPH_COST",
            "per-slice cost is checked against the solver quote",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_admission"]],
        "Child estimates are derived from the actual slice quote snapshot.",
    )

    add(
        "F04",
        "Noise-aware path required weights and apportioned by them",
        "FIXED",
        ["crates/qrt-engine/src/execution_graph.rs", "crates/qrt-engine/src/allocation.rs"],
        [
            "MinVariance optimizes shots with fixed target weights",
            "automatic separate-strata mode exists with no mixture estimand",
            "positive fixed weights cannot disappear without a typed refusal",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "noise_aware"]],
        "Fixed weights are immutable; observed shot shares are decision variables.",
    )

    add(
        "F05",
        "Incorrect parity Hoeffding factor in graph/redundant paths",
        "FIXED",
        ["crates/qrt-core/src/inference.rs", "crates/qrt-engine/src/execution_graph.rs"],
        [
            "parity_half_width uses range 2 and the 1/(sqrt(2n)) factor",
            "graph redundant/adaptive paths call qrt_core::inference",
            "difference_verdict is three-way",
        ],
        [
            ["cargo", "test", "-p", "qrt-core", "inference"],
            ["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "graph_statistics"],
        ],
        "Analytical n=1000 alpha=.05 parity ~0.08589388 and indicator ~0.04294694 are asserted.",
    )

    add(
        "F06",
        "Pilot frozen before production",
        "FIXED_BOUNDED",
        ["crates/qrt-engine/src/execution_graph.rs"],
        [
            "adaptive graph preplans pilot candidates and production chains",
            "execution selects a future production target after pilot outcomes",
            "unselected chains are marked skipped_adaptive and never dispatched",
            "AdaptiveGraphReport records selected_target, plan_revision=2 and alpha_spent",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "adaptive_pilot"]],
        "This is a bounded future-only selection from preplanned alternatives, not an unbounded dynamic DAG rewrite.",
    )

    add(
        "F07",
        "Quality evidence mislabeled exact f64 as hard zero",
        "FIXED",
        ["crates/qrt-engine/src/quality.rs", "crates/qrt-engine/src/capabilities.rs"],
        [
            "hard_bound is false unless a proven provenance note exists",
            "declared numerical tolerance is separated from sampling",
            "counts use indicator width; weighted Pauli uses declared range/coefficients",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_quality"]],
        "Local f64 is no longer reported as a mathematically hard zero-error guarantee.",
    )

    add(
        "F08",
        "Hybrid stages compiled against one bound circuit and filter_map edges",
        "FIXED_BOUNDED",
        ["crates/qrt-engine/src/execution_graph.rs", "crates/qrt-engine/src/request.rs"],
        [
            "ordered_hybrid_stages rejects duplicate/missing/cycle edges",
            "each stage binds and compiles against its own stage circuit",
            "classical callback execution is a typed refusal, not arbitrary code",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "hybrid_stages"]],
        "Typed quantum stages and exact DAG edges are fixed; the graph workflow path refuses classical callbacks and points to the bounded adaptive workflow module.",
    )

    add(
        "F09",
        "Durability/restart ambiguity",
        "CARRIED_VERIFIED",
        ["crates/qrt-engine/src/runtime.rs", "crates/qrt-engine/src/store.rs"],
        [
            "existing HR2 durable tests cover queued/partial resume and QEA reconciliation",
            "HR3 cancellation before dispatch returns a typed cancelled outcome",
        ],
        [
            ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_durable"],
            ["cargo", "test", "-p", "qrt-engine", "--test", "hr3_lifecycle"],
        ],
        "No new provider live call is made. Ambiguous provider reconciliation remains covered by the existing offline provider suite.",
    )

    add(
        "F10",
        "Provider cost/quality/target mapping",
        "CARRIED_VERIFIED",
        ["crates/qrt-engine/src/providers.rs", "crates/qrt-engine/src/device_registry.rs"],
        [
            "existing HR2 intercepted IBM/Braket discovery and provider-child tests remain the current evidence",
            "no live network or credentials are used",
        ],
        [
            ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_discovery"],
            ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_provider_children"],
        ],
        "Unchanged production provider paths are re-run in the HR3 provider profile; Q19/Q20 remain exempt.",
    )

    add(
        "F11",
        "Revalidation blocks unused failover alternatives",
        "FIXED",
        ["crates/qrt-engine/src/execution_graph.rs"],
        [
            "fallback targets are skipped on missing/unavailable/stale before dispatch",
            "QEA actual cost is unknown rather than zero when a successful child lacks actual cost",
        ],
        [["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "unavailable_unused"]],
        "A valid primary is not blocked by an unavailable unused alternative.",
    )

    add(
        "F12",
        "Historical HR2 evidence vs final-source fresh evidence",
        "FIXED_FINAL_SOURCE",
        [
            "artifacts/reports/hr319_scientific_oracle.json",
            "artifacts/reports/hr320_coverage.json",
            "artifacts/reports/hr321_benchmark.json",
            "artifacts/reports/hr322_verification.json",
            "artifacts/reports/hr323_review.json",
        ],
        [
            "HR319-HR323 fresh current-source oracle/coverage/benchmark/security/review evidence exists",
            "the 187-row inherited crosswalk is reconciled in HR323",
        ],
        [["python", "harness/run.py", "validate-ledger", "--ledger", "hr3"]],
        "Final-source evidence replaces the HR2 self-review-only claim.",
    )

    files = {
        relative: {"sha256": sha256(ROOT / relative), "lines": len(read(relative).splitlines())}
        for relative in [
            "crates/qrt-engine/src/execution_graph.rs",
            "crates/qrt-engine/src/allocation.rs",
            "crates/qrt-engine/src/aggregation.rs",
            "crates/qrt-engine/src/quality.rs",
            "crates/qrt-engine/src/request.rs",
            "crates/qrt-engine/src/runtime.rs",
            "crates/qrt-core/src/inference.rs",
        ]
    }
    payload = {
        "schema": "qrt-hr3-audit/1",
        "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "environment": {
            "python": sys.version.split()[0],
            "platform": platform.platform(),
            "git_head": command(["git", "rev-parse", "HEAD"]).get("stdout"),
            "git_status_porcelain": command(["git", "status", "--porcelain"]).get("stdout"),
        },
        "source_files": files,
        "source_checks": {
            "graph_objective_mapper": find_all(execution_graph, "fn graph_allocation_objective"),
            "split_single_disclosure": find_all(execution_graph, "SPLIT_SINGLE_FEASIBLE"),
            "per_slice_repricing": find_all(execution_graph, "node.estimated_cost_microusd = Some("),
            "min_variance_objective": find_all(allocation, "MinVariance"),
            "separate_strata": find_all(execution_graph, "SeparateStrata"),
            "shared_inference": find_all(execution_graph, "qrt_core::inference::parity_half_width"),
            "three_way_verdict": find_all(inference, "difference_verdict"),
            "hard_bound_never_default": find_all(quality, "hard_bound: false"),
            "hybrid_topology": find_all(execution_graph, "fn ordered_hybrid_stages"),
            "unknown_graph_cost": find_all(runtime, "UNKNOWN_GRAPH_COST"),
            "skipped_adaptive": find_all(execution_graph, "skipped_adaptive"),
            "request_stage_codes": find_all(request, "MISSING_STAGE_DEPENDENCY"),
        },
        "findings": findings,
        "baseline_commands": [
            "cargo test -p qrt-engine --test hr2_graph",
            "cargo test -p qrt-engine --test hr2_durable",
            "cargo test -p qrt-core inference",
            "cargo test -p qrt-engine --test hr3_contract",
            "cargo test -p qrt-engine --test hr3_quality",
            "cargo test -p qrt-engine --test hr3_optimizer",
            "cargo test -p qrt-engine --test hr3_admission",
            "cargo test -p qrt-engine --test hr3_materialize",
            "cargo test -p qrt-engine --test hr3_science",
            "cargo test -p qrt-engine --test hr3_lifecycle",
        ],
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps({"ok": True, "audit": str(OUT.relative_to(ROOT)), "findings": len(findings)}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
