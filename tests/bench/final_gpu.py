#!/usr/bin/env python3
"""E05 final real-local-GPU benchmark and parity check on release binaries/CLI.

The GPU path is the pinned CuPy/CUDA bridge. If no usable GPU exists, the check
fails closed and records the typed reason rather than substituting CPU results.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import random
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_OUTPUT = ROOT / "artifacts" / "benchmarks" / "final_v2" / "raw" / "gpu.json"
GATES = ["h", "x", "y", "z", "s", "sdg", "t", "tdg"]
ROT = ["rx", "ry", "rz"]


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int(round((len(ordered) - 1) * fraction))))
    return ordered[index]


def qasm(n: int, gates: list[tuple]) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;"]
    for gate in gates:
        name = gate[0]
        if name in ROT:
            lines.append(f"{name}({gate[2]:.17g}) q[{gate[1]}];")
        elif name in {"cx", "cz", "swap", "cp"}:
            if name == "cp":
                lines.append(f"cp({gate[3]:.17g}) q[{gate[1]}], q[{gate[2]}];")
            else:
                lines.append(f"{name} q[{gate[1]}], q[{gate[2]}];")
        else:
            lines.append(f"{name} q[{gate[1]}];")
    return "\n".join(lines) + "\n"


def run_json(argv: list[str], timeout: int = 600) -> dict:
    completed = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    document = None
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError:
        document = None
    return {
        "command": argv,
        "exit_code": completed.returncode,
        "document": document,
        "stdout_tail": completed.stdout[-2000:],
        "stderr_tail": completed.stderr[-2000:],
    }


def statevector(cli: Path, text: str, backend: str, temp: Path) -> tuple[np.ndarray, dict]:
    path = temp / f"statevector_{backend}.qasm"
    path.write_text(text, encoding="utf-8")
    record = run_json(
        [str(cli), "--json", "--no-store", "run", str(path), "--statevector", "--seed", "1", "--backend", backend]
    )
    if record["exit_code"] != 0 or record["document"] is None:
        raise AssertionError(f"{backend} statevector failed: {record['stderr_tail']}")
    data = record["document"]["data"]
    amplitudes = data["outcome"]["result"]["state_vector"]["amplitudes"]
    return np.array([complex(re, im) for re, im in amplitudes], dtype=complex), data


def phase_error(actual: np.ndarray, expected: np.ndarray) -> tuple[float, float, float]:
    inner = np.vdot(expected, actual)
    magnitude = abs(inner)
    if magnitude < 1e-12:
        return 1e9, 1e9, magnitude
    phase = inner / magnitude
    diff = actual * np.conj(phase) - expected
    return float(np.linalg.norm(diff)), float(np.max(np.abs(diff))), magnitude


def timed_cli(cli: Path, path: Path, backend: str, shots: int, reps: int) -> list[float]:
    argv = [str(cli), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend]
    for _ in range(2):
        warmup = subprocess.run(argv, cwd=str(ROOT), capture_output=True, timeout=600)
        if warmup.returncode != 0:
            raise RuntimeError(f"{backend} warmup failed: {warmup.stderr[-800:]!r}")
    times = []
    for _ in range(reps):
        started = time.perf_counter()
        completed = subprocess.run(argv, cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        if completed.returncode != 0:
            raise RuntimeError(f"{backend} run failed: {completed.stderr[-800:]}")
        times.append(time.perf_counter() - started)
    return times


def gpu_identity() -> dict:
    try:
        completed = subprocess.run(
            ["nvidia-smi", "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader"],
            capture_output=True,
            text=True,
            timeout=30,
        )
        line = completed.stdout.strip().splitlines()[0] if completed.stdout.strip() else ""
        return {"nvidia_smi": line, "exit_code": completed.returncode}
    except Exception as error:  # noqa: BLE001
        return {"nvidia_smi": None, "error": f"{type(error).__name__}: {error}"}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", default=str(ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")))
    parser.add_argument("--output", default=str(DEFAULT_OUTPUT))
    parser.add_argument("--quick", action="store_true")
    args = parser.parse_args()
    cli = Path(args.cli)
    if not cli.exists():
        raise SystemExit(f"release CLI missing: {cli}")
    report: dict = {
        "schema": "qrt-final-gpu/1",
        "generated_unix": int(time.time()),
        "environment": {
            "python": __import__("platform").python_version(),
            "numpy": np.__version__,
            "device": gpu_identity(),
        },
        "parity": {
            "seed": 20261128,
            "qubits": list(range(2, 9)),
            "cases_per_size": 3,
            "gates_per_case": 8,
            "tolerance": {"phase_l2_f64": 1e-9, "max_component": 1e-9},
            "max_phase_l2": 0.0,
            "max_component_error": 0.0,
            "failures": [],
            "cases": 0,
        },
        "counts": None,
        "refusals": [],
        "benchmark": [],
        "passed": False,
        "limitations": [
            "Bridge timings include Python process startup, JSON I/O, H2D/D2H transfer and synchronization.",
            "GPU and CPU both use complex128; f32, multi-GPU, mid-kernel cancellation and VRAM-ceiling OOM are not verified.",
            "Laptop power/thermal state is uncontrolled; the measured crossover is not a general claim.",
            "No provider/QPU or paid resource is involved.",
        ],
    }
    rng = random.Random(20261128)
    with tempfile.TemporaryDirectory(prefix="qrt-final-gpu-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp_path = Path(temp)
        for n in range(2, 9):
            for case in range(3):
                gates = []
                for _ in range(8):
                    selector = rng.random()
                    if selector < 0.3 and n >= 2:
                        a, b = rng.sample(range(n), 2)
                        gates.append((rng.choice(["cx", "cz", "swap"]), a, b))
                    elif selector < 0.4 and n >= 2:
                        a, b = rng.sample(range(n), 2)
                        gates.append(("cp", a, b, rng.uniform(-math.pi, math.pi)))
                    elif selector < 0.7:
                        gates.append((rng.choice(ROT), rng.randrange(n), rng.uniform(-math.pi, math.pi)))
                    else:
                        gates.append((rng.choice(GATES), rng.randrange(n)))
                text = qasm(n, gates)
                cpu, _ = statevector(cli, text, "local-statevector", temp_path)
                gpu, document = statevector(cli, text, "local-gpu-statevector", temp_path)
                l2, component, overlap = phase_error(gpu, cpu)
                report["parity"]["cases"] += 1
                report["parity"]["max_phase_l2"] = max(report["parity"]["max_phase_l2"], l2)
                report["parity"]["max_component_error"] = max(report["parity"]["max_component_error"], component)
                notes = document["outcome"]["provenance"].get("notes", [])
                device_note = next((note for note in notes if "GPU device=" in note), None)
                if device_note:
                    report["parity"]["device_note"] = device_note
                if l2 > 1e-9 or component > 1e-9 or overlap < 1e-12:
                    report["parity"]["failures"].append(
                        {"n": n, "case": case, "l2": l2, "component": component, "overlap": overlap}
                    )

        bell = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""
        bell_path = temp_path / "bell.qasm"
        bell_path.write_text(bell, encoding="utf-8")
        counts = run_json(
            [str(cli), "--json", "--no-store", "run", str(bell_path), "--shots", "1000", "--seed", "42", "--backend", "local-gpu-statevector"]
        )
        if counts["exit_code"] == 0 and counts["document"]:
            data = counts["document"]["data"]
            values = data["outcome"]["result"]["counts"]["counts"]
            provenance = data["outcome"]["provenance"]
            report["counts"] = {
                "counts": values,
                "total": sum(values.values()),
                "backend": provenance.get("selected_backend"),
                "notes": provenance.get("notes"),
                "correlated": set(values) <= {"00", "11"},
            }
        else:
            report["counts"] = {"error": counts["stderr_tail"], "exit_code": counts["exit_code"]}

        dynamic = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
c[0] = measure q[0];
if (c[0] == 1) x q[1];
c[1] = measure q[1];
"""
        dynamic_path = temp_path / "dynamic.qasm"
        dynamic_path.write_text(dynamic, encoding="utf-8")
        rejected = run_json(
            [str(cli), "--json", "--no-store", "run", str(dynamic_path), "--shots", "10", "--backend", "local-gpu-statevector"]
        )
        report["refusals"].append(
            {
                "case": "dynamic-circuit",
                "exit_code": rejected["exit_code"],
                "typed": bool(rejected["document"] and rejected["document"].get("error")),
                "error": (rejected["document"] or {}).get("error"),
            }
        )

        huge = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[25] q;\nbit[25] c;\nh q[0];\nc = measure q;\n"
        huge_path = temp_path / "huge.qasm"
        huge_path.write_text(huge, encoding="utf-8")
        rejected = run_json(
            [str(cli), "--json", "--no-store", "run", str(huge_path), "--shots", "10", "--backend", "local-gpu-statevector"]
        )
        report["refusals"].append(
            {
                "case": "25-qubit-cap",
                "exit_code": rejected["exit_code"],
                "typed": bool(rejected["document"] and rejected["document"].get("error")),
                "error": (rejected["document"] or {}).get("error"),
            }
        )

        for n in (8, 12, 16, 20):
            depth = 8 if n <= 12 else 4
            path = temp_path / f"bench_{n}q.qasm"
            # Layered circuit with the same generator style as the GPU bridge bench.
            lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
            for layer in range(depth):
                for q in range(n):
                    lines.append(f"h q[{q}];")
                    lines.append(f"rz(0.{(layer + 1) % 9}{q % 9}) q[{q}];")
                for q in range(n - 1):
                    lines.append(f"cx q[{q}], q[{q + 1}];")
            lines.append("c = measure q;")
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            shots = 100
            reps = 5 if n <= 16 and not args.quick else 3
            cpu = timed_cli(cli, path, "local-statevector", shots, reps)
            gpu = timed_cli(cli, path, "local-gpu-statevector", shots, reps)
            report["benchmark"].append(
                {
                    "qubits": n,
                    "depth": depth,
                    "shots": shots,
                    "reps": reps,
                    "cpu_seconds": cpu,
                    "gpu_seconds": gpu,
                    "cpu_median_seconds": statistics.median(cpu),
                    "gpu_median_seconds": statistics.median(gpu),
                    "measured_gpu_speedup": statistics.median(cpu) / statistics.median(gpu),
                    "cpu_p95_seconds": percentile(cpu, 0.95),
                    "gpu_p95_seconds": percentile(gpu, 0.95),
                }
            )

    parity_ok = (
        report["parity"]["cases"] == 21
        and not report["parity"]["failures"]
        and report["parity"]["max_phase_l2"] <= 1e-9
        and report["parity"]["max_component_error"] <= 1e-9
    )
    counts_ok = bool(
        report["counts"]
        and report["counts"].get("total") == 1000
        and report["counts"].get("correlated")
        and report["counts"].get("backend") == "local-gpu-statevector"
    )
    refusals_ok = all(
        item["exit_code"] != 0 and item["typed"] for item in report["refusals"]
    )
    report["checks"] = {
        "parity_ok": parity_ok,
        "counts_ok": counts_ok,
        "refusals_ok": refusals_ok,
        "benchmark_rows": len(report["benchmark"]),
    }
    report["passed"] = parity_ok and counts_ok and refusals_ok and len(report["benchmark"]) == 4
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": report["passed"],
                "parity_cases": report["parity"]["cases"],
                "max_phase_l2": report["parity"]["max_phase_l2"],
                "max_component_error": report["parity"]["max_component_error"],
                "device": report["parity"].get("device_note"),
                "counts": report["counts"],
                "refusals": report["refusals"],
                "benchmark": [
                    {
                        "qubits": row["qubits"],
                        "cpu_median_seconds": row["cpu_median_seconds"],
                        "gpu_median_seconds": row["gpu_median_seconds"],
                        "measured_gpu_speedup": row["measured_gpu_speedup"],
                    }
                    for row in report["benchmark"]
                ],
            },
            indent=2,
        )
    )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
