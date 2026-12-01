#!/usr/bin/env python3
"""Deterministic toy QAOA benchmark for one MaxCut edge.

The ansatz is depth-1 QAOA on |++>: RZZ(2*gamma) followed by RX(2*beta) on each
qubit. The exact statevector estimator is used, so this is a small reference
benchmark of the public runtime path, not a claim of quantum advantage.
"""
from __future__ import annotations

import json
import math
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNTIME = ROOT / "target" / "debug" / ("qrt.exe" if sys.platform == "win32" else "qrt")
if not RUNTIME.exists():
    RUNTIME = ROOT / "target" / "release" / ("qrt.exe" if sys.platform == "win32" else "qrt")
QASM = """OPENQASM 3.0;
include "stdgates.inc";
input float beta;
input float gamma;
qubit[2] q;
h q[0];
h q[1];
cx q[0], q[1];
rz(2 * gamma) q[1];
cx q[0], q[1];
rx(2 * beta) q[0];
rx(2 * beta) q[1];
"""


def energy(beta: float, gamma: float) -> float:
    with tempfile.TemporaryDirectory(prefix="qrt-qaoa-") as temp:
        path = Path(temp) / "qaoa.qasm"
        path.write_text(QASM, encoding="utf-8")
        completed = subprocess.run(
            [
                str(RUNTIME),
                "--json",
                "--no-store",
                "estimate",
                str(path),
                "--observable",
                "ZZ",
                "--param",
                f"beta={beta:.17g}",
                "--param",
                f"gamma={gamma:.17g}",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
    if completed.returncode != 0:
        raise SystemExit(completed.stderr[-1000:])
    document = json.loads(completed.stdout)
    expectation = document["data"]["outcome"]["result"]["expectation"]
    assert expectation["exact"] is True
    return 0.5 * expectation["value"]


def main() -> int:
    if not RUNTIME.exists():
        raise SystemExit("build the qrt CLI first: cargo build -p qrt-cli")
    best = (2.0, 0.0, 0.0)
    steps = 9
    for beta_index in range(steps):
        beta = math.pi / 2 * beta_index / (steps - 1)
        for gamma_index in range(steps):
            gamma = math.pi / 2 * gamma_index / (steps - 1)
            value = energy(beta, gamma)
            if value < best[0]:
                best = (value, beta, gamma)
    optimum = -0.5
    print(f"grid={steps}x{steps} best_energy={best[0]:.12f} beta={best[1]:.12f} gamma={best[2]:.12f}")
    print(f"exact_reference={optimum:.12f} error={abs(best[0] - optimum):.3e}")
    if abs(best[0] - optimum) > 1e-9:
        raise SystemExit("QAOA toy benchmark did not reach the exact reference minimum")
    print("QAOA toy benchmark completed with exact-reference agreement.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
