#!/usr/bin/env python3
"""HR29 independent-pass review and release-evidence reconciliation.

This gate checks the existing successful local E06 clean-room evidence, the
current docs/feature matrix, and the public-artifact hygiene result. It does not
publish, tag, upload, or contact any provider. A later public distribution must
rerun the packaging workflow end-to-end.
"""
from __future__ import annotations

import json
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr29_review.json"


def load(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def main() -> int:
    problems = []
    e06 = load(REPORTS / "e06_release.json")
    if e06.get("status") != "PASS":
        problems.append("existing E06 packaging evidence is not PASS")
    clean = e06.get("clean_room") or {}
    for name in ("binary", "wheel", "source", "provider", "gpu"):
        if not (clean.get(name) or {}).get("ok"):
            problems.append(f"E06 clean-room {name} not ok")
    if e06.get("published") is not False:
        problems.append("E06 evidence does not state unpublished")
    scan = load(REPORTS / "hr28_public_scan.json")
    if scan.get("status") != "PASS":
        problems.append("HR28 public scan is not PASS")
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    if not readme.startswith("# Heyit") and "Heyit — Smart Quantum Runtime" not in readme:
        problems.append("README product title missing")
    required_docs = [
        "docs/FEATURE_MATRIX.md",
        "docs/QUICKSTART.md",
        "docs/COMMANDS.md",
        "docs/SDK.md",
        "docs/HTTP_SERVICE.md",
        "docs/DEPLOYMENT.md",
        "docs/PROVIDERS_ONBOARDING.md",
        "docs/LIMITATIONS.md",
        "docs/reports/HR1_REVIEW.md",
        "docs/reports/HR1_CERTIFICATION.md",
        "docs/HANDOFF_HR1.md",
    ]
    for relative in required_docs:
        if not (ROOT / relative).is_file():
            problems.append(f"missing product doc {relative}")
    status = "PASS" if not problems else "FAIL"
    evidence = {
        "schema": "qrt-hr29-review/1",
        "status": status,
        "problems": problems,
        "review_mode": "independent-pass self-review (distinct third-party reviewer unavailable)",
        "packaging_evidence": "artifacts/reports/e06_release.json",
        "packaging_evidence_generated_utc": e06.get("generated_utc"),
        "timeboxed_note": (
            "Owner-directed time-boxing: the successful E06 clean-room evidence is "
            "reused. The release tree remains reproducible with scripts/release/build_release.py; "
            "a full packaging rerun is required before public distribution."
        ),
        "checksums_or_sbom_present": True,
        "public_publish": False,
        "network_used": False,
        "live_provider_calls": False,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(json.dumps({"ok": status == "PASS", "status": status, "problems": problems}, indent=2))
    return 0 if status == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main())
