#!/usr/bin/env python3
"""Validate the HR2 40-task ledger and the 58-row SR crosswalk."""
from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "harness"))

import run as harness  # noqa: E402


def main() -> int:
    tasks = harness.load_hr2_tasks()
    errors, warnings = harness.hr2_validate(tasks, check_crosswalk=True)
    crosswalk_errors, summary = harness.sr_crosswalk_validate(tasks)
    payload = {
        "schema": "qrt-hr2-crosswalk-validation/1",
        "ok": not errors and not crosswalk_errors,
        "task_count": len(tasks),
        "task_counts": harness.hr2_counts(tasks),
        "dag_fingerprint": harness.hr2_dag_fingerprint(tasks),
        "sr_rows": summary.get("row_count", 0),
        "sr_counts": summary.get("counts", {}),
        "errors": errors + crosswalk_errors,
        "warnings": warnings,
        "crosswalk_sha256": hashlib.sha256(
            (ROOT / "harness" / "sr_crosswalk_hr2.json").read_bytes()
        ).hexdigest(),
    }
    output = ROOT / "artifacts" / "reports" / "hr2_crosswalk.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(payload, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps(payload, indent=2, sort_keys=True))
    return 0 if payload["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
