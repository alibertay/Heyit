#!/usr/bin/env python3
"""Validate the HR3 inherited crosswalk: 187 mandatory + 2 live-exempt rows."""
from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PATH = ROOT / "harness" / "inherited_crosswalk_hr3.json"


def main() -> int:
    payload = json.loads(PATH.read_text(encoding="utf-8"))
    rows = payload["rows"]
    errors: list[str] = []
    mandatory = [row for row in rows if row.get("mandatory", True)]
    exempt = [row for row in rows if not row.get("mandatory", True)]
    if len(mandatory) != 187:
        errors.append(f"mandatory rows {len(mandatory)} != 187")
    if len(exempt) != 2:
        errors.append(f"live-exempt rows {len(exempt)} != 2")
    if {row.get("source_id") for row in exempt} != {"Q19", "Q20"}:
        errors.append("live-exempt rows are not exactly Q19/Q20")
    for row in exempt:
        if row.get("exempt_reason") != "NOT_RUN_NO_AUTHORIZATION":
            errors.append(f"{row.get('id')}: bad exempt reason")
    ids = [row.get("id") for row in rows]
    if len(ids) != len(set(ids)):
        errors.append("crosswalk ids are not unique")
    counts = payload.get("source_counts", {})
    for source, expected in {"hr2": 40, "sr": 58, "hr1": 30, "v2": 61}.items():
        if counts.get(source) != expected:
            errors.append(f"source {source} count {counts.get(source)} != {expected}")
    result = {
        "ok": not errors,
        "row_count": len(rows),
        "mandatory_row_count": len(mandatory),
        "live_exempt_count": len(exempt),
        "revalidation_required": sum(1 for row in rows if row.get("revalidation_required")),
        "errors": errors,
    }
    print(json.dumps(result, indent=2))
    return 0 if not errors else 1


if __name__ == "__main__":
    raise SystemExit(main())
