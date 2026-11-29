#!/usr/bin/env python3
"""N01/N09 competitive CPU baseline: QRT vs Qiskit Aer and Stim.

Parity/correctness is established by the independent oracle; this script records
same-scope timing observations, including cases where competitors win.
"""
from __future__ import annotations

import json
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
CLI = ROOT / "target" / "debug" / "qrt.exe"
if not CLI.exists():
    CLI = ROOT / "target" / "debug" / "qrt"


def random_circuit(n: int, depth: int) -> str:
    rng = np.random.default_rng(1000 + n + depth)
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
    for _ in range(depth):
        for q in range(n):
            lines.append(f"h q[{q}];")
            lines.append(f"rz({float(rng.uniform(-3, 3)):.12g}) q[{q}];")
        for q in range(n - 1):
            lines.append(f"cx q[{q}], q[{q + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def qiskit_circuit(n: int, depth: int) -> QuantumCircuit:
    rng = np.random.default_rng(1000 + n + depth)
    qc = QuantumCircuit(n, n)
    for _ in range(depth):
        for q in range(n):
            qc.h(q)
            qc.rz(float(rng.uniform(-3, 3)), q)
        for q in range(n - 1):
            qc.cx(q, q + 1)
    qc.measure(range(n), range(n))
    return qc


def time_qrt(path: Path, backend: str, shots: int, reps: int) -> list[float]:
    for _ in range(1):
        subprocess.run([str(CLI), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend], cwd=str(ROOT), capture_output=True, timeout=600)
    values = []
    for _ in range(reps):
        start = time.perf_counter()
        result = subprocess.run([str(CLI), "--json", "--no-store", "run", str(path), "--shots", str(shots), "--seed", "42", "--backend", backend], cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        if result.returncode != 0:
            raise RuntimeError(result.stderr[-1000:])
        values.append(time.perf_counter() - start)
    return values


def main() -> int:
    report = {"schema": "qrt-competitive-cpu/1", "runs": [], "limitations": [
        "QRT timings include CLI process startup and JSON output; Aer/Stim timings are in-process.",
        "Same source circuit semantics; QRT uses native Rust, competitors use their native engines.",
        "No requirement to beat competitors; negative results retained.",
        "Laptop power/thermal state uncontrolled.",
    ]}
    simulator = AerSimulator(method="statevector")
    with tempfile.TemporaryDirectory(prefix="qrt-cpu-bench-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        for n in [8, 12, 16, 20]:
            depth = 4 if n >= 16 else 8
            qasm = random_circuit(n, depth)
            path = temp / f"n{n}.qasm"
            path.write_text(qasm, encoding="utf-8")
            reps = 3 if n >= 16 else 5
            qrt = time_qrt(path, "local-statevector", 1000, reps)
            qc = qiskit_circuit(n, depth)
            compiled = transpile(qc, simulator, optimization_level=0)
            # warmup
            simulator.run(compiled, shots=1000, seed_simulator=42).result()
            aer = []
            for _ in range(reps):
                start = time.perf_counter()
                simulator.run(compiled, shots=1000, seed_simulator=42).result()
                aer.append(time.perf_counter() - start)
            report["runs"].append({
                "qubits": n, "depth": depth, "shots": 1000, "reps": reps,
                "qrt_seconds": qrt, "qiskit_aer_seconds": aer,
                "qrt_median": statistics.median(qrt),
                "aer_median": statistics.median(aer),
                "qrt_vs_aer_ratio": statistics.median(qrt) / statistics.median(aer),
            })
        # Stabilizer comparison with Stim.
        for n in [16, 32, 64, 100]:
            lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
            lines += ["h q[0];"] + [f"cx q[{q-1}], q[{q}];" for q in range(1, n)] + ["c = measure q;"]
            path = temp / f"ghz{n}.qasm"
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            qrt = time_qrt(path, "local-stabilizer", 10, 5)
            circuit = stim.Circuit("H 0\n" + "\n".join(f"CX {q-1} {q}" for q in range(1, n)) + "\n" + "\n".join(f"M {q}" for q in range(n)))
            stim_times = []
            for _ in range(5):
                start = time.perf_counter()
                sampler = circuit.compile_sampler()
                sampler.sample(10)
                stim_times.append(time.perf_counter() - start)
            report["runs"].append({
                "qubits": n, "circuit": "ghz", "shots": 10,
                "qrt_stabilizer_seconds": qrt, "stim_seconds": stim_times,
                "qrt_median": statistics.median(qrt),
                "stim_median": statistics.median(stim_times),
                "qrt_vs_stim_ratio": statistics.median(qrt) / statistics.median(stim_times),
            })
    out = ROOT / "artifacts" / "benchmarks" / "raw" / "cpu_competitive_v2.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    summary = ROOT / "artifacts" / "benchmarks" / "summary" / "cpu_competitive_v2.json"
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
