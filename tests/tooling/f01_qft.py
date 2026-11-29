#!/usr/bin/env python3
"""F01 acceptance: CP, general QFT and inverse QFT against an independent DFT."""
from __future__ import annotations

import json
import math
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(ROOT / "tests" / "oracle"))
import oracle_v2 as oracle  # noqa: E402  (independent Python simulator + QFT generator)

CLI = ROOT / "target" / "debug" / ("qrt.exe" if sys.platform.startswith("win") else "qrt")


def run_vectors(cases: list[dict]) -> dict[str, np.ndarray]:
    payload = [{"id": c["id"], "qasm": oracle.qasm_for(c["n"], c["gates"])} for c in cases]
    with tempfile.TemporaryDirectory(prefix="qrt-f01-") as temp:
        path = Path(temp) / "corpus.json"
        path.write_text(json.dumps(payload), encoding="utf-8")
        completed = subprocess.run(
            [str(CLI), "oracle-statevectors", "--input", str(path), "--json"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=1200,
        )
    if completed.returncode != 0:
        raise RuntimeError(completed.stderr[-2000:])
    vectors = json.loads(completed.stdout)["data"]["vectors"]
    return {v["id"]: np.array([complex(re, im) for re, im in v["amplitudes"]], dtype=complex) for v in vectors}


def phase_canonical(matrix: np.ndarray) -> np.ndarray:
    flat = matrix.flatten()
    index = int(np.argmax(np.abs(flat) > 1e-9))
    phase = flat[index] / abs(flat[index])
    return matrix / phase


def main() -> int:
    failures = []
    max_qft = 0.0
    max_inverse = 0.0
    max_identity = 0.0
    cases = []
    for n in range(1, 9):
        for x in range(1 << n):
            prep = [{"name": "x", "targets": [q]} for q in range(n) if (x >> q) & 1]
            cases.append({"id": f"qft-{n}-{x}", "n": n, "gates": prep + oracle.qft_circuit_gates(n)})
            cases.append({"id": f"iqft-{n}-{x}", "n": n, "gates": prep + oracle.inverse_qft_circuit_gates(n)})
            cases.append({"id": f"qftiqft-{n}-{x}", "n": n, "gates": prep + oracle.qft_circuit_gates(n) + oracle.inverse_qft_circuit_gates(n)})
    vectors = run_vectors(cases)
    for n in range(1, 9):
        size = 1 << n
        U = np.zeros((size, size), dtype=complex)
        V = np.zeros((size, size), dtype=complex)
        W = np.zeros((size, size), dtype=complex)
        for x in range(size):
            U[:, x] = vectors[f"qft-{n}-{x}"]
            V[:, x] = vectors[f"iqft-{n}-{x}"]
            W[:, x] = vectors[f"qftiqft-{n}-{x}"]
        F = oracle.dft(n)
        error = float(np.max(np.abs(phase_canonical(U) - phase_canonical(F))))
        inv_error = float(np.max(np.abs(phase_canonical(V) - phase_canonical(F.conj().T))))
        identity_error = float(np.max(np.abs(phase_canonical(W) - np.eye(size))))
        max_qft = max(max_qft, error)
        max_inverse = max(max_inverse, inv_error)
        max_identity = max(max_identity, identity_error)
        if error > 1e-10:
            failures.append({"id": f"qft-{n}", "max_error": error})
        if inv_error > 1e-10:
            failures.append({"id": f"iqft-{n}", "max_error": inv_error})
        if identity_error > 1e-10:
            failures.append({"id": f"qftiqft-{n}", "max_error": identity_error})
        rng = np.random.default_rng(1000 + n)
        vector = rng.normal(size=size) + 1j * rng.normal(size=size)
        vector /= np.linalg.norm(vector)
        target = F @ vector
        actual = U @ vector
        overlap = np.vdot(target, actual)
        phase = overlap / abs(overlap)
        l2 = float(np.linalg.norm(actual * np.conj(phase) - target))
        if l2 > 1e-10:
            failures.append({"id": f"qft-random-{n}", "l2": l2})
    cp_failures = 0
    cp_cases = []
    rng = np.random.default_rng(77)
    for i in range(40):
        theta = float(rng.uniform(-2 * math.pi, 2 * math.pi))
        prep = [
            {"name": "x", "targets": [0]},
            {"name": "x", "targets": [1]},
        ]
        cp_cases.append({
            "id": f"cp-{i}", "n": 2,
            "gates": prep + [{"name": "cp", "targets": [0, 1], "angle": theta}],
            "_theta": theta,
        })
    cp_vectors = run_vectors(cp_cases)
    for case in cp_cases:
        expected = np.zeros(4, dtype=complex)
        expected[3] = np.exp(1j * case["_theta"])
        actual = cp_vectors[case["id"]]
        error = float(np.max(np.abs(phase_canonical(actual.reshape(-1, 1)) - phase_canonical(expected.reshape(-1, 1))))) if abs(actual[3]) > 1e-12 else 1.0
        if error > 1e-10:
            cp_failures += 1
            failures.append({"id": case["id"], "cp_error": error})
    report = {
        "schema": "qrt-f01/1",
        "ok": not failures,
        "qft_qubits": [1, 8],
        "max_qft_error": max_qft,
        "max_inverse_error": max_inverse,
        "max_qft_then_inverse_identity_error": max_identity,
        "cp_checks": len(cp_cases),
        "cp_failures": cp_failures,
        "convention": "little-endian qubit index; DFT F[y,x]=exp(2*pi*i*x*y/N)/sqrt(N) up to global phase",
        "failures": failures[:20],
    }
    out = ROOT / "artifacts" / "reports" / "f01_qft.json"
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
