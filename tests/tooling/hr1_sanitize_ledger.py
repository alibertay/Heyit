#!/usr/bin/env python3
"""Sanitize newly added v2 evidence command strings without touching old rows.

Only E01-E04 evidence commands are rewritten. Existing historical ledger rows
retain their original text; run logs remain raw under artifacts/runs.
"""
from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("qrt_harness_sanitize", ROOT / "harness" / "run.py")
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)
TARGETS = {"E01", "E02", "E03", "E04"}


def main() -> int:
    tasks = harness.load_tasks()
    changed = 0
    for task in tasks:
        if task.get("id") not in TARGETS:
            continue
        for entry in task.get("evidence", []):
            command = str(entry.get("command", ""))
            sanitized = harness.sanitize_text(command)
            if sanitized != command:
                entry["command"] = sanitized
                changed += 1
    if changed:
        harness.atomic_write_json(harness.TASKS_PATH, tasks)
    print(json.dumps({
        "ok": True,
        "changed_entries": changed,
        "targets": sorted(TARGETS),
        "ledger_sha256": harness.sha256_file(harness.TASKS_PATH),
    }, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
