#!/usr/bin/env python3
"""Deterministic one-parameter VQE example for H = 0.5 Z + 0.5 X.

Uses the QRT Python SDK when installed; otherwise falls back to the local CLI's
exact state-vector estimator. The ansatz is Ry(theta)|0>, and the parameter-shift
rule gives the exact gradient for this one-parameter circuit.
"""
from __future__ import annotations

import json
import math
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QASM = """OPENQASM 3.0;
include "stdgates.inc";
input float theta;
qubit[1] q;
ry(theta) q[0];
"""
OBSERVABLE = "0.5*Z+0.5*X"


def expected(theta: float) -> float:
    return 0.5 * math.cos(theta) + 0.5 * math.sin(theta)


def exact_via_sdk(theta: float) -> float:
    from qrt import Circuit, Runtime  # type: ignore

    runtime = Runtime.local()
    circuit = Circuit.from_qasm(QASM)
    result = runtime.expect(circuit, OBSERVABLE, parameters={"theta": theta})
    return result.value


def exact_via_cli(theta: float) -> float:
    binary = ROOT / "target" / "debug" / "qrt"
    if not binary.exists():
        binary = ROOT / "target" / "debug" / "qrt.exe"
    if not binary.exists():
        raise SystemExit("build target/debug/qrt or install the Python SDK wheel")
    with tempfile.TemporaryDirectory(prefix="qrt-vqe-") as temp:
        path = Path(temp) / "ansatz.qasm"
        path.write_text(QASM, encoding="utf-8")
        completed = subprocess.run(
            [
                str(binary),
                "--json",
                "estimate",
                str(path),
                "--observable",
                OBSERVABLE,
                "--param",
                f"theta={theta:.17g}",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
    if completed.returncode != 0:
        raise RuntimeError(completed.stderr[-1000:])
    document = json.loads(completed.stdout)
    return document["data"]["outcome"]["result"]["expectation"]["value"]


def main() -> None:
    try:
        import qrt  # type: ignore  # noqa: F401

        expect = exact_via_sdk
        backend = "python-sdk"
    except Exception:
        expect = exact_via_cli
        backend = "cli-exact"
    theta = 0.0
    learning_rate = 0.2
    print(f"backend={backend} initial_theta={theta:.6f}")
    for iteration in range(26):
        value = expect(theta)
        if iteration == 25:
            print(f"final theta={theta:.9f} expectation={value:.12f} exact_ref={expected(theta):.12f}")
            break
        plus = expect(theta + math.pi / 2)
        minus = expect(theta - math.pi / 2)
        gradient = (plus - minus) / 2.0
        theta -= learning_rate * gradient
        print(
            f"iter={iteration:02d} theta={theta:.9f} E={value:.12f} gradient={gradient:.9f}"
        )
    minimum = -math.sqrt(0.5**2 + 0.5**2)
    final = expect(theta)
    print(f"final={final:.12f} exact_minimum={minimum:.12f} gap={final - minimum:.6f}")
    if abs(final - expected(theta)) > 1e-9:
        raise SystemExit("final expectation disagrees with exact reference")
    if final > -0.5:
        raise SystemExit("VQE example failed to improve the expectation")
    print("VQE example completed with exact-reference agreement.")


if __name__ == "__main__":
    main()
