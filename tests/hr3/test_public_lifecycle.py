#!/usr/bin/env python3
"""HR318 bounded public lifecycle check.

Runs the existing 7-mode x CLI/HTTP/SDK journey suite and validates that all
21 journeys completed with mode-specific outcomes and HTTP QEA. Durable
cancel/replay/QEA is additionally covered by crates/qrt-engine/tests/hr3_lifecycle.rs.
This script uses local engines only; no provider call or credential is used.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SURFACES = ROOT / "tests" / "hr2" / "test_public_surfaces.py"
ARTIFACT = ROOT / "artifacts" / "reports" / "hr2_public_surfaces.json"
OUT = ROOT / "artifacts" / "reports" / "hr3_public_lifecycle.json"

EXPECTED = {
    "single": {"counts", "single"},
    "split": {"equivalent_counts"},
    "noise_aware_split": {"explicit_mixture", "separate_strata"},
    "redundant_validation": {"redundant_validation"},
    "adaptive": {"adaptive"},
    "hybrid": {"hybrid"},
    "failover": {"failover"},
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--provider", action="store_true", help="accepted for profile compatibility")
    parser.parse_args()
    completed = subprocess.run(
        [sys.executable, str(SURFACES), "--surface", "all"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=900,
    )
    if completed.returncode != 0:
        print(completed.stdout[-4000:])
        print(completed.stderr[-4000:], file=sys.stderr)
        return completed.returncode
    payload = json.loads(ARTIFACT.read_text(encoding="utf-8"))
    errors: list[str] = []
    journeys = 0
    for surface in ("cli", "http", "sdk"):
        modes = payload.get("surfaces", {}).get(surface, {}).get("modes")
        if modes is None:
            modes = payload.get("surfaces", {}).get(surface, {})
            if surface == "cli":
                modes = {
                    mode: payload["surfaces"]["cli"][mode]
                    for mode in EXPECTED
                    if mode in payload["surfaces"]["cli"]
                }
        for mode, expected in EXPECTED.items():
            data = modes.get(mode)
            if not data:
                errors.append(f"{surface}/{mode}: missing")
                continue
            journeys += 1
            if not data.get("ok"):
                errors.append(f"{surface}/{mode}: not ok")
            if data.get("outcome_kind") not in expected:
                errors.append(
                    f"{surface}/{mode}: outcome {data.get('outcome_kind')} not in {sorted(expected)}"
                )
            if surface == "http" and not data.get("qea_ok", False):
                errors.append(f"{surface}/{mode}: QEA missing")
            if surface == "sdk" and not data.get("plan_has_graph", False) and mode != "single":
                errors.append(f"{surface}/{mode}: plan lacks graph")
            if surface == "http" and not data.get("plan_ok", False):
                errors.append(f"{surface}/{mode}: HTTP plan failed")
    result = {
        "schema": "qrt-hr3-public-lifecycle/1",
        "ok": not errors,
        "journeys": journeys,
        "surface_artifact": str(ARTIFACT.relative_to(ROOT)),
        "errors": errors,
        "scope": "local engines only; no live provider call; HR2 21-journey suite rerun on current source",
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if not errors else 1


if __name__ == "__main__":
    raise SystemExit(main())
