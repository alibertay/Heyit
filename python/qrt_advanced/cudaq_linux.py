#!/usr/bin/env python3
"""CUDA-Q local-target worker executed by the configured Linux interpreter.

The request format is the bounded QRT bridge schema. Only explicit terminal
counts on the qpp-cpu or nvidia CUDA-Q targets are supported; unsupported
gates, mid-circuit operations and classical control are rejected.
"""
from __future__ import annotations

import json
import platform
import sys
import warnings

warnings.filterwarnings("ignore")

GATES_1Q = {"id", "x", "y", "z", "h", "s", "sdg", "t", "tdg"}
GATES_1Q_PARAM = {"rx", "ry", "rz"}
GATES_2Q = {"cx", "cz", "swap"}
TARGETS = {"qpp-cpu", "nvidia"}


def failure(message: str) -> int:
    print(json.dumps({"ok": False, "error": message}))
    return 1


def bounded_int(value, name: str, low: int, high: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(f"{name} must be an integer")
    if value < low or value > high:
        raise ValueError(f"{name} is outside [{low}, {high}]")
    return value


def bounded_float(value, name: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f"{name} must be numeric")
    value = float(value)
    if value != value or value in (float("inf"), float("-inf")):
        raise ValueError(f"{name} must be finite")
    return value


def apply_gate(kernel, qubits, qubit_count, op) -> None:
    if not isinstance(op, dict):
        raise ValueError("operation must be an object")
    gate = str(op.get("gate", ""))
    targets = op.get("targets") or []
    params = op.get("params") or []
    if not isinstance(targets, list) or not targets:
        raise ValueError("operation targets are required")
    for index in targets:
        bounded_int(index, "target", 0, qubit_count - 1)
    if gate in GATES_1Q:
        if len(targets) != 1 or params:
            raise ValueError(f"gate {gate} expects one target and no parameters")
        getattr(kernel, gate)(qubits[targets[0]])
    elif gate in GATES_1Q_PARAM:
        if len(targets) != 1 or len(params) != 1:
            raise ValueError(f"gate {gate} expects one target and one parameter")
        getattr(kernel, gate)(bounded_float(params[0], "angle"), qubits[targets[0]])
    elif gate in GATES_2Q:
        if len(targets) != 2 or params:
            raise ValueError(f"gate {gate} expects two targets and no parameters")
        getattr(kernel, gate)(qubits[targets[0]], qubits[targets[1]])
    else:
        raise ValueError(f"gate {gate} is not supported by the CUDA-Q counts bridge")


def bridge_status() -> dict:
    import cudaq

    return {
        "ok": True,
        "metadata": {
            "engine": "cudaq",
            "cudaq_version": str(cudaq.__version__),
            "python": sys.version.split()[0],
            "platform": platform.platform(),
            "targets": sorted(TARGETS),
            "note": "import-only status; target execution is exercised separately",
        },
    }


def run_counts(request) -> dict:
    import cudaq

    qubits_count = bounded_int(request.get("qubits"), "qubits", 1, 28)
    clbits = bounded_int(request.get("clbits"), "clbits", 1, 64)
    shots = bounded_int(request.get("shots"), "shots", 1, 1_000_000)
    seed = request.get("seed")
    target = str(request.get("target") or "qpp-cpu")
    if target not in TARGETS:
        raise ValueError(f"target {target} is not in the certified CUDA-Q set {sorted(TARGETS)}")
    operations = request.get("ops")
    measurements = request.get("measurements")
    if not isinstance(operations, list) or not operations:
        raise ValueError("operations are required")
    if not isinstance(measurements, list) or not measurements:
        raise ValueError("terminal measurements are required")
    if target == "nvidia":
        cudaq.set_target(target, option="fp64")
    else:
        cudaq.set_target(target)
    seed_applied = False
    seed_value = None
    if seed is not None:
        seed_value = bounded_int(seed, "seed", 0, 2**64 - 1) & 0xFFFFFFFF
        if hasattr(cudaq, "set_random_seed"):
            cudaq.set_random_seed(seed_value)
            seed_applied = True
    kernel = cudaq.make_kernel()
    qubits = kernel.qalloc(qubits_count)
    for op in operations:
        apply_gate(kernel, qubits, qubits_count, op)
    mapped_measurements = []
    for item in measurements:
        if not isinstance(item, list) or len(item) != 2:
            raise ValueError("measurements must be [qubit, clbit] pairs")
        qubit = bounded_int(item[0], "measurement qubit", 0, qubits_count - 1)
        clbit = bounded_int(item[1], "measurement clbit", 0, clbits - 1)
        if clbit in {pair[1] for pair in mapped_measurements}:
            raise ValueError("duplicate clbit measurement is not supported")
        kernel.mz(qubits[qubit])
        mapped_measurements.append((qubit, clbit))
    result = cudaq.sample(kernel, shots_count=shots)
    register = result.get_register_counts("__global__")
    counts = {}
    for bits, count in register.items():
        key = str(bits)
        if len(key) != len(mapped_measurements):
            raise ValueError("CUDA-Q returned an unexpected measurement width")
        display = ["0"] * clbits
        for position, (_, clbit) in enumerate(mapped_measurements):
            display[clbits - 1 - clbit] = key[position]
        merged = "".join(display)
        counts[merged] = counts.get(merged, 0) + int(count)
    total = sum(counts.values())
    if total != shots:
        raise ValueError(f"CUDA-Q shot conservation failed: {total} != {shots}")
    return {
        "ok": True,
        "counts": counts,
        "metadata": {
            "engine": "cudaq",
            "method": "cudaq_statevector",
            "cudaq_version": str(cudaq.__version__),
            "target": target,
            "target_name": str(cudaq.get_target()),
            "result_kind": "counts",
            "shots": total,
            "shots_requested": shots,
            "seed": seed,
            "seed_applied": seed_applied,
            "seed_bridge_value": seed_value,
            "measurements": [list(pair) for pair in mapped_measurements],
            "gpu_target": target == "nvidia",
            "note": (
                "local CUDA-Q target execution in an isolated Linux/WSL2 environment; "
                "not a hardware-QPU or provider claim"
            ),
        },
    }


def main() -> int:
    try:
        request = json.load(sys.stdin)
        if not isinstance(request, dict):
            raise ValueError("request must be an object")
        mode = request.get("mode")
        if mode == "cudaq_status":
            print(json.dumps(bridge_status()))
            return 0
        if mode == "cudaq_counts":
            print(json.dumps(run_counts(request)))
            return 0
        return failure(f"unsupported CUDA-Q mode {mode!r}")
    except Exception as error:  # noqa: BLE001
        return failure(f"{type(error).__name__}: {error}")


if __name__ == "__main__":
    raise SystemExit(main())
