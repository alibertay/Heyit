#!/usr/bin/env python3
"""HR30 final certification gate.

Validates both authoritative ledgers and the curated final evidence set, then
writes the terminal status. It does not run live providers, publish, tag, or
claim remote CI status.
"""
from __future__ import annotations

import json
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr30_final.json"


def load(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def main() -> int:
    problems = []
    hr = load(ROOT / "harness" / "tasks_hr1.json")
    v2 = load(ROOT / "harness" / "tasks_v2.json")
    hr_rows = {row["id"]: row for row in hr}
    v2_rows = {row["id"]: row for row in v2}
    for number in range(1, 30):
        task_id = f"HR{number:02d}"
        row = hr_rows.get(task_id)
        if row is None:
            problems.append(f"missing {task_id}")
        elif row.get("status") != "DONE":
            problems.append(f"{task_id} is {row.get('status')}")
    mandatory = [row for row in v2 if row.get("scope") == "mandatory"]
    for row in mandatory:
        if row.get("status") != "DONE":
            problems.append(f"v2 {row['id']} is {row.get('status')}")
    for task_id in ("Q19", "Q20"):
        row = v2_rows.get(task_id)
        if row is None or row.get("status") != "LIVE_EXEMPT":
            problems.append(f"{task_id} is not LIVE_EXEMPT")
        elif "NOT_RUN_NO_AUTHORIZATION" not in row.get("blockers", []):
            problems.append(f"{task_id} lacks NOT_RUN_NO_AUTHORIZATION")
    required = [
        "hr26_product.json",
        "hr27_final.json",
        "hr28_audit.json",
        "hr28_public_scan.json",
        "hr29_review.json",
        "e06_release.json",
    ]
    for name in required:
        if not (REPORTS / name).is_file():
            problems.append(f"missing evidence {name}")
    hr27 = load(REPORTS / "hr27_final.json") if (REPORTS / "hr27_final.json").exists() else {}
    if hr27.get("status") != "PASS":
        problems.append("HR27 final gate is not PASS")
    if not hr27.get("timeboxed_baseline_reuse"):
        problems.append("HR27 timeboxing is not explicitly recorded")
    try:
        commit = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True, stderr=subprocess.DEVNULL
        ).strip()
        dirty = bool(
            subprocess.check_output(
                ["git", "status", "--porcelain"], cwd=ROOT, text=True, stderr=subprocess.DEVNULL
            ).strip()
        )
    except Exception:  # noqa: BLE001
        commit = None
        dirty = None
    status = "HEYIT_ROUTER_READY_PROVIDER_OFFLINE" if not problems else "HEYIT_INCOMPLETE_FAILED"
    evidence = {
        "schema": "qrt-hr30-final/1",
        "status": status,
        "problems": problems,
        "source_commit": commit,
        "git_dirty": dirty,
        "hr_tasks": {
            "total": len(hr),
            "done": sum(1 for row in hr if row.get("status") == "DONE"),
            "todo_or_failed": [row["id"] for row in hr if row.get("status") != "DONE"],
        },
        "v2_tasks": {
            "mandatory_total": len(mandatory),
            "mandatory_done": sum(1 for row in mandatory if row.get("status") == "DONE"),
            "live_exempt": ["Q19", "Q20"],
            "not_done": [row["id"] for row in mandatory if row.get("status") != "DONE"],
        },
        "live_exemptions": {
            "IBM": "NOT_RUN_NO_AUTHORIZATION",
            "Braket": "NOT_RUN_NO_AUTHORIZATION",
            "counted_as_pass": False,
        },
        "certification_scope": {
            "local_engineering": True,
            "physical_wan": False,
            "live_qpu": False,
            "public_release": False,
            "remote_ci_claimed": False,
        },
        "timeboxing": {
            "hr27_full_e05_rerun": False,
            "hr27_component_evidence_revalidated": True,
            "hr29_full_repackaging_rerun": False,
            "hr29_existing_e06_clean_room_reused": True,
            "owner_directed": True,
        },
        "limitations": [
            "Single physical Windows host; no physical multi-host WAN certification.",
            "IBM/Braket live QPU execution is exempt and user-run.",
            "HR27 reuses prior full E05 PASS evidence plus current component evidence; full benchmark rerun is deferred by owner time-boxing.",
            "HR29 reuses existing E06 clean-room packaging evidence; a full packaging rerun is required before public distribution.",
            "CUDA-Q was exercised locally in WSL2 on qpp-cpu and nvidia targets; not a hardware-QPU claim.",
            "Adaptive online promotion is INCONCLUSIVE; deterministic BALANCED/SINGLE remains default.",
            "Windows MSVC sanitizer/Miri/libFuzzer support is unavailable and disclosed.",
        ],
        "missing_inherited_contract": "QRT_SMART_ROUTING_AGENT_ROADMAP.md absent; SR gates unverified",
        "network_used_for_live_provider": False,
        "credentials_read": False,
        "published": False,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(json.dumps({"ok": not problems, "status": status, "problems": problems}, indent=2))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
