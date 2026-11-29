#!/usr/bin/env python3
"""Pinned Qiskit Aer bridge for noise and MPS simulations.

Reads one JSON request from stdin and writes one JSON response. No network,
credentials, provider calls or arbitrary code execution.
"""
from __future__ import annotations

import json
import sys

from qiskit import qasm3
from qiskit_aer import AerSimulator
from qiskit_aer.noise import NoiseModel, amplitude_damping_error, depolarizing_error, pauli_error


def one_qubit_error(model: str, parameter: float):
    if model == "bit_flip":
        return pauli_error([("X", parameter), ("I", 1.0 - parameter)])
    if model == "phase_flip":
        return pauli_error([("Z", parameter), ("I", 1.0 - parameter)])
    if model == "depolarizing":
        return depolarizing_error(parameter, 1)
    if model == "amplitude_damping":
        return amplitude_damping_error(parameter)
    raise ValueError(f"unknown noise model {model}")


def main() -> int:
    try:
        request = json.load(sys.stdin)
        mode = request["mode"]
        qasm = request["qasm"]
        shots = int(request["shots"])
        seed = int(request["seed"])
        options = request.get("options", {})
        if shots < 1 or shots > 10_000_000:
            raise ValueError("shots outside safe range")
        circuit = qasm3.loads(qasm)
        if mode == "noise":
            model_name = options.get("noise_model", "depolarizing")
            p = float(options.get("p", options.get("gamma", 0.01)))
            if not (0.0 <= p <= 1.0):
                raise ValueError("noise parameter must be in [0,1]")
            noise = NoiseModel()
            error = one_qubit_error(model_name, p)
            noise.add_all_qubit_quantum_error(
                error,
                ["id", "h", "x", "y", "z", "s", "sdg", "t", "tdg", "rx", "ry", "rz"],
            )
            if model_name == "depolarizing":
                noise.add_all_qubit_quantum_error(
                    depolarizing_error(p, 2), ["cx", "cz", "swap"]
                )
            simulator = AerSimulator(method="statevector", noise_model=noise)
            method = "aer_statevector_noise"
            metadata = {
                "engine": "qiskit-aer",
                "method": method,
                "noise_model": model_name,
                "parameter": p,
                "note": "simulated noise; not calibrated hardware",
            }
        elif mode == "mps":
            bond = int(options.get("max_bond_dimension", "64"))
            threshold = float(options.get("truncation_threshold", "1e-10"))
            if bond < 1 or bond > 4096:
                raise ValueError("max_bond_dimension outside safe range")
            simulator = AerSimulator(
                method="matrix_product_state",
                matrix_product_state_max_bond_dimension=bond,
                matrix_product_state_truncation_threshold=threshold,
            )
            method = "aer_matrix_product_state"
            metadata = {
                "engine": "qiskit-aer",
                "method": method,
                "max_bond_dimension": bond,
                "truncation_threshold": threshold,
                "note": "approximate MPS backend; no global error guarantee",
            }
        else:
            raise ValueError(f"unknown mode {mode}")
        result = simulator.run(circuit, shots=shots, seed_simulator=seed).result()
        counts = result.get_counts()
        if isinstance(counts, list):
            merged = {}
            for item in counts:
                merged.update(item)
            counts = merged
        metadata["shots"] = sum(counts.values())
        print(json.dumps({"ok": True, "counts": counts, "metadata": metadata}))
        return 0
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
