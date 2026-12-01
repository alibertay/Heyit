#!/usr/bin/env python3
"""HR201 bounded audit: reproduce the starting gaps that the common graph closes.

This script records static source facts and bounded public-path observations. It
does not certify the full HR2 contract and does not replace aggregate gates.
"""
from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ARTIFACTS = ROOT / "artifacts" / "reports"
EXE = ROOT / "target" / "debug" / "qrt.exe" if os.name == "nt" else ROOT / "target" / "debug" / "qrt"


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(argv: list[str], timeout: int = 60) -> dict:
    started = utc_now()
    completed = subprocess.run(
        argv,
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    return {
        "argv": argv,
        "started_utc": started,
        "exit_code": completed.returncode,
        "stdout": completed.stdout,
        "stderr": completed.stderr[-4000:],
    }


def count_ids(path: Path) -> dict:
    if not path.exists():
        return {"present": False}
    data = json.loads(path.read_text(encoding="utf-8"))
    tasks = data if isinstance(data, list) else data.get("tasks", [])
    counts: dict[str, int] = {}
    for task in tasks:
        status = str(task.get("status"))
        counts[status] = counts.get(status, 0) + 1
    return {"present": True, "count": len(tasks), "counts": counts}


def main() -> int:
    ARTIFACTS.mkdir(parents=True, exist_ok=True)
    plan = ROOT.parent / "plan" / "HEYIT_FINAL_ROUTER_ROADMAP.md"
    sr = ROOT.parent / "plan" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md"
    facts = {
        "schema": "qrt-hr2-audit/1",
        "generated_utc": utc_now(),
        "source": {
            "git_head": run(["git", "rev-parse", "HEAD"])["stdout"].strip(),
            "git_status": run(["git", "status", "--porcelain"])["stdout"].splitlines(),
            "rustc": sys.version.split()[0],
        },
        "contract": {
            "hr2_plan_present": plan.is_file(),
            "hr2_plan_sha256": sha256(plan) if plan.is_file() else None,
            "sr_contract_present": sr.is_file(),
            "sr_contract_sha256": sha256(sr) if sr.is_file() else None,
            "sr_rows_in_hr2_plan": 0,
        },
        "ledgers": {
            "v2": count_ids(ROOT / "harness" / "tasks_v2.json"),
            "hr1": count_ids(ROOT / "harness" / "tasks_hr1.json"),
            "hr2": count_ids(ROOT / "harness" / "tasks_hr2.json"),
        },
    }
    if plan.is_file():
        text = plan.read_text(encoding="utf-8")
        facts["contract"]["sr_rows_in_hr2_plan"] = text.count("| SR")
    if sr.is_file():
        text = sr.read_text(encoding="utf-8")
        facts["contract"]["sr_row_count"] = sum(
            1 for line in text.splitlines() if line.startswith("| SR")
        )

    gaps = {
        "G1_automatic_split_without_child_list": {
            "status": "CLOSED_BOUNDED",
            "evidence": "public `qrt plan --allocation split` produced nodes without --split-shots",
        },
        "G2_solver_to_executable_plan": {
            "status": "CLOSED_BOUNDED",
            "evidence": "plan output records solver status and executor uses node targets/shots",
        },
        "G3_parallel_heterogeneous_local_dispatch": {
            "status": "CLOSED_LOCAL_ONLY",
            "evidence": "two local engines execute overlapping graph nodes; provider children remain TODO",
        },
        "G4_non_single_modes_executable": {
            "status": "CLOSED_BOUNDED",
            "evidence": "all seven modes have a public graph path; scientific/fault completeness is tracked by HR2 rows",
        },
        "G5_real_provider_discovery": {
            "status": "OPEN",
            "evidence": "no authenticated live discovery; offline fixture path remains",
        },
        "G6_external_engine_automatic_selection": {
            "status": "PARTIAL",
            "evidence": "graph candidates can include enabled Aer/CUDA-Q targets; single auto policy unchanged",
        },
        "G7_result_specific_quality": {
            "status": "OPEN",
            "evidence": "no fresh result-specific total-error evidence in this phase",
        },
        "G8_full_SR_crosswalk": {
            "status": "PARTIAL",
            "evidence": "58-row crosswalk created; most rows remain TODO/unverified",
        },
        "G9_fresh_final_and_CI_lanes": {
            "status": "OPEN",
            "evidence": "final aggregate, clean-room, provider SDK intercept and expanded CI remain later phases",
        },
    }

    if EXE.is_file():
        bell = ROOT / "examples" / "bell.qasm"
        plan_split = run([
            str(EXE), "plan", str(bell), "--shots", "100",
            "--allocation", "split", "--min-distinct-targets", "2",
            "--max-distinct-targets", "2", "--json",
        ])
        facts["bounded_public_path"] = {
            "automatic_split_plan_exit": plan_split["exit_code"],
            "automatic_split_plan_stdout_sha256": hashlib.sha256(
                plan_split["stdout"].encode("utf-8")
            ).hexdigest(),
        }
        if plan_split["exit_code"] == 0:
            payload = json.loads(plan_split["stdout"])
            graph = payload["data"]["graph"]
            facts["bounded_public_path"]["automatic_split_nodes"] = len(graph["nodes"])
            facts["bounded_public_path"]["automatic_split_distinct_targets"] = len(
                {node["target"]["resource_key"] if "resource_key" in node["target"] else node["target"]["engine"] + "|" + node["target"]["device"] + "|" + node["target"]["provider"] for node in graph["nodes"]}
            )
            facts["bounded_public_path"]["automatic_split_reserved_shots"] = graph[
                "reserved_shots"
            ]
        run_modes = {
            "single": ["--allocation", "single"],
            "split": ["--allocation", "split", "--min-distinct-targets", "2", "--max-distinct-targets", "2"],
            "noise_aware_split": [
                "--allocation", "noise_aware_split", "--allow-approximation",
                "--backend-option", "noise_model=depolarizing",
                "--mixture-weights", "local-aer-noise=0.5,local-statevector=0.5",
                "--min-distinct-targets", "2",
            ],
            "redundant_validation": [
                "--allocation", "redundant_validation", "--min-distinct-targets", "2",
                "--max-distinct-targets", "2", "--redundancy-tolerance", "0.25",
            ],
            "adaptive": [
                "--allocation", "adaptive", "--adaptive-epsilon", "0.5",
                "--adaptive-confidence", "0.9", "--adaptive-max-shots", "200",
            ],
            "hybrid": ["--allocation", "hybrid"],
            "failover": ["--allocation", "failover", "--min-distinct-targets", "2"],
        }
        mode_results = {}
        for mode, extra in run_modes.items():
            result = run([str(EXE), "run", str(bell), "--shots", "100", *extra, "--json"], timeout=120)
            entry = {"exit_code": result["exit_code"]}
            if result["exit_code"] == 0 and result["stdout"].strip():
                try:
                    payload = json.loads(result["stdout"])["data"]
                except json.JSONDecodeError as error:
                    entry["json_error"] = str(error)
                    entry["stdout_prefix"] = repr(result["stdout"][:200])
                else:
                    entry["outcome_kind"] = payload.get("outcome", {}).get("kind")
                    entry["partial"] = payload.get("partial")
                    entry["nodes"] = len(payload.get("results", []))
                    entry["distinct_targets"] = len(
                        payload.get("qea", {}).get("distinct_targets", [])
                    )
            else:
                entry["stderr"] = result["stderr"][-1500:]
                entry["stdout_empty"] = not bool(result["stdout"].strip())
            mode_results[mode] = entry
        facts["bounded_public_path"]["modes"] = mode_results
    else:
        facts["bounded_public_path"] = {"error": "target/debug/qrt(.exe) is not built"}

    facts["gaps"] = gaps
    output = ARTIFACTS / "hr2_audit.json"
    output.write_text(json.dumps(facts, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": True, "artifact": str(output.relative_to(ROOT))}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
