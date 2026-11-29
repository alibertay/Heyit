#!/usr/bin/env python3
"""G11/G14 acceptance: actual RTX local GPU state-vector parity and refusal tests."""
from __future__ import annotations

import json
import math
import os
import random
import subprocess
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
GATES = ["h", "x", "y", "z", "s", "sdg", "t", "tdg"]
ROT = ["rx", "ry", "rz"]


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


def statevector(qasm_text: str, backend: str, temp: Path) -> np.ndarray:
    path = temp / "circuit.qasm"
    path.write_text(qasm_text, encoding="utf-8")
    completed = subprocess.run(
        [
            str(CLI), "--json", "--no-store", "run", str(path), "--statevector",
            "--seed", "1", "--backend", backend,
        ],
        cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600,
    )
    if completed.returncode != 0:
        raise AssertionError(f"{backend} statevector failed: {completed.stderr[-1200:]}")
    document = json.loads(completed.stdout)["data"]
    amplitudes = document["outcome"]["result"]["state_vector"]["amplitudes"]
    return np.array([complex(re, im) for re, im in amplitudes], dtype=complex), document


def phase_error(actual: np.ndarray, expected: np.ndarray) -> tuple[float, float, float]:
    inner = np.vdot(expected, actual)
    mag = abs(inner)
    if mag < 1e-12:
        return 1e9, 1e9, mag
    phase = inner / mag
    diff = actual * np.conj(phase) - expected
    return float(np.linalg.norm(diff)), float(np.max(np.abs(diff))), mag


def main() -> int:
    if not CLI.exists():
        raise SystemExit("build qrt first")
    failures = []
    max_l2 = 0.0
    max_component = 0.0
    device_note = ""
    checks = []
    rng = random.Random(20261128)
    with tempfile.TemporaryDirectory(prefix="qrt-gpu-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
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
                cpu, _ = statevector(text, "local-statevector", temp)
                gpu, document = statevector(text, "local-gpu-statevector", temp)
                l2, component, overlap = phase_error(gpu, cpu)
                max_l2 = max(max_l2, l2)
                max_component = max(max_component, component)
                notes = document["outcome"]["provenance"]["notes"]
                device_note = next((note for note in notes if "GPU device=" in note), device_note)
                if l2 > 1e-9 or component > 1e-9 or overlap < 1e-12:
                    failures.append({"id": f"gpu-parity-{n}-{case}", "l2": l2, "component": component})
        checks.append("cpu-gpu-f64-statevector-parity")

        bell = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""
        path = temp / "bell.qasm"
        path.write_text(bell, encoding="utf-8")
        counts_run = subprocess.run(
            [str(CLI), "--json", "--no-store", "run", str(path), "--shots", "1000", "--seed", "42", "--backend", "local-gpu-statevector"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=300,
        )
        if counts_run.returncode != 0:
            failures.append({"id": "gpu-counts", "error": counts_run.stderr[-1000:]})
        else:
            data = json.loads(counts_run.stdout)["data"]
            counts = data["outcome"]["result"]["counts"]["counts"]
            if sum(counts.values()) != 1000 or not set(counts) <= {"00", "11"}:
                failures.append({"id": "gpu-counts-values", "counts": counts})
            provenance = data["outcome"]["provenance"]
            if provenance["selected_backend"] != "local-gpu-statevector" or "NVIDIA" not in str(provenance["notes"]):
                failures.append({"id": "gpu-provenance", "provenance": provenance})
        checks.append("gpu-bell-counts")

        dynamic = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
c[0] = measure q[0];
if (c[0] == 1) x q[1];
c[1] = measure q[1];
"""
        path.write_text(dynamic, encoding="utf-8")
        rejected = subprocess.run(
            [str(CLI), "--json", "--no-store", "run", str(path), "--shots", "10", "--backend", "local-gpu-statevector"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        if rejected.returncode == 0:
            failures.append({"id": "gpu-dynamic-not-rejected"})
        checks.append("gpu-dynamic-rejected")

        huge = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[25] q;\nbit[25] c;\nh q[0];\nc = measure q;\n"
        path.write_text(huge, encoding="utf-8")
        rejected = subprocess.run(
            [str(CLI), "--json", "--no-store", "run", str(path), "--shots", "10", "--backend", "local-gpu-statevector"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        if rejected.returncode == 0:
            failures.append({"id": "gpu-qubit-cap-not-rejected"})
        checks.append("gpu-cap-rejected")

    report = {
        "schema": "qrt-gpu-parity/1",
        "ok": not failures,
        "checks": checks,
        "max_phase_l2": max_l2,
        "max_component_error": max_component,
        "device": device_note,
        "tolerance": {"f64_phase_l2": 1e-9, "max_component": 1e-9},
        "failures": failures,
    }
    out = ROOT / "artifacts" / "reports" / "gpu_parity.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
