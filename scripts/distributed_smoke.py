#!/usr/bin/env python3
"""Run the independent two-node TLS topology smoke suite.

This is the same reproducible check used by the distributed harness profile:
real coordinator, supervisor, two worker OS processes, Python mTLS client,
worker kill/restart, health/metrics, security refusal and backup/restore.
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def main() -> int:
    completed = subprocess.run(
        [sys.executable, str(REPO / "tests" / "distributed" / "tls_topology.py")],
        cwd=str(REPO),
    )
    return completed.returncode


if __name__ == "__main__":
    sys.exit(main())
