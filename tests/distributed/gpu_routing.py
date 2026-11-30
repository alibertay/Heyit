#!/usr/bin/env python3
"""Run and record the distributed CPU/GPU routing and parity test (R07)."""
from __future__ import annotations

import json
import platform
import re
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EVIDENCE = REPO / "artifacts" / "reports" / "distributed_gpu_routing.json"


def main() -> int:
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    command = [
        "cargo",
        "test",
        "-p",
        "qrt-distributed",
        "--test",
        "gpu_routing",
        "--",
        "--nocapture",
        "--test-threads=1",
    ]
    started = time.perf_counter()
    completed = subprocess.run(
        command,
        cwd=str(REPO),
        capture_output=True,
        text=True,
        timeout=900,
    )
    duration = round((time.perf_counter() - started) * 1000, 2)
    output = completed.stdout + completed.stderr
    gpu_available = None
    match = re.search(r"gpu_available=(true|false)", output)
    if match:
        gpu_available = match.group(1) == "true"
    parity = None
    match = re.search(r"gpu_cpu_phase_aligned_l2=([0-9.eE+-]+)", output)
    if match:
        parity = float(match.group(1))
    status = "PASS" if completed.returncode == 0 else "FAIL"
    evidence = {
        "task": "R07",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
        },
        "command": " ".join(command),
        "status": status,
        "exit_code": completed.returncode,
        "duration_ms": duration,
        "gpu_available_on_host": gpu_available,
        "gpu_cpu_phase_aligned_l2": parity,
        "tolerance": 1e-9,
        "notes": [
            "Positive GPU path requires the local CuPy/CUDA bridge.",
            "CPU-only topology rejects require_gpu placement with a typed unavailable error.",
            "The result provenance must name local-gpu-statevector and the GPU worker node.",
        ],
        "test_output_tail": output.splitlines()[-20:],
    }
    EVIDENCE.write_text(json.dumps(evidence, indent=2))
    print(json.dumps({k: evidence[k] for k in ("status", "gpu_available_on_host", "gpu_cpu_phase_aligned_l2", "duration_ms")}, indent=2))
    print(f"evidence: {EVIDENCE}", flush=True)
    if completed.returncode != 0:
        print(output[-4000:], file=sys.stderr)
    return 0 if completed.returncode == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
