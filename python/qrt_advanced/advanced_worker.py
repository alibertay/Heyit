#!/usr/bin/env python3
"""Pinned Qiskit Aer bridge for statevector/counts/expectation, noise and MPS.

Reads one JSON request from stdin and writes one JSON response. No network,
credentials, provider calls or arbitrary code execution.
"""
from __future__ import annotations

import json
import sys

import numpy as np
import qiskit
import qiskit_aer
from qiskit import qasm3
from qiskit.quantum_info import SparsePauliOp, Statevector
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


def merge_counts(counts):
    if isinstance(counts, list):
        merged = {}
        for item in counts:
            for key, value in item.items():
                merged[key] = merged.get(key, 0) + value
        return merged
    return counts


def aer_statevector(simulator, circuit, seed):
    prepared = circuit.copy()
    prepared.save_statevector("qrt_statevector")
    result = simulator.run(prepared, shots=1, seed_simulator=seed).result()
    vector = np.asarray(result.data()["qrt_statevector"], dtype=complex)
    return vector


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
        metadata = {
            "engine": "qiskit-aer",
            "qiskit_version": qiskit.__version__,
            "qiskit_aer_version": qiskit_aer.__version__,
            "qasm_dialect": "OpenQASM 3.0 imported by qiskit.qasm3",
        }
        response = {"ok": True}
        if mode in {"noise", "mps"}:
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
                metadata.update(
                    {
                        "method": "aer_statevector_noise",
                        "noise_model": model_name,
                        "parameter": p,
                        "note": "simulated noise; not calibrated hardware",
                    }
                )
            else:
                bond = int(options.get("max_bond_dimension", "64"))
                threshold = float(options.get("truncation_threshold", "1e-10"))
                if bond < 1 or bond > 4096:
                    raise ValueError("max_bond_dimension outside safe range")
                simulator = AerSimulator(
                    method="matrix_product_state",
                    matrix_product_state_max_bond_dimension=bond,
                    matrix_product_state_truncation_threshold=threshold,
                )
                metadata.update(
                    {
                        "method": "aer_matrix_product_state",
                        "max_bond_dimension": bond,
                        "truncation_threshold": threshold,
                        "note": "approximate MPS backend; no global error guarantee",
                    }
                )
            result = simulator.run(circuit, shots=shots, seed_simulator=seed).result()
            counts = merge_counts(result.get_counts())
            metadata["shots"] = sum(counts.values())
            response["counts"] = counts
        elif mode == "aer_statevector_counts":
            simulator = AerSimulator(method="statevector")
            result = simulator.run(circuit, shots=shots, seed_simulator=seed).result()
            counts = merge_counts(result.get_counts())
            metadata.update(
                {
                    "method": "aer_statevector",
                    "result_kind": "counts",
                    "shots": sum(counts.values()),
                    "note": "exact local statevector sampling; not hardware",
                }
            )
            response["counts"] = counts
        elif mode == "aer_statevector":
            simulator = AerSimulator(method="statevector")
            vector = aer_statevector(simulator, circuit, seed)
            amplitudes = [[float(value.real), float(value.imag)] for value in vector]
            metadata.update(
                {
                    "method": "aer_statevector",
                    "result_kind": "state_vector",
                    "amplitudes": len(amplitudes),
                    "norm": float(np.linalg.norm(vector)),
                    "note": "exact local statevector; not hardware",
                }
            )
            response["statevector"] = amplitudes
        elif mode == "aer_statevector_expectation":
            terms = request.get("observable") or []
            if not terms:
                raise ValueError("observable terms are required")
            simulator = AerSimulator(method="statevector")
            vector = aer_statevector(simulator, circuit, seed)
            state = Statevector(vector)
            # QRT Pauli labels are indexed by qubit 0 first. Qiskit's Pauli
            # label convention is little-endian, so reverse the per-term string.
            qiskit_terms = [
                ("".join(reversed(str(term["paulis"]))), float(term["coefficient"]))
                for term in terms
            ]
            operator = SparsePauliOp.from_list(qiskit_terms)
            value = complex(state.expectation_value(operator))
            if abs(value.imag) > 1e-8:
                raise ValueError("expectation imaginary component exceeds tolerance")
            metadata.update(
                {
                    "method": "aer_statevector_expectation",
                    "result_kind": "expectation",
                    "terms": len(qiskit_terms),
                    "norm": float(np.linalg.norm(vector)),
                    "note": "exact contraction of Aer statevector with observable; not hardware",
                }
            )
            response["expectation"] = float(value.real)
        else:
            raise ValueError(f"unknown mode {mode}")
        metadata["shots_requested"] = shots
        response["metadata"] = metadata
        print(json.dumps(response))
        return 0
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
