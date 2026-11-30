#!/usr/bin/env python3
"""E05 final competitive CPU benchmark on a release build.

Records same-scope observations for QRT release CLI vs Qiskit Aer/Stim and
release kernel-mode timings for scalar/SSE2/AVX2/assembly under one thread.
Competitor timings are in-process; QRT CLI timings include process startup and
JSON serialization. Negative results are retained. No result is fabricated.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import numpy as np
import stim
from qiskit import QuantumCircuit, transpile
from qiskit_aer import AerSimulator

ROOT = Path(__file__).resolve().parent.parent.parent
DEFAULT_OUTPUT = ROOT / "artifacts" / "benchmarks" / "final_v2" / "raw" / "competitive_cpu.json"


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int(round((len(ordered) - 1) * fraction))))
    return ordered[index]


def random_layered_qasm(n: int, depth: int, seed: int) -> str:
    rng = np.random.default_rng(seed)
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
    for _ in range(depth):
        for q in range(n):
            lines.append(f"h q[{q}];")
            lines.append(f"rz({float(rng.uniform(-3, 3)):.12g}) q[{q}];")
        for q in range(n - 1):
            lines.append(f"cx q[{q}], q[{q + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def random_layered_qiskit(n: int, depth: int, seed: int) -> QuantumCircuit:
    rng = np.random.default_rng(seed)
    circuit = QuantumCircuit(n, n)
    for _ in range(depth):
        for q in range(n):
            circuit.h(q)
            circuit.rz(float(rng.uniform(-3, 3)), q)
        for q in range(n - 1):
            circuit.cx(q, q + 1)
    circuit.measure(range(n), range(n))
    return circuit


def run_command(argv: list[str], env: dict[str, str] | None = None, timeout: int = 900) -> dict:
    started = time.perf_counter()
    completed = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
    )
    return {
        "command": argv,
        "exit_code": completed.returncode,
        "seconds": time.perf_counter() - started,
        "stdout_tail": completed.stdout[-2000:],
        "stderr_tail": completed.stderr[-2000:],
    }


def time_qrt_cli(cli: Path, path: Path, backend: str, shots: int, reps: int, warmups: int = 1) -> dict:
    base = [str(cli), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend]
    warmup_runs = []
    for _ in range(warmups):
        warmup_runs.append(run_command(base))
        if warmup_runs[-1]["exit_code"] != 0:
            raise RuntimeError(f"QRT warmup failed: {warmup_runs[-1]['stderr_tail']}")
    times = []
    for _ in range(reps):
        record = run_command(base)
        if record["exit_code"] != 0:
            raise RuntimeError(f"QRT run failed: {record['stderr_tail']}")
        times.append(record["seconds"])
    return {"seconds": times, "median": statistics.median(times), "p95": percentile(times, 0.95), "warmups": len(warmup_runs)}


def time_aer(simulator: AerSimulator, circuit: QuantumCircuit, shots: int, reps: int, seed: int = 42, warmups: int = 1) -> dict:
    for _ in range(warmups):
        simulator.run(circuit, shots=shots, seed_simulator=seed).result()
    times = []
    for _ in range(reps):
        started = time.perf_counter()
        simulator.run(circuit, shots=shots, seed_simulator=seed).result()
        times.append(time.perf_counter() - started)
    return {"seconds": times, "median": statistics.median(times), "p95": percentile(times, 0.95), "warmups": warmups}


def ghz_qasm(n: int) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;", "h q[0];"]
    lines += [f"cx q[{q - 1}], q[{q}];" for q in range(1, n)]
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def ghz_stim(n: int) -> stim.Circuit:
    return stim.Circuit(
        "\n".join(
            ["H 0"] + [f"CX {q - 1} {q}" for q in range(1, n)] + [f"M {q}" for q in range(n)]
        )
    )


def stim_sample(circuit: stim.Circuit, shots: int, reps: int, seed: int = 42) -> dict:
    sampler = circuit.compile_sampler(seed=seed)
    sampler.sample(shots)
    times = []
    for _ in range(reps):
        started = time.perf_counter()
        sampler = circuit.compile_sampler(seed=seed)
        sampler.sample(shots)
        times.append(time.perf_counter() - started)
    return {"seconds": times, "median": statistics.median(times), "p95": percentile(times, 0.95), "warmups": 1}


def kernel_modes(example: Path, qubits: int, gate: str, kernels: list[str], reps: int) -> list[dict]:
    records = []
    environment = os.environ.copy()
    environment["QRT_SIM_THREADS"] = "1"
    for kernel in kernels:
        argv = [
            str(example),
            "--mode",
            "bench",
            "--qubits",
            str(qubits),
            "--gate",
            gate,
            "--kernel",
            kernel,
            "--repeats",
            str(reps),
            "--seed",
            "42",
        ]
        record = run_command(argv, env=environment)
        payload = None
        if record["exit_code"] == 0:
            payload = json.loads(record["stdout_tail"].strip().splitlines()[-1])
        records.append(
            {
                "kernel": kernel,
                "qubits": qubits,
                "gate": gate,
                "threads": 1,
                "reps": reps,
                "exit_code": record["exit_code"],
                "payload": payload,
                "stderr_tail": record["stderr_tail"],
            }
        )
    return records


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", default=str(ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")))
    parser.add_argument("--cpu-bench", default=str(ROOT / "target" / "release" / "examples" / ("cpu_bench.exe" if os.name == "nt" else "cpu_bench")))
    parser.add_argument("--output", default=str(DEFAULT_OUTPUT))
    parser.add_argument("--quick", action="store_true")
    args = parser.parse_args()
    cli = Path(args.cli)
    example = Path(args.cpu_bench)
    if not cli.exists():
        raise SystemExit(f"release CLI missing: {cli}")
    if not example.exists():
        raise SystemExit(f"release cpu_bench example missing: {example}")
    report: dict = {
        "schema": "qrt-final-competitive/1",
        "generated_unix": int(time.time()),
        "environment": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "processor": platform.processor(),
            "logical_cpus": os.cpu_count(),
            "python": platform.python_version(),
            "numpy": np.__version__,
            "stim": stim.__version__,
            "qiskit": __import__("qiskit").__version__,
            "qiskit_aer": __import__("qiskit_aer").__version__,
            "cli": str(cli.relative_to(ROOT)) if cli.is_relative_to(ROOT) else str(cli),
        },
        "protocol": {
            "seed": 42,
            "statevector_workload": "layered H/RZ/CX random circuit, terminal measurement",
            "statevector_shots": 1000,
            "stabilizer_workload": "GHZ Clifford, terminal measurement",
            "stabilizer_shots": 10,
            "warmups": 1,
            "reps_statevector": 5 if not args.quick else 3,
            "reps_statevector_large": 3,
            "reps_stabilizer": 5 if not args.quick else 3,
            "kernel_reps": 7 if not args.quick else 3,
            "threads_default": "QRT defaults; explicit 1 for kernel-mode comparison",
        },
        "statevector": [],
        "stabilizer": [],
        "kernel_modes": [],
        "limitations": [
            "QRT CLI timings include process startup and JSON output; Aer/Stim timings are in-process engine timings.",
            "Same source circuit semantics, precision (complex128 for QRT/Aer) and shot counts; timing scopes are not identical.",
            "Laptop power/thermal state is uncontrolled; medians are local observations, not universal claims.",
            "No requirement to beat competitors; this file intentionally retains regressions and negative results.",
        ],
    }
    aer = AerSimulator(method="statevector")

    with tempfile.TemporaryDirectory(prefix="qrt-final-comp-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp_path = Path(temp)
        for n in (8, 12, 16, 20):
            depth = 8 if n <= 12 else 4
            seed = 1000 + n + depth
            path = temp_path / f"statevector_{n}q.qasm"
            path.write_text(random_layered_qasm(n, depth, seed), encoding="utf-8")
            reps = report["protocol"]["reps_statevector"] if n < 16 else report["protocol"]["reps_statevector_large"]
            qrt = time_qrt_cli(cli, path, "local-statevector", 1000, reps)
            circuit = transpile(random_layered_qiskit(n, depth, seed), aer, optimization_level=0)
            competitor = time_aer(aer, circuit, 1000, reps)
            report["statevector"].append(
                {
                    "qubits": n,
                    "depth": depth,
                    "seed": seed,
                    "shots": 1000,
                    "reps": reps,
                    "qrt": qrt,
                    "qiskit_aer": competitor,
                    "qrt_over_aer": qrt["median"] / competitor["median"],
                }
            )

        for n in (16, 32, 64, 100):
            path = temp_path / f"ghz_{n}q.qasm"
            path.write_text(ghz_qasm(n), encoding="utf-8")
            reps = report["protocol"]["reps_stabilizer"]
            qrt = time_qrt_cli(cli, path, "local-stabilizer", 10, reps)
            competitor = stim_sample(ghz_stim(n), 10, reps)
            report["stabilizer"].append(
                {
                    "qubits": n,
                    "circuit": "ghz",
                    "shots": 10,
                    "reps": reps,
                    "qrt": qrt,
                    "stim": competitor,
                    "qrt_over_stim": qrt["median"] / competitor["median"],
                }
            )

    kernels = ["scalar", "sse2", "avx2", "asm_sse2"]
    for qubits, gate in ((20, "1q"), (20, "2q"), (24, "1q"), (24, "2q")):
        report["kernel_modes"].extend(
            kernel_modes(example, qubits, gate, kernels, report["protocol"]["kernel_reps"])
        )

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    summary = {
        "schema": report["schema"],
        "output": str(output.relative_to(ROOT)),
        "statevector": [
            {
                "qubits": row["qubits"],
                "qrt_median_s": row["qrt"]["median"],
                "aer_median_s": row["qiskit_aer"]["median"],
                "qrt_over_aer": row["qrt_over_aer"],
            }
            for row in report["statevector"]
        ],
        "stabilizer": [
            {
                "qubits": row["qubits"],
                "qrt_median_s": row["qrt"]["median"],
                "stim_median_s": row["stim"]["median"],
                "qrt_over_stim": row["qrt_over_stim"],
            }
            for row in report["stabilizer"]
        ],
        "kernel_modes": [
            {
                "kernel": row["kernel"],
                "qubits": row["qubits"],
                "gate": row["gate"],
                "median_ms": (row["payload"] or {}).get("median_ms"),
                "exit_code": row["exit_code"],
            }
            for row in report["kernel_modes"]
        ],
        "ok": all(
            row["exit_code"] == 0 for row in report["kernel_modes"]
        )
        and bool(report["statevector"])
        and bool(report["stabilizer"]),
    }
    summary_path = ROOT / "artifacts" / "benchmarks" / "final_v2" / "summary" / "competitive_cpu.json"
    summary_path.parent.mkdir(parents=True, exist_ok=True)
    summary_path.write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return 0 if summary["ok"] else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
