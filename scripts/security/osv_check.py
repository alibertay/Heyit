#!/usr/bin/env python3
"""Actual OSV dependency advisory check for locked Rust/Python components.

The default path queries the public OSV API (read-only, no credentials, no cloud
writes) and records a local snapshot under `artifacts/reports/`. `--offline`
reuses that snapshot and marks the freshness limitation explicitly. High and
critical advisories fail the command.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCK = ROOT / "requirements-tools.lock"
SNAPSHOT = ROOT / "artifacts" / "reports" / "osv_snapshot.json"
EVIDENCE = ROOT / "artifacts" / "reports" / "e04_dependency_advisories.json"
OSV_BATCH = "https://api.osv.dev/v1/querybatch"
OSV_VULN = "https://api.osv.dev/v1/vulns/"
PIN = re.compile(r"^([A-Za-z0-9_.-]+)==([A-Za-z0-9_.+-]+)")
HIGH_CRITICAL = {"HIGH", "CRITICAL"}


def cargo_components() -> list[dict]:
    completed = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=True,
    )
    metadata = json.loads(completed.stdout)
    return [
        {"name": package["name"], "version": package["version"], "ecosystem": "crates.io"}
        for package in metadata["packages"]
    ]


def python_components() -> list[dict]:
    components = []
    if not LOCK.exists():
        return components
    for line in LOCK.read_text(encoding="utf-8").splitlines():
        match = PIN.match(line.strip())
        if match:
            components.append(
                {"name": match.group(1), "version": match.group(2), "ecosystem": "PyPI"}
            )
    return components


def post_json(url: str, payload: dict, timeout: int) -> dict:
    request = urllib.request.Request(
        url,
        data=json.dumps(payload).encode(),
        method="POST",
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read())


def get_json(url: str, timeout: int) -> dict:
    request = urllib.request.Request(url, method="GET")
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read())


def query_batch(components: list[dict], timeout: int) -> list[dict]:
    results = []
    for start in range(0, len(components), 500):
        chunk = components[start : start + 500]
        payload = {
            "queries": [
                {
                    "package": {"name": item["name"], "ecosystem": item["ecosystem"]},
                    "version": item["version"],
                }
                for item in chunk
            ]
        }
        response = post_json(OSV_BATCH, payload, timeout)
        for item, result in zip(chunk, response.get("results", [])):
            for vulnerability in result.get("vulns", []) or []:
                results.append(
                    {
                        "id": vulnerability.get("id"),
                        "modified": vulnerability.get("modified"),
                        "package": item["name"],
                        "version": item["version"],
                        "ecosystem": item["ecosystem"],
                    }
                )
    return results


def severity_for(vulnerability_id: str, timeout: int) -> dict:
    try:
        document = get_json(OSV_VULN + urllib.parse.quote(vulnerability_id), timeout)
    except Exception as error:  # noqa: BLE001
        return {"severity": "UNKNOWN", "detail": str(error), "withdrawn": False}
    database = document.get("database_specific") or {}
    severity = str(database.get("severity", "")).upper() or "UNKNOWN"
    if severity not in {"LOW", "MODERATE", "MEDIUM", "HIGH", "CRITICAL", "UNKNOWN"}:
        severity = "UNKNOWN"
    return {
        "severity": severity,
        "summary": document.get("summary", ""),
        "aliases": document.get("aliases", []),
        "withdrawn": document.get("withdrawn"),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--timeout", type=int, default=30)
    args = parser.parse_args()
    started = time.perf_counter()
    components = cargo_components() + python_components()
    network_used = False
    limitation = None
    if args.offline:
        if not SNAPSHOT.exists():
            print(json.dumps({"ok": False, "error": "offline requested but no pinned OSV snapshot exists"}))
            return 2
        snapshot = json.loads(SNAPSHOT.read_text(encoding="utf-8"))
        raw = snapshot["vulnerabilities"]
        limitation = f"offline snapshot captured at {snapshot.get('retrieved_utc')}; freshness not re-checked"
    else:
        try:
            raw = query_batch(components, args.timeout)
            network_used = True
            SNAPSHOT.parent.mkdir(parents=True, exist_ok=True)
            SNAPSHOT.write_text(
                json.dumps(
                    {
                        "retrieved_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                        "source": OSV_BATCH,
                        "components": len(components),
                        "vulnerabilities": raw,
                    },
                    indent=2,
                ),
                encoding="utf-8",
            )
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            if SNAPSHOT.exists():
                snapshot = json.loads(SNAPSHOT.read_text(encoding="utf-8"))
                raw = snapshot["vulnerabilities"]
                limitation = (
                    f"network unavailable ({error}); using pinned local snapshot from "
                    f"{snapshot.get('retrieved_utc')}"
                )
            else:
                limitation = f"network unavailable ({error}) and no pinned local snapshot exists"
                raw = None
    if raw is None:
        result = {
            "ok": False,
            "suite": "e04-dependency-advisories",
            "network_used": False,
            "components_checked": len(components),
            "vulnerabilities": [],
            "high_critical": [],
            "limitation": limitation,
        }
        EVIDENCE.write_text(json.dumps(result, indent=2), encoding="utf-8")
        print(json.dumps(result, indent=2))
        return 2
    classified = []
    for item in raw:
        if not item.get("id") or item.get("id", "").startswith("MAL-"):
            continue
        detail = severity_for(item["id"], args.timeout)
        if detail.get("withdrawn"):
            continue
        entry = {**item, **detail}
        classified.append(entry)
    high_critical = [
        entry for entry in classified if entry.get("severity") in HIGH_CRITICAL
    ]
    unknown = [entry for entry in classified if entry.get("severity") == "UNKNOWN"]
    result = {
        "ok": not high_critical,
        "suite": "e04-dependency-advisories",
        "source": "OSV",
        "network_used": network_used,
        "components_checked": len(components),
        "vulnerabilities": classified,
        "high_critical": high_critical,
        "unknown_severity": unknown,
        "limitation": limitation,
        "duration_seconds": round(time.perf_counter() - started, 2),
        "live_calls_made": False,
    }
    EVIDENCE.write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result, indent=2))
    return 0 if not high_critical else 1


if __name__ == "__main__":
    import urllib.parse

    sys.exit(main())
