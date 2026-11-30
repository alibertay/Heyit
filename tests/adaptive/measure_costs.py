#!/usr/bin/env python3
"""Measure actual local adaptive/backend cost traces.

Timings are wall-clock CLI invocations on this host and are labeled
``actual_local``. This script never contacts a provider and never invents a
price. Rows are split by time within each workload family: first three
repetitions train, fourth validation, fifth holdout. The calibration report is
produced by the Rust test ``adaptive_cost::tests::calibrate_from_actual_artifact_if_present``.
"""
from __future__ import annotations

import datetime
import json
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
_WINDOWS_BINARY = ROOT / "target" / "debug" / "qrt.exe"
_UNIX_BINARY = ROOT / "target" / "debug" / "qrt"
BINARY = _WINDOWS_BINARY if _WINDOWS_BINARY.exists() else _UNIX_BINARY

BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""


def ghz(n: int) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;", "h q[0];"]
    for q in range(1, n):
        lines.append(f"cx q[{q-1}], q[{q}];")
    for q in range(n):
        lines.append(f"c[{q}] = measure q[{q}];")
    return "\n".join(lines) + "\n"


WORKLOADS = [
    {
        "family": "bell-counts-2q-100",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 2,
        "gates": 2,
        "terms": 1,
        "shots": 100,
        "source": BELL,
        "command": ["run", "--shots", "100", "--backend", "local-statevector"],
    },
    {
        "family": "bell-counts-2q-1000",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 2,
        "gates": 2,
        "terms": 1,
        "shots": 1000,
        "source": BELL,
        "command": ["run", "--shots", "1000", "--backend", "local-statevector"],
    },
    {
        "family": "ghz-counts-8q-500",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 8,
        "gates": 8,
        "terms": 1,
        "shots": 500,
        "source": ghz(8),
        "command": ["run", "--shots", "500", "--backend", "local-statevector"],
    },
    {
        "family": "ghz-counts-12q-500",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 12,
        "gates": 12,
        "terms": 1,
        "shots": 500,
        "source": ghz(12),
        "command": ["run", "--shots", "500", "--backend", "local-statevector"],
    },
    {
        "family": "stabilizer-ghz-16q-10",
        "method": "stabilizer",
        "backend": "local-stabilizer",
        "qubits": 16,
        "gates": 16,
        "terms": 1,
        "shots": 10,
        "source": ghz(16),
        "command": ["run", "--shots", "10", "--backend", "local-stabilizer"],
    },
    {
        "family": "stabilizer-ghz-32q-10",
        "method": "stabilizer",
        "backend": "local-stabilizer",
        "qubits": 32,
        "gates": 32,
        "terms": 1,
        "shots": 10,
        "source": ghz(32),
        "command": ["run", "--shots", "10", "--backend", "local-stabilizer"],
    },
    {
        "family": "estimate-exact-bell-zz",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 2,
        "gates": 2,
        "terms": 1,
        "shots": 1,
        "source": BELL.rsplit("c[0] =", 1)[0],
        "command": ["estimate", "--observable", "ZZ", "--backend", "local-statevector"],
    },
    {
        "family": "estimate-adaptive-bell-zz-512",
        "method": "optimized-statevector",
        "backend": "local-statevector",
        "qubits": 2,
        "gates": 2,
        "terms": 1,
        "shots": 512,
        "source": BELL.rsplit("c[0] =", 1)[0],
        "command": [
            "estimate",
            "--observable",
            "ZZ",
            "--backend",
            "local-statevector",
            "--abs-error",
            "0.2",
            "--confidence",
            "0.95",
            "--max-shots",
            "512",
            "--seed",
            "20261129",
        ],
    },
    {
        "family": "noise-bell-2q-100",
        "method": "aer-noise",
        "backend": "local-aer-noise",
        "qubits": 2,
        "gates": 2,
        "terms": 1,
        "shots": 100,
        "source": BELL,
        "command": [
            "run",
            "--shots",
            "100",
            "--backend",
            "local-aer-noise",
            "--allow-approximation",
            "--backend-option",
            "noise_model=depolarizing",
            "--backend-option",
            "p=0.1",
        ],
    },
    {
        "family": "mps-ghz-4q-100",
        "method": "aer-mps",
        "backend": "local-aer-mps",
        "qubits": 4,
        "gates": 4,
        "terms": 1,
        "shots": 100,
        "source": ghz(4),
        "command": [
            "run",
            "--shots",
            "100",
            "--backend",
            "local-aer-mps",
            "--allow-approximation",
        ],
    },
]

