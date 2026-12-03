#!/usr/bin/env python3
"""Generate the HR3 ledger, checks map and inherited 187-row crosswalk."""
from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HARNESS = ROOT / "harness"

ROWS = [
    ("HR301", "Baseline audit and counterexample reproduction", [], "contract",
     "Confirm F01-F12 with source anchors and current baseline commands.",
     [[["python", "tests/hr3/hr3_audit.py"]]], []),
    ("HR302", "HR3 harness and evidence governance", ["HR301"], "contract",
     "Create 24 rows, seven profiles and a 187-row inherited crosswalk with fraud-refusal self-tests.",
     [[["python", "harness/tests_hr3/test_harness_hr3.py"],
       ["python", "tests/hr3/validate_inherited_crosswalk.py"]]], []),
    ("HR303", "Common graph invariants and public compatibility contract", ["HR302"], "contract",
     "Versioned graph contract, canonical hash, migration and typed refusal matrix.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_contract"]]], []),
    ("HR304", "Result-specific quality and scientific evidence", ["HR303"], "science",
     "Separate numerical, sampling, approximation and bias; weighted Pauli ranges; no fake hard bound.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_quality"]]], []),
    ("HR305", "Candidate admission and per-slice resource/price", ["HR303", "HR304"], "planner",
     "Per-slice compile/quote, minima/granularity/capacity, unknown cost refusal and alias identity.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_admission"]]], []),
    ("HR306", "Full multi-objective optimizer with hard cardinality", ["HR305"], "planner",
     "Five objective semantics, >=300 small oracle cases, cardinality, best-single and bounded large.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_optimizer"]]], []),
    ("HR307", "Materialize exact optimizer output into the graph", ["HR306"], "planner",
     "One verified solver output, no equal fallback, per-slice repricing, deterministic plan and receipts.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_materialize"]]], []),
    ("HR308", "Genuine NOISE_AWARE_SPLIT estimand preservation", ["HR304", "HR306", "HR307"], "science",
     "Fixed weights immutable, optimized shots, automatic separate strata, no renormalization.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "noise_aware"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "automatic_separate_strata"]]], []),
    ("HR309", "Unified bounded inference library and graph stopping", ["HR304"], "science",
     "Parity/indicator Hoeffding, weighted Pauli, alpha spending, simultaneous tests and actual graph path.",
     [[["cargo", "test", "-p", "qrt-core", "inference"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "graph_statistics"]]], []),
    ("HR310", "REDUNDANT_VALIDATION three-way scientific decision", ["HR307", "HR309"], "science",
     "AGREE/DISAGREE/INCONCLUSIVE from simultaneous difference intervals; noisy counterexample.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "redundant"]]], []),
    ("HR311", "Actual pilot-driven adaptive revision", ["HR307", "HR308", "HR309"], "science",
     "Pilot outcomes change future target; unselected alternatives never dispatch; alpha-spending stop.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "adaptive_pilot"]]], []),
    ("HR312", "HYBRID typed DAG classical/quantum stages", ["HR303", "HR307", "HR311"], "science",
     "Cycle/missing edge rejection, per-stage binding/compile/target, checkpoint and typed classical refusal.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "hybrid_"]]], []),
    ("HR313", "FAILOVER and SINGLE semantic completeness", ["HR307", "HR308", "HR310", "HR312"], "science",
     "Safe alternate, unused unavailable alternative, no simulator fallback, cancellation and QEA.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_science", "unavailable_unused"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_graph", "failover"]]], []),
    ("HR314", "Atomic graph admission and aggregate resource limits", ["HR305", "HR307", "HR313"], "lifecycle",
     "Durable parent/children, unknown cost refusal, concurrent cap and ledger reconciliation.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr3_lifecycle"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_durable", "atomic_aggregate"]]], []),
    ("HR315", "Durable child scheduling, bounded parallelism and fencing", ["HR314"], "lifecycle",
     "Planned child attempt before dispatch, no duplicate resume, bounded parallel local execution.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr2_parallel"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_durable", "queued_and_partially"]]], []),
    ("HR316", "Provider lifecycle and device discovery end-to-end", ["HR308", "HR314", "HR315"], "providers",
     "Intercepted pinned IBM/Braket discovery and provider children, no live call or credential.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr2_discovery"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_provider_children", "ibm_and_braket"]]], []),
    ("HR317", "Restart, ambiguity, cancellation and safe graph revisions", ["HR311", "HR313", "HR315", "HR316"], "lifecycle",
     "Durable resume/cancel/restart paths, no duplicate completed child and preserved QEA.",
     [[["cargo", "test", "-p", "qrt-engine", "--test", "hr2_durable", "queued_and_partially"],
       ["cargo", "test", "-p", "qrt-engine", "--test", "hr3_lifecycle"]]], []),
    ("HR318", "Public lifecycle parity, QEA and model safety", ["HR312", "HR313", "HR317"], "public",
     "All-mode public surfaces, durable cancel/replay/QEA, learning opt-in and privacy.",
     [[["python", "tests/hr2/test_public_surfaces.py", "--surface", "all"],
       ["python", "tests/hr3/test_public_lifecycle.py"]]], []),
    ("HR319", "Independent integrated scientific oracle", ["HR308", "HR309", "HR310", "HR311", "HR312", "HR318"], "science",
     "Full inherited oracle, native/GPU/Aer/CUDA-Q parity and graph counterexamples.", [], []),
    ("HR320", "Statistical coverage on actual graph estimators", ["HR319"], "science",
     "Preregistered coverage families through actual graph paths.", [], []),
    ("HR321", "Fair final performance and routing evaluation", ["HR318", "HR319", "HR320"], "release",
     "Fresh E05/HR1/HR2 benchmark and integrated planner benchmark.", [], []),
    ("HR322", "Fault, dependency and clean-room verification", ["HR316", "HR317", "HR318", "HR321"], "release",
     "Security/fuzz/advisory/native audit, clean-room build and wheel.", [], []),
    ("HR323", "Independent-pass adversarial review and inherited reconciliation", ["HR319", "HR320", "HR321", "HR322"], "release",
     "Review final code and 187 inherited rows; repair contradicted evidence.", [], []),
    ("HR324", "Fresh final certification and precise live handoff", ["HR323"], "release",
     "Final source fingerprint, 24/24 HR3 and 187/187 inherited, exact Q19/Q20 exemption.", [], []),
]

SCOPES = {"contract", "planner", "science", "lifecycle", "providers", "public", "release"}

tasks = []
for task_id, title, deps, scope, acceptance, checks, mapped in ROWS:
    tasks.append({
        "id": task_id,
        "title": title,
        "depends_on": deps,
        "scope": scope,
        "source_refs": ["plan/HEYIT_PRE_LIVE_COMPLETION_ROADMAP.md#3"],
        "mapped_legacy_ids": mapped or [task_id],
        "implementation_files": [],
        "acceptance": [acceptance],
        "checks": checks[0] if checks else [],
        "status": "TODO",
        "evidence": [],
        "blockers": [],
        "attempts": 0,
        "next_action": None,
        "notes": "",
    })

checks_map = {task["id"]: task["checks"] for task in tasks if task["checks"]}
HARNESS.joinpath("tasks_hr3.json").write_text(json.dumps(tasks, indent=2) + "\n", encoding="utf-8")
HARNESS.joinpath("hr3_checks.json").write_text(json.dumps(checks_map, indent=2, sort_keys=True) + "\n", encoding="utf-8")

# 40 HR2 + 58 SR + 30 HR1 + 59 v2 = 187 inherited rows.
def load(name):
    return json.loads((HARNESS / name).read_text(encoding="utf-8"))

hr2 = load("tasks_hr2.json")
sr = load("sr_crosswalk_hr2.json")["rows"]
hr1 = load("tasks_hr1.json")
v2 = load("tasks_v2.json")

affected_files = (
    "execution_graph", "allocation", "quality", "aggregation", "capabilities",
    "runtime", "store", "request", "adaptive", "workflow", "providers",
)
rows = []
for task in hr2:
    status = "LIVE_EXEMPT" if task["id"] in {"Q19", "Q20"} else "HISTORICAL_DONE"
    affected = any(any(token in str(path) for token in affected_files) for path in task.get("implementation_files", []))
    rows.append({
        "id": f"INH-HR2-{task['id']}",
        "source_ledger": "hr2",
        "source_id": task["id"],
        "title": task.get("title"),
        "status": status,
        "exempt_reason": "NOT_RUN_NO_AUTHORIZATION" if status == "LIVE_EXEMPT" else None,
        "revalidation_required": affected,
        "evidence": task.get("evidence", []),
    })
for row in sr:
    rows.append({
        "id": f"INH-SR-{row['id']}",
        "source_ledger": "sr",
        "source_id": row["id"],
        "title": row.get("title"),
        "status": "HISTORICAL_DONE",
        "exempt_reason": None,
        "revalidation_required": True,
        "evidence": row.get("evidence", []),
    })
for task in hr1:
    rows.append({
        "id": f"INH-HR1-{task['id']}",
        "source_ledger": "hr1",
        "source_id": task["id"],
        "title": task.get("title"),
        "status": "HISTORICAL_DONE",
        "exempt_reason": None,
        "revalidation_required": False,
        "evidence": task.get("evidence", []),
    })
for task in v2:
    status = "LIVE_EXEMPT" if task["id"] in {"Q19", "Q20"} else "HISTORICAL_DONE"
    rows.append({
        "id": f"INH-V2-{task['id']}",
        "source_ledger": "v2",
        "source_id": task["id"],
        "title": task.get("title"),
        "status": status,
        "exempt_reason": "NOT_RUN_NO_AUTHORIZATION" if status == "LIVE_EXEMPT" else None,
        "revalidation_required": False,
        "evidence": task.get("evidence", []),
    })

for row in rows:
    row.setdefault("mandatory", row["status"] != "LIVE_EXEMPT")

payload = {
    "schema": "qrt-inherited-crosswalk-hr3/1",
    "row_count": len(rows),
    "mandatory_row_count": sum(1 for row in rows if row["mandatory"]),
    "live_exempt_count": sum(1 for row in rows if not row["mandatory"]),
    "source_counts": {"hr2": len(hr2), "sr": len(sr), "hr1": len(hr1), "v2": len(v2)},
    "rows": rows,
}
HARNESS.joinpath("inherited_crosswalk_hr3.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
print(json.dumps({"tasks": len(tasks), "rows": len(rows), "source_counts": payload["source_counts"]}, indent=2))
