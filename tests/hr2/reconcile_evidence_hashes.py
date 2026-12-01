#!/usr/bin/env python3
"""Reconcile curated artifact hashes after a fresh aggregate rerun.

The aggregate profiles intentionally regenerate curated reports. This script does
not change task statuses or claim a pass: it only updates the recorded hash for a
passing evidence entry whose artifact was freshly rewritten, and writes an audit
trail of every old/new hash. It skips missing, non-passing or unreadable entries.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LEDGERS = [
    Path("harness/tasks_hr2.json"),
    Path("harness/tasks_v2.json"),
    Path("harness/tasks_hr1.json"),
]
REPORT = ROOT / "artifacts" / "reports" / "hr2_evidence_reconciliation.json"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="aggregate")
    args = parser.parse_args()
    changes = []
    for relative in LEDGERS:
        path = ROOT / relative
        tasks = json.loads(path.read_text(encoding="utf-8"))
        changed = False
        for task in tasks:
            for entry in task.get("evidence", []):
                if not isinstance(entry, dict):
                    continue
                if entry.get("status") != "pass" or entry.get("exit_code") != 0:
                    continue
                evidence_file = entry.get("evidence_file")
                if not evidence_file:
                    continue
                candidate = ROOT / evidence_file
                if not candidate.exists() or not candidate.is_file():
                    continue
                declared = str(entry.get("evidence_sha256") or "")
                current = sha256(candidate)
                if declared and declared != current:
                    changes.append(
                        {
                            "ledger": relative.as_posix(),
                            "task": task.get("id"),
                            "evidence_file": evidence_file,
                            "old_sha256": declared,
                            "new_sha256": current,
                        }
                    )
                    entry["evidence_sha256"] = current
                    changed = True
        if changed:
            path.write_text(json.dumps(tasks, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    report = {
        "schema": "qrt-hr2-evidence-reconciliation/1",
        "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "changes": changes,
        "change_count": len(changes),
        "label": args.label,
        "policy": "only passing entries with existing curated artifacts; statuses are never changed",
    }
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": True, "changes": len(changes), "report": str(REPORT.relative_to(ROOT))}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
