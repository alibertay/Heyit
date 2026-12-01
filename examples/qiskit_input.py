#!/usr/bin/env python3
"""Qiskit circuit ingestion through the public QRT Python SDK.

Requires an installed ``qrt`` wheel and optional Qiskit:

    python -m maturin build --release --out dist
    python -m pip install dist/qrt_runtime-*.whl qiskit

The base wheel and CPU CLI never require Qiskit.
"""
from __future__ import annotations

import sys


def main() -> int:
    try:
        from qiskit import QuantumCircuit
    except ImportError:
        print("Qiskit is not installed in this interpreter; install qiskit or use OpenQASM input.")
        return 2
    try:
        from qrt import Runtime, circuit_from_qiskit
    except ImportError:
        print("The qrt wheel is not installed in this interpreter; build or install dist/qrt_runtime-*.whl.")
        return 2

    circuit = QuantumCircuit(2, 2)
    circuit.h(0)
    circuit.cx(0, 1)
    circuit.measure([0, 1], [0, 1])
    qrt_circuit = circuit_from_qiskit(circuit)
    result = Runtime.local().sample(qrt_circuit, shots=512, seed=7)
    if not set(result.counts) <= {"00", "11"}:
        raise SystemExit(f"unexpected Bell support: {result.counts}")
    print(f"qiskit-input backend={result.backend} counts={dict(sorted(result.counts.items()))}")
    print(f"plan_hash={result.provenance.plan_hash}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
