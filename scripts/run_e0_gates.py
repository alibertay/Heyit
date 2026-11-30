#!/usr/bin/env python3
"""Run the E01-E04 quality gates and record exact commands/exit codes."""
from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EVIDENCE = ROOT / "artifacts" / "reports" / "e0_quality_gates.json"

COMMANDS = [
    ["cargo", "fmt", "--all", "--", "--check"],
    ["cargo", "test", "--workspace"],
    [
        "cargo",
        "clippy",
        "--workspace",
        "--exclude",
        "qrt-python",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ],
    ["cargo", "check", "-p", "qrt-python"],
    [sys.executable, "tests/sdk/test_sdk.py"],
    [sys.executable, "tests/e2e/test_cli.py"],
    [sys.executable, "tests/e2e/test_http.py"],
    [sys.executable, "tests/e2e/test_api_parity.py"],
    [sys.executable, "tests/security/security_suite.py"],
    [sys.executable, "tests/security/test_http_multiuser.py"],
    [sys.executable, "tests/security/fuzz_v2.py"],
    [sys.executable, "tests/docs/check_docs.py"],
]


def main() -> int:
    started = time.perf_counter()
    results = []
    for command in COMMANDS:
        command_started = time.perf_counter()
        print("RUN", " ".join(command), flush=True)
        completed = subprocess.run(
            command,
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=3600,
        )
        result = {
            "command": " ".join(command),
            "exit_code": completed.returncode,
            "ok": completed.returncode == 0,
            "duration_seconds": round(time.perf_counter() - command_started, 2),
            "stdout_tail": completed.stdout[-3000:],
            "stderr_tail": completed.stderr[-3000:],
        }
        results.append(result)
        print("  exit", completed.returncode, flush=True)
        if completed.returncode != 0:
            print(completed.stdout[-2000:])
            print(completed.stderr[-2000:], file=sys.stderr)
            break
    document = {
        "ok": all(item["ok"] for item in results) and len(results) == len(COMMANDS),
        "suite": "e0-quality-gates",
        "commands": results,
        "duration_seconds": round(time.perf_counter() - started, 2),
    }
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(document, indent=2), encoding="utf-8")
    print(json.dumps({"ok": document["ok"], "evidence": str(EVIDENCE)}, indent=2))
    return 0 if document["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
