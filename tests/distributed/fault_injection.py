#!/usr/bin/env python3
"""Repeatable fault-injection evidence for R01/R02/R03/R06.

Runs real process-kill/lease/fencing/durability tests multiple times to expose
races. Every command is a real Rust test binary that spawns separate worker
processes and TLS sockets; no fake fault injection or sleep-only assertions.
"""
from __future__ import annotations

import json
import platform
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EVIDENCE = REPO / "artifacts" / "reports" / "distributed_fault_injection.json"
RESULTS = []

COMMANDS = [
    ("lib_store_contracts", ["cargo", "test", "-p", "qrt-distributed", "--lib", "--", "--test-threads=1"], 1),
    ("durability_commit_points", ["cargo", "test", "-p", "qrt-distributed", "--test", "durability", "--", "--test-threads=1"], 1),
    ("late_result_fencing", ["cargo", "test", "-p", "qrt-distributed", "--test", "faults", "late_result_after_lease_expiry_is_fenced_and_job_completes_once", "--", "--test-threads=1"], 3),
    ("duplicate_result_delivery", ["cargo", "test", "-p", "qrt-distributed", "--test", "faults", "duplicate_result_delivery_is_idempotent", "--", "--test-threads=1"], 2),
    ("worker_kill_recovery", ["cargo", "test", "-p", "qrt-distributed", "--test", "topology", "worker_kill_isolated_and_job_recovered_on_survivor", "--", "--test-threads=1"], 2),
    ("coordinator_restart_resume", ["cargo", "test", "-p", "qrt-distributed", "--test", "topology", "coordinator_restart_resumes_job_and_preserves_terminal_result", "--", "--test-threads=1"], 2),
    ("cancellation_propagation", ["cargo", "test", "-p", "qrt-distributed", "--test", "topology", "running_job_cancellation_propagates_and_releases_reservation", "--", "--test-threads=1"], 2),
]


def main() -> int:
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    failed = False
    started_all = time.perf_counter()
    for name, command, repeats in COMMANDS:
        for attempt in range(1, repeats + 1):
            started = time.perf_counter()
            try:
                completed = subprocess.run(
                    command,
                    cwd=str(REPO),
                    capture_output=True,
                    text=True,
                    timeout=900,
                )
                duration = round((time.perf_counter() - started) * 1000, 2)
                status = "PASS" if completed.returncode == 0 else "FAIL"
                if completed.returncode != 0:
                    failed = True
                    print(completed.stdout[-4000:], file=sys.stderr)
                    print(completed.stderr[-4000:], file=sys.stderr)
                tail = "\n".join(
                    line
                    for line in (completed.stdout + completed.stderr).splitlines()
                    if line.startswith("test result:")
                )
                RESULTS.append(
                    {
                        "name": name,
                        "attempt": attempt,
                        "repeats": repeats,
                        "status": status,
                        "exit_code": completed.returncode,
                        "duration_ms": duration,
                        "summary": tail,
                        "command": " ".join(command),
                    }
                )
                print(f"[{status}] {name} attempt {attempt}/{repeats} ({duration} ms)", flush=True)
            except Exception as error:
                failed = True
                RESULTS.append(
                    {
                        "name": name,
                        "attempt": attempt,
                        "repeats": repeats,
                        "status": "FAIL",
                        "duration_ms": round((time.perf_counter() - started) * 1000, 2),
                        "error": str(error),
                        "command": " ".join(command),
                    }
                )
                print(f"[FAIL] {name} attempt {attempt}: {error}", file=sys.stderr, flush=True)
    evidence = {
        "task": "R01,R02,R03,R06",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "topology": "separate coordinator/worker OS processes with mTLS loopback sockets",
        },
        "results": RESULTS,
        "total_duration_ms": round((time.perf_counter() - started_all) * 1000, 2),
    }
    EVIDENCE.write_text(json.dumps(evidence, indent=2))
    print(f"evidence: {EVIDENCE}", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
