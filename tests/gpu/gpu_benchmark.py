#!/usr/bin/env python3
"""G15: measured local CPU vs actual GPU end-to-end bridge benchmark."""
from __future__ import annotations

import json
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")


def qasm(n: int, depth: int) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
    for layer in range(depth):
        for q in range(n):
            lines.append(f"h q[{q}];")
            lines.append(f"rz(0.{(layer + 1) % 9}{q % 9}) q[{q}];")
        for q in range(n - 1):
            lines.append(f"cx q[{q}], q[{q + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def timed(backend: str, path: Path, shots: int, reps: int) -> list[float]:
    times = []
    for _ in range(2):
        subprocess.run(
            [str(CLI), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend],
            cwd=str(ROOT), capture_output=True, timeout=600,
        )
    for _ in range(reps):
        start = time.perf_counter()
        completed = subprocess.run(
            [str(CLI), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600,
        )
        elapsed = time.perf_counter() - start
        if completed.returncode != 0:
            raise RuntimeError(f"{backend} failed: {completed.stderr[-800:]}")
        times.append(elapsed)
    return times


def main() -> int:
    if not CLI.exists():
        raise SystemExit("build qrt first")
    report = {"schema": "qrt-gpu-benchmark/1", "ok": True, "runs": [], "limitations": [
        "End-to-end CLI bridge timings include process startup and JSON serialization.",
        "GPU worker uses CuPy complex128; transfer is included.",
        "Laptop power/thermal state is uncontrolled.",
        "No provider/hardware cost or speedup claim.",
    ]}
    with tempfile.TemporaryDirectory(prefix="qrt-gpu-bench-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        for n in [8, 12, 16, 20]:
            depth = 8 if n <= 12 else 4
            path = temp / f"n{n}.qasm"
            path.write_text(qasm(n, depth), encoding="utf-8")
            shots = 100
            reps = 5 if n <= 16 else 3
            cpu = timed("local-statevector", path, shots, reps)
            gpu = timed("local-gpu-statevector", path, shots, reps)
            report["runs"].append({
                "qubits": n,
                "depth": depth,
                "shots": shots,
                "reps": reps,
                "cpu_seconds": cpu,
                "gpu_seconds": gpu,
                "cpu_median_seconds": statistics.median(cpu),
                "gpu_median_seconds": statistics.median(gpu),
                "measured_gpu_speedup": statistics.median(cpu) / statistics.median(gpu),
            })
    out = ROOT / "artifacts" / "benchmarks" / "raw" / "gpu_v2.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    summary = ROOT / "artifacts" / "benchmarks" / "summary" / "gpu_v2.json"
    summary.parent.mkdir(parents=True, exist_ok=True)
    summary.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