GPU_WORKLOAD = {
    "family": "gpu-counts-8q-100",
    "method": "cuda-statevector",
    "backend": "local-gpu-statevector",
    "qubits": 8,
    "gates": 8,
    "terms": 1,
    "shots": 100,
    "source": ghz(8),
    "command": ["run", "--shots", "100", "--backend", "local-gpu-statevector"],
}


def run_once(workload: dict, temp_dir: Path) -> float:
    path = temp_dir / f"{workload['family']}.qasm"
    path.write_text(workload["source"], encoding="utf-8")
    command = [str(BINARY), "--json", *workload["command"], str(path)]
    start = time.perf_counter()
    completed = subprocess.run(
        command,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
    )
    elapsed = time.perf_counter() - start
    if completed.returncode != 0:
        raise RuntimeError(
            f"command failed ({workload['family']}): {completed.stderr[-1000:]}"
        )
    document = json.loads(completed.stdout)
    if not document.get("ok", False):
        raise RuntimeError(f"CLI returned an error document for {workload['family']}")
    return elapsed


def main() -> int:
    if not BINARY.exists():
        raise SystemExit(f"CLI binary not found at {BINARY}; build target/debug/qrt first")
    temp_dir = ROOT / "artifacts" / "tmp" / "adaptive_cost"
    temp_dir.mkdir(parents=True, exist_ok=True)
    traces = []
    skipped = []
    workloads = list(WORKLOADS)
    # GPU is included only if the existing bridge actually executes locally.
    try:
        run_once(GPU_WORKLOAD, temp_dir)
    except Exception as error:  # noqa: BLE001 - report the skip, do not fake a trace
        skipped.append({"family": GPU_WORKLOAD["family"], "reason": str(error)[-500:]})
    else:
        workloads.append(GPU_WORKLOAD)

    for workload in workloads:
        repetitions = []
        for _ in range(3):
            repetitions.append(run_once(workload, temp_dir))
        # One validation and one holdout timing, interleaved after the warmups.
        repetitions.append(run_once(workload, temp_dir))
        repetitions.append(run_once(workload, temp_dir))
        median = statistics.median(repetitions[:3])
        for index, seconds in enumerate(repetitions):
            split = "train" if index < 3 else ("validation" if index == 3 else "holdout")
            traces.append(
                {
                    "workload_family": workload["family"],
                    "backend": workload["backend"],
                    "method": workload["method"],
                    "qubits": workload["qubits"],
                    "gates": workload["gates"],
                    "terms": workload["terms"],
                    "shots": workload["shots"],
                    "measured_seconds": round(seconds, 9),
                    "measured_cost_microusd": 0,
                    "source": "actual_local",
                    "split": split,
                    "timestamp_unix": int(time.time()),
                }
            )
        print(
            f"{workload['family']}: median {median:.6f}s "
            f"(min {min(repetitions):.6f}s, max {max(repetitions):.6f}s)"
        )

    report = {
        "schema_version": 1,
        "generated_utc": datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        ),
        "provenance": (
            "Wall-clock CLI invocations on the local host; process startup included. "
            "No provider, cloud or paid resource was used. Local provider fee is zero; "
            "electricity/equipment cost is not included. GPU/Aer rows are present only "
            "when the real local bridge executed."
        ),
        "environment": {
            "platform": __import__("platform").platform(),
            "python": __import__("sys").version.split()[0],
            "binary": str(BINARY.relative_to(ROOT)),
        },
        "skipped": skipped,
        "traces": traces,
    }
    output = ROOT / "artifacts" / "reports" / "adaptive_cost_traces.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"wrote {output.relative_to(ROOT)} with {len(traces)} trace rows")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
