#!/usr/bin/env python3
"""Real CUDA state-vector worker using CuPy.

The Rust GPU adapter invokes this pinned bridge; the bridge performs actual GPU
kernels. There is no CPU fallback: if CUDA is unavailable the worker fails and the
runtime reports the GPU backend unavailable. Dynamic circuits are rejected.
"""
from __future__ import annotations

import json
import math
import random
import sys

import cupy as cp
import numpy as np
from qiskit import qasm3

GATES_1Q = {"id", "x", "y", "z", "h", "s", "sdg", "t", "tdg", "rx", "ry", "rz"}
GATES_2Q = {"cx", "cz", "swap", "cp"}


def matrix_1q(name: str, angle: float | None):
    if name == "id":
        return cp.array([[1, 0], [0, 1]], dtype=cp.complex128)
    if name == "x":
        return cp.array([[0, 1], [1, 0]], dtype=cp.complex128)
    if name == "y":
        return cp.array([[0, -1j], [1j, 0]], dtype=cp.complex128)
    if name == "z":
        return cp.array([[1, 0], [0, -1]], dtype=cp.complex128)
    if name == "h":
        return cp.array([[1, 1], [1, -1]], dtype=cp.complex128) / math.sqrt(2)
    if name == "s":
        return cp.diag(cp.array([1, 1j], dtype=cp.complex128))
    if name == "sdg":
        return cp.diag(cp.array([1, -1j], dtype=cp.complex128))
    if name == "t":
        return cp.diag(cp.array([1, complex(math.cos(math.pi / 4), math.sin(math.pi / 4))], dtype=cp.complex128))
    if name == "tdg":
        return cp.diag(cp.array([1, complex(math.cos(math.pi / 4), -math.sin(math.pi / 4))], dtype=cp.complex128))
    theta = float(angle)
    c, s = math.cos(theta / 2), math.sin(theta / 2)
    if name == "rx":
        return cp.array([[c, -1j * s], [-1j * s, c]], dtype=cp.complex128)
    if name == "ry":
        return cp.array([[c, -s], [s, c]], dtype=cp.complex128)
    if name == "rz":
        return cp.diag(cp.array([complex(math.cos(theta / 2), -math.sin(theta / 2)), complex(math.cos(theta / 2), math.sin(theta / 2))], dtype=cp.complex128))
    raise ValueError(f"unsupported 1q gate {name}")


def apply_1q(state: cp.ndarray, n: int, target: int, matrix: cp.ndarray):
    low = 1 << target
    high = 1 << (n - target - 1)
    view = state.reshape(high, 2, low)
    a = view[:, 0, :].copy()
    b = view[:, 1, :].copy()
    view[:, 0, :] = matrix[0, 0] * a + matrix[0, 1] * b
    view[:, 1, :] = matrix[1, 0] * a + matrix[1, 1] * b


def matrix_2q(name: str, angle: float | None):
    if name == "cx":
        return cp.array([[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 0, 1], [0, 0, 1, 0]], dtype=cp.complex128)
    if name == "cz":
        return cp.diag(cp.array([1, 1, 1, -1], dtype=cp.complex128))
    if name == "swap":
        return cp.array([[1, 0, 0, 0], [0, 0, 1, 0], [0, 1, 0, 0], [0, 0, 0, 1]], dtype=cp.complex128)
    if name == "cp":
        phase = complex(math.cos(float(angle)), math.sin(float(angle)))
        return cp.diag(cp.array([1, 1, 1, phase], dtype=cp.complex128))
    raise ValueError(f"unsupported 2q gate {name}")


def apply_2q(state: cp.ndarray, n: int, a: int, b: int, matrix: cp.ndarray):
    size = state.size
    indices = cp.arange(size, dtype=cp.uint64)
    ma, mb = 1 << a, 1 << b
    base = indices[(indices & cp.uint64(ma | mb)) == 0]
    i00 = base
    i01 = base | cp.uint64(mb)
    i10 = base | cp.uint64(ma)
    i11 = base | cp.uint64(ma | mb)
    amps = [state[i00].copy(), state[i01].copy(), state[i10].copy(), state[i11].copy()]
    for out, idx in enumerate((i00, i01, i10, i11)):
        state[idx] = (
            matrix[out, 0] * amps[0]
            + matrix[out, 1] * amps[1]
            + matrix[out, 2] * amps[2]
            + matrix[out, 3] * amps[3]
        )


def run(request: dict) -> dict:
    qasm = request["qasm"]
    mode = request.get("mode", "counts")
    shots = int(request.get("shots", 1024))
    seed = int(request.get("seed", 0))
    circuit = qasm3.loads(qasm)
    n = circuit.num_qubits
    if n < 1 or n > 26:
        raise ValueError("GPU qubit count outside supported range")
    state = cp.zeros(1 << n, dtype=cp.complex128)
    state[0] = 1.0
    measurements = []
    for instruction in circuit.data:
        operation = instruction.operation
        name = operation.name
        qubits = [circuit.find_bit(qubit).index for qubit in instruction.qubits]
        if name in GATES_1Q:
            angle = float(operation.params[0]) if operation.params else None
            apply_1q(state, n, qubits[0], matrix_1q(name, angle))
        elif name in GATES_2Q:
            angle = float(operation.params[0]) if operation.params else None
            apply_2q(state, n, qubits[0], qubits[1], matrix_2q(name, angle))
        elif name == "measure":
            clbits = [circuit.find_bit(bit).index for bit in instruction.clbits]
            measurements.append((clbits[0], qubits[0]))
        elif name == "barrier":
            continue
        else:
            raise ValueError(f"unsupported dynamic/unsupported operation {name}")
    device = cp.cuda.runtime.getDeviceProperties(0)["name"].decode()
    metadata = {
        "device": device,
        "cupy_version": cp.__version__,
        "precision": "complex128",
        "backend": "local-gpu-statevector",
        "memory": cp.cuda.Device(0).mem_info,
    }
    if mode == "statevector":
        amps = cp.asnumpy(state)
        return {
            "ok": True,
            "amplitudes": [[float(a.real), float(a.imag)] for a in amps],
            "num_qubits": n,
            "metadata": metadata,
        }
    probabilities = cp.asnumpy(cp.abs(state) ** 2)
    probabilities /= probabilities.sum()
    cdf = np.cumsum(probabilities)
    cdf[-1] = 1.0
    rng = random.Random(seed)
    counts: dict[str, int] = {}
    clbit_count = circuit.num_clbits
    measurement_map = {clbit: qubit for clbit, qubit in measurements}
    for _ in range(shots):
        index = min(int(np.searchsorted(cdf, rng.random(), side="right")), state.size - 1)
        bits = ["0"] * clbit_count
        for clbit, qubit in measurement_map.items():
            if (index >> qubit) & 1:
                bits[clbit_count - 1 - clbit] = "1"
        key = "".join(bits)
        counts[key] = counts.get(key, 0) + 1
    return {"ok": True, "counts": counts, "shots": shots, "metadata": metadata}


def main() -> int:
    try:
        request = json.load(sys.stdin)
        print(json.dumps(run(request)))
        return 0
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
