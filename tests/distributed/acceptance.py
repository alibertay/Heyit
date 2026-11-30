#!/usr/bin/env python3
"""Record the distributed crate build/format/lint/test acceptance evidence."""
from __future__ import annotations

import json
import platform
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EVIDENCE = REPO / "artifacts" / "reports" / "distributed_acceptance.json"

COMMANDS = [
    ["cargo", "fmt", "--all", "--", "--check"],
    ["cargo", "clippy", "-p", "qrt-distributed", "--all-targets", "--", "-D", "warnings"],
    ["cargo", "test", "-p", "qrt-distributed"],
]


def main() -> int:
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    results = []
    failed = False
    started_all = time.perf_counter()
    for command in COMMANDS:
        started = time.perf_counter()
        completed = subprocess.run(
            command,
            cwd=str(REPO),
            capture_output=True,
            text=True,
            timeout=1800,
        )
        duration = round((time.perf_counter() - started) * 1000, 2)
        status = "PASS" if completed.returncode == 0 else "FAIL"
        if completed.returncode != 0:
            failed = True
            print(completed.stdout[-4000:], file=sys.stderr)
            print(completed.stderr[-4000:], file=sys.stderr)
        summary = [
            line
            for line in (completed.stdout + completed.stderr).splitlines()
            if line.startswith("test result:") or "Finished" in line
        ]
        results.append(
            {
                "command": " ".join(command),
                "status": status,
                "exit_code": completed.returncode,
                "duration_ms": duration,
                "summary": summary[-10:],
            }
        )
        print(f"[{status}] {' '.join(command)} ({duration} ms)", flush=True)
    evidence = {
        "task": "R01-R08 acceptance evidence",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
        },
        "results": results,
        "total_duration_ms": round((time.perf_counter() - started_all) * 1000, 2),
    }
    EVIDENCE.write_text(json.dumps(evidence, indent=2))
    print(f"evidence: {EVIDENCE}", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
