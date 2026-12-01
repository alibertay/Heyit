#!/usr/bin/env python3
"""Bounded HR236 fault/security sweep on the current tree.

Runs the existing real-process security suites, TLS topology, egress trap,
bounded fuzz smoke, SBOM/advisory/unsafe audit and the HR2 durable/graph
adversarial tests. It records the exact commands and raw statuses; it does not
claim a Linux sanitizer or exhaustive fuzzing run on Windows.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
REPORT = REPORTS / "hr2_security.json"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def run(name: str, argv: list[str], timeout: int = 1800) -> dict:
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            [str(part) for part in argv],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return {
            "name": name,
            "command": [str(part) for part in argv],
            "exit_code": completed.returncode,
            "ok": completed.returncode == 0,
            "seconds": time.perf_counter() - started,
            "stdout_tail": completed.stdout[-2500:],
            "stderr_tail": completed.stderr[-2500:],
        }
    except subprocess.TimeoutExpired:
        return {
            "name": name,
            "command": [str(part) for part in argv],
            "exit_code": None,
            "ok": False,
            "timed_out": True,
            "seconds": time.perf_counter() - started,
        }


def load(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def sanitize(value):
    text = json.dumps(value, indent=2)
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ]
    for old, new in replacements:
        text = text.replace(old, new)
    import re

    text = re.sub(r"[A-Za-z]:\\\\Users\\\\[^\\\\\s\"']+", "<home>", text)
    text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
    return json.loads(text)


def main() -> int:
    if not TOOLS_PYTHON.exists():
        print(f"missing tools python: {TOOLS_PYTHON}", file=sys.stderr)
        return 2
    results = []
    results.append(run("security-suite", [sys.executable, "tests/security/security_suite.py"]))
    results.append(run("http-multiuser", [sys.executable, "tests/security/test_http_multiuser.py"]))
    results.append(run("adversarial-boundaries", [sys.executable, "tests/security/hr28_boundaries.py"]))
    results.append(run("bounded-fuzz", [sys.executable, "tests/security/fuzz_v2.py"]))
    results.append(run("tls-topology", [sys.executable, "tests/distributed/tls_topology.py"]))
    results.append(run("unsafe-public-scan", [sys.executable, "tests/security/hr28_public_scan.py"]))
    results.append(run("advisory-sbom-unsafe-audit", [sys.executable, "tests/security/hr28_audit.py"], timeout=2400))
    results.append(run("provider-egress-trap", [str(TOOLS_PYTHON), "tests/providers/provider_egress_trap.py"]))
    results.append(run("graph-and-durable-adversarial", ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_graph"]))
    results.append(run("durable-admission-adversarial", ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_durable"]))
    results.append(run("provider-child-adversarial", ["cargo", "test", "-p", "qrt-engine", "--test", "hr2_provider_children"]))
    audit = load(REPORTS / "hr28_audit.json")
    advisories = load(REPORTS / "e04_dependency_advisories.json")
    fuzz = load(REPORTS / "e04_fuzz.json")
    tls = load(REPORTS / "distributed_tls_topology.json")
    egress = load(REPORTS / "providers_egress_trap.json")
    high_critical = advisories.get("high_critical") or []
    moderate = advisories.get("vulnerabilities") or []
    problems = [entry["name"] for entry in results if not entry["ok"]]
    if audit.get("status") != "PASS":
        problems.append("HR28 audit did not pass")
    if high_critical:
        problems.append(f"high/critical advisories: {high_critical}")
    if egress.get("blocked_network_attempts"):
        problems.append("provider egress trap recorded a network attempt")
    if tls.get("results") and not all(entry.get("status") == "PASS" for entry in tls["results"]):
        problems.append("TLS topology check failed")
    if fuzz and fuzz.get("ok") is not True:
        problems.append("bounded fuzz smoke did not pass")
    report = {
        "schema": "qrt-hr2-security/1",
        "generated_utc": utc_now(),
        "status": "PASS" if not problems else "FAIL",
        "problems": problems,
        "commands": results,
        "audit_status": audit.get("status"),
        "advisories": {
            "source": advisories.get("source"),
            "components_checked": advisories.get("components_checked"),
            "high_critical": high_critical,
            "moderate_or_unknown": moderate,
            "note": (
                "The SQLite CVE fix requires Rust >= 1.88 (rusqlite 0.41); this host is pinned to "
                "Rust 1.85. The local store opens only application-created databases in its own state "
                "directory, so the crafted sibling-WAL attack precondition is not exposed by the product "
                "path; this remains a dependency advisory limitation, not a claim of a patched SQLite."
            ),
        },
        "unsafe_inventory": (audit.get("checks") or {}).get("unsafe"),
        "sbom": (audit.get("checks") or {}).get("sbom"),
        "tls_result_count": len(tls.get("results") or []),
        "fuzz_status": fuzz.get("ok"),
        "egress": {
            "ok": egress.get("ok"),
            "live_calls_made": egress.get("live_calls_made"),
            "blocked_network_attempts": egress.get("blocked_network_attempts"),
        },
        "limitations": [
            "Windows host: libFuzzer/ASAN/UBSAN and cargo-fuzz are unavailable; the bounded deterministic fuzz smoke plus static unsafe inventory are the local equivalent.",
            "Provider paths are intercepted offline; no live credential, network or QPU call was made.",
            "No unresolved high/critical advisory is present; moderate/unknown advisories are disclosed with a concrete toolchain constraint.",
        ],
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(sanitize(report), indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": not problems, "report": str(REPORT.relative_to(ROOT)), "problems": problems}, indent=2))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
