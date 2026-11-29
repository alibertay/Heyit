#!/usr/bin/env python3
"""U01/U03/U05 audit acceptance checks."""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
AUDIT = ROOT / "docs" / "reports" / "AUDIT.md"


def main() -> int:
    checks = []
    assert AUDIT.exists() and AUDIT.stat().st_size > 1000, "audit report missing/short"
    text = AUDIT.read_text(encoding="utf-8")
    for token in ("AUD-01", "AUD-10", "v2 crosswalk", "RTX 4060", "P05"):
        assert token in text, f"audit missing {token}"
    checks.append("audit-report-classified-findings")
    v1 = json.loads((ROOT / "harness" / "tasks_v1.json").read_text(encoding="utf-8"))
    v2 = json.loads((ROOT / "harness" / "tasks_v2.json").read_text(encoding="utf-8"))
    assert len(v1) == 64 and len(v2) == 61
    assert sum(1 for t in v2 if t["mandatory"]) == 59
    checks.append("ledger-counts")
    sources = {s for t in v2 for s in t.get("source_task_ids", [])}
    assert {t["id"] for t in v1} <= sources
    checks.append("historical-crosswalk")
    result = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=str(ROOT), capture_output=True, text=True,
        encoding="utf-8", errors="replace",
    )
    assert result.returncode == 0
    checks.append("git-available")
    print(json.dumps({"ok": True, "checks": checks, "head": result.stdout.strip()}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
