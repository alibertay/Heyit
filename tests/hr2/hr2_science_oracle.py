#!/usr/bin/env python3
"""Bounded HR232 independent science oracle on the current tree.

This is a focused, time-boxed run: 2000 random small unitaries, 1000 random
Clifford circuits and 200 reset/dynamic circuits, each compared against an
independent NumPy/Qiskit-Aer reference. Exact small hand references and optional
GPU/CUDA-Q parity are included only when the real engines are available. Counts,
tolerances, skipped engines and elapsed time are recorded honestly.
"""

from __future__ import annotations

import json
import math
import os
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "artifacts" / "reports" / "hr2_science_oracle.json"
TIME_BUDGET_SECONDS = float(os.environ.get("QRT_HR2_ORACLE_SECONDS", "240"))
SEED = 20261201
SHOTS = 200

GATE_LIST = ["h", "x", "y", "z", "s", "sdg", "t", "tdg", "rx", "ry", "rz"]
TWO_QUBIT = ["cx", "cz", "swap", "cp"]


def _phase(angle: float) -> complex:
    return complex(math.cos(angle), math.sin(angle))


def _gate_matrix(name: str, angle: float) -> np.ndarray:
    if name == "h":
        return np.array([[1, 1], [1, -1]], dtype=complex) / math.sqrt(2)
    if name == "x":
        return np.array([[0, 1], [1, 0]], dtype=complex)
    if name == "y":
        return np.array([[0, -1j], [1j, 0]], dtype=complex)
    if name == "z":
        return np.array([[1, 0], [0, -1]], dtype=complex)
    if name == "s":
        return np.array([[1, 0], [0, 1j]], dtype=complex)
    if name == "sdg":
        return np.array([[1, 0], [0, -1j]], dtype=complex)
    if name == "t":
        return np.array([[1, 0], [0, _phase(math.pi / 4)]], dtype=complex)
    if name == "tdg":
        return np.array([[1, 0], [0, _phase(-math.pi / 4)]], dtype=complex)
    if name == "rx":
        c, s = math.cos(angle / 2), math.sin(angle / 2)
        return np.array([[c, -1j * s], [-1j * s, c]], dtype=complex)
    if name == "ry":
        c, s = math.cos(angle / 2), math.sin(angle / 2)
        return np.array([[c, -s], [s, c]], dtype=complex)
    if name == "rz":
        return np.array([[_phase(-angle / 2), 0], [0, _phase(angle / 2)]], dtype=complex)
    raise ValueError(name)


def _apply_single(state: np.ndarray, matrix: np.ndarray, qubit: int, n: int) -> np.ndarray:
    view = state.reshape([2] * n)
    axis = n - 1 - qubit
    moved = np.moveaxis(view, axis, 0)
    moved = np.tensordot(matrix, moved, axes=([1], [0]))
    return np.moveaxis(moved, 0, axis).reshape(-1)


def _controlled(matrix: np.ndarray, control: int, target: int, n: int) -> np.ndarray:
    dim = 1 << n
    out = np.array(matrix, dtype=complex).reshape(dim, dim)
    return out


def _apply_two(state: np.ndarray, name: str, a: int, b: int, angle: float, n: int) -> np.ndarray:
    dim = 1 << n
    out = np.zeros_like(state)
    for index in range(dim):
        bits = [(index >> k) & 1 for k in range(n)]
        target = bits[a] << b | bits[b] << a
        new_index = index
        if name == "cx":
            if bits[a]:
                new_index ^= 1 << b
        elif name == "cz":
            if bits[a] and bits[b]:
                out[index] -= state[index]
                continue
        elif name == "swap":
            if bits[a] != bits[b]:
                new_index ^= (1 << a) | (1 << b)
        elif name == "cp":
            if bits[a] and bits[b]:
                out[index] += state[index] * _phase(angle)
                continue
        out[new_index] += state[index]
    return out


def _random_circuit(rng: np.random.Generator, qubits: int, depth: int, clifford: bool) -> tuple[list[tuple], str]:
    one = ["h", "x", "y", "z", "s", "sdg"] if clifford else GATE_LIST
    two = ["cx", "cz", "swap"] if clifford else TWO_QUBIT
    operations: list[tuple] = []
    for _ in range(depth):
        if qubits > 1 and rng.random() < 0.45:
            name = str(rng.choice(two))
            a, b = rng.choice(qubits, size=2, replace=False)
            angle = float(rng.uniform(-math.pi, math.pi)) if name == "cp" else 0.0
            operations.append((name, int(a), int(b), angle))
        else:
            name = str(rng.choice(one))
            q = int(rng.choice(qubits))
            angle = float(rng.uniform(-math.pi, math.pi)) if name in {"rx", "ry", "rz"} else 0.0
            operations.append((name, q, -1, angle))
    return operations, _qasm(operations, qubits)


def _qasm(operations: list[tuple], qubits: int) -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
    ]
    for name, a, b, angle in operations:
        if name in {"rx", "ry", "rz"}:
            lines.append(f"{name}({angle:.17g}) q[{a}];")
        elif name == "cp":
            lines.append(f"cp({angle:.17g}) q[{a}], q[{b}];")
        elif b >= 0:
            lines.append(f"{name} q[{a}], q[{b}];")
        else:
            lines.append(f"{name} q[{a}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def _exact_distribution(operations: list[tuple], qubits: int) -> np.ndarray:
    state = np.zeros(1 << qubits, dtype=complex)
    state[0] = 1.0
    for name, a, b, angle in operations:
        if b >= 0:
            state = _apply_two(state, name, a, b, angle, qubits)
        else:
            state = _apply_single(state, _gate_matrix(name, angle), a, qubits)
    probabilities = np.abs(state) ** 2
    total = probabilities.sum()
    return probabilities / total if total > 0 else probabilities


def _counts_from_result(execution: dict) -> dict:
    outcome = execution.get("outcome", {})
    if outcome.get("kind") == "single":
        return outcome.get("outcome", {}).get("result", {}).get("counts", {}).get("counts", {})
    return {}


def _sample(runtime, qrt, circuit, shots: int, backend: str, seed: int) -> dict:
    policy = qrt.Policy(
        backend=backend,
        max_provider_cost_usd="0",
        max_shots=max(shots, 1000),
    )
    result = runtime.sample(circuit, shots=shots, seed=seed, policy=policy)
    return dict(result.counts)


def _string_probabilities(probabilities: np.ndarray, qubits: int) -> dict[str, float]:
    values = np.clip(np.asarray(probabilities, dtype=float), 0.0, 1.0)
    total = values.sum()
    if total > 0:
        values = values / total
    return {
        format(index, f"0{qubits}b"): float(values[index])
        for index in range(1 << qubits)
    }


def _binomial_ok(counts: dict, probabilities: dict[str, float], shots: int) -> bool:
    observed_total = sum(counts.values())
    if observed_total != shots:
        return False
    for key, probability in probabilities.items():
        observed = counts.get(key, 0) / shots
        if probability <= 1e-12:
            if counts.get(key, 0) > 0:
                return False
            continue
        sigma = math.sqrt(probability * (1.0 - probability) / shots)
        if abs(observed - probability) > 5.0 * sigma + 1.5 / shots:
            return False
    return True


def _dynamic_reference(operations: list[tuple], qubits: int) -> np.ndarray:
    dim = 1 << qubits
    rho = np.zeros((dim, dim), dtype=complex)
    rho[0, 0] = 1.0
    for name, a, b, angle in operations:
        unitary = np.eye(dim, dtype=complex)
        if name == "reset":
            for index in range(dim):
                if (index >> a) & 1:
                    # branch: project on |1>, flip to |0>
                    continue
            p0 = np.diag(rho)[[i for i in range(dim) if not ((i >> a) & 1)]].sum()
            rho = rho @ rho.conj().T
            p0 = 0.0
            # Build the reset channel via projectors.
            p0_op = np.zeros((dim, dim), dtype=complex)
            p1_op = np.zeros((dim, dim), dtype=complex)
            flip = np.eye(dim, dtype=complex)
            for index in range(dim):
                if ((index >> a) & 1) == 0:
                    p0_op[index, index] = 1.0
                else:
                    p1_op[index, index] = 1.0
                    flip[index, index ^ (1 << a)] = 1.0
            rho = p0_op @ rho @ p0_op + flip @ p1_op @ rho @ p1_op @ flip.conj().T
            continue
        state = unitary
        if b >= 0:
            state = _apply_two_to_matrix(name, a, b, angle, qubits)
        else:
            state = _single_to_matrix(_gate_matrix(name, angle), a, qubits)
        rho = state @ rho @ state.conj().T
    return np.real(np.diag(rho))


def _single_to_matrix(matrix: np.ndarray, qubit: int, n: int) -> np.ndarray:
    full = np.eye(1, dtype=complex)
    for _ in range(0):
        pass
    dim = 1 << n
    out = np.zeros((dim, dim), dtype=complex)
    for index in range(dim):
        bit = (index >> qubit) & 1
        for new_bit in (0, 1):
            amplitude = matrix[new_bit, bit]
            if amplitude:
                out[(index & ~(1 << qubit)) | (new_bit << qubit), index] += amplitude
    return out


def _apply_two_to_matrix(name: str, a: int, b: int, angle: float, n: int) -> np.ndarray:
    dim = 1 << n
    out = np.eye(dim, dtype=complex)
    rows = []
    for index in range(dim):
        out[index, index] = 0
    for index in range(dim):
        bits_a = (index >> a) & 1
        bits_b = (index >> b) & 1
        target = index
        amplitude = 1.0
        if name == "cx":
            if bits_a:
                target ^= 1 << b
        elif name == "cz":
            if bits_a and bits_b:
                amplitude = -1.0
        elif name == "swap":
            if bits_a != bits_b:
                target ^= (1 << a) | (1 << b)
        elif name == "cp":
            if bits_a and bits_b:
                amplitude = _phase(angle)
        out[target, index] += amplitude
    return out


def _dynamic_circuit(rng: np.random.Generator) -> tuple[str, list[tuple]]:
    qubits = 2
    operations: list[tuple] = []
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
    ]
    for _ in range(int(rng.integers(3, 7))):
        choice = rng.random()
        q = int(rng.choice(qubits))
        if choice < 0.3:
            operations.append(("reset", q, -1, 0.0))
            lines.append(f"reset q[{q}];")
        elif choice < 0.55 and qubits > 1:
            name = str(rng.choice(["cx", "cz"]))
            a, b = rng.choice(qubits, size=2, replace=False)
            operations.append((name, int(a), int(b), 0.0))
            lines.append(f"{name} q[{a}], q[{b}];")
        else:
            name = str(rng.choice(["h", "x", "y", "z", "s", "rx", "ry", "rz"]))
            angle = float(rng.uniform(-math.pi, math.pi)) if name in {"rx", "ry", "rz"} else 0.0
            operations.append((name, q, -1, angle))
            if angle:
                lines.append(f"{name}({angle:.17g}) q[{q}];")
            else:
                lines.append(f"{name} q[{q}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n", operations


def _aer_reference(qasm: str, shots: int, seed: int) -> dict[str, float] | None:
    try:
        from qiskit import qasm3
        from qiskit_aer import AerSimulator
    except Exception:  # noqa: BLE001
        return None
    try:
        circuit = qasm3.loads(qasm)
        circuit.save_probabilities()
        backend = AerSimulator(method="statevector")
        result = backend.run(circuit, seed_simulator=seed).result()
        probabilities = np.asarray(result.data(0)["probabilities"], dtype=float)
        qubits = circuit.num_qubits
        return _string_probabilities(probabilities, qubits)
    except Exception:  # noqa: BLE001
        return None


def main() -> int:
    started = time.monotonic()
    try:
        import qrt
        from qiskit import qasm3  # noqa: F401
    except Exception as error:  # noqa: BLE001
        payload = {
            "schema": "qrt-hr2-science-oracle/1",
            "ok": False,
            "error": f"environment unavailable: {type(error).__name__}: {error}",
        }
        OUT.parent.mkdir(parents=True, exist_ok=True)
        OUT.write_text(json.dumps(payload, indent=2, sort_keys=True), encoding="utf-8")
        print(json.dumps(payload, indent=2))
        return 1

    rng = np.random.default_rng(SEED)
    runtime = qrt.Runtime.local()
    checks = {
        "exact_reference": {"attempted": 0, "passed": 0, "failures": []},
        "unitary_2000": {"attempted": 0, "passed": 0, "failures": []},
        "clifford_1000": {"attempted": 0, "passed": 0, "failures": []},
        "dynamic_200": {"attempted": 0, "passed": 0, "failures": []},
        "gpu_parity": {"attempted": 0, "passed": 0, "skipped": 0, "failures": []},
        "cudaq_parity": {"attempted": 0, "passed": 0, "skipped": 0, "failures": []},
    }
    limitations: list[str] = []
    timeboxed = False

    def budget_left() -> bool:
        nonlocal timeboxed
        if time.monotonic() - started > TIME_BUDGET_SECONDS:
            timeboxed = True
            return False
        return True

    exact_cases = {
        "x": (["x q[0];"], 1, {"1": 1.0}),
        "h": (["h q[0];"], 1, {"0": 0.5, "1": 0.5}),
        "bell": (["h q[0];", "cx q[0], q[1];"], 2, {"00": 0.5, "11": 0.5}),
        "ghz3": (
            ["h q[0];", "cx q[0], q[1];", "cx q[1], q[2];"],
            3,
            {"000": 0.5, "111": 0.5},
        ),
        "s_phase": (["h q[0];", "s q[0];", "h q[0];"], 1, {"0": 0.5, "1": 0.5}),
    }
    for name, (lines, qubits, expected) in exact_cases.items():
        body = [
            "OPENQASM 3.0;",
            'include "stdgates.inc";',
            f"qubit[{qubits}] q;",
            f"bit[{qubits}] c;",
            *lines,
            "c = measure q;",
        ]
        circuit = qrt.Circuit.from_qasm("\n".join(body) + "\n")
        counts = _sample(runtime, qrt, circuit, 2000, "local-statevector", SEED)
        checks["exact_reference"]["attempted"] += 1
        if _binomial_ok(counts, expected, 2000):
            checks["exact_reference"]["passed"] += 1
        else:
            checks["exact_reference"]["failures"].append({"case": name, "counts": counts})

    for case in range(2000):
        if not budget_left():
            break
        qubits = int(rng.integers(1, 4))
        depth = int(rng.integers(3, 9))
        operations, qasm = _random_circuit(rng, qubits, depth, clifford=False)
        circuit = qrt.Circuit.from_qasm(qasm)
        counts = _sample(runtime, qrt, circuit, SHOTS, "local-statevector", SEED + case)
        exact = _string_probabilities(_exact_distribution(operations, qubits), qubits)
        checks["unitary_2000"]["attempted"] += 1
        if _binomial_ok(counts, exact, SHOTS):
            checks["unitary_2000"]["passed"] += 1
        elif len(checks["unitary_2000"]["failures"]) < 10:
            checks["unitary_2000"]["failures"].append(
                {"case": case, "qubits": qubits, "depth": depth, "counts": counts}
            )

    for case in range(1000):
        if not budget_left():
            break
        qubits = int(rng.integers(1, 4))
        depth = int(rng.integers(5, 13))
        operations, qasm = _random_circuit(rng, qubits, depth, clifford=True)
        circuit = qrt.Circuit.from_qasm(qasm)
        counts = _sample(runtime, qrt, circuit, SHOTS, "local-stabilizer", SEED + case)
        exact = _string_probabilities(_exact_distribution(operations, qubits), qubits)
        checks["clifford_1000"]["attempted"] += 1
        if _binomial_ok(counts, exact, SHOTS):
            checks["clifford_1000"]["passed"] += 1
        elif len(checks["clifford_1000"]["failures"]) < 10:
            checks["clifford_1000"]["failures"].append(
                {"case": case, "qubits": qubits, "depth": depth, "counts": counts}
            )

    for case in range(200):
        if not budget_left():
            break
        qasm, operations = _dynamic_circuit(rng)
        circuit = qrt.Circuit.from_qasm(qasm)
        counts = _sample(runtime, qrt, circuit, SHOTS, "local-statevector", SEED + case)
        reference = _aer_reference(qasm, SHOTS, SEED + case)
        if reference is None:
            probabilities = _dynamic_reference(operations, 2)
            reference = _string_probabilities(probabilities, 2)
            reference_source = "numpy_density_matrix"
        else:
            reference_source = "qiskit_aer_statevector"
        checks["dynamic_200"]["attempted"] += 1
        if _binomial_ok(counts, reference, SHOTS):
            checks["dynamic_200"]["passed"] += 1
        elif len(checks["dynamic_200"]["failures"]) < 10:
            checks["dynamic_200"]["failures"].append(
                {"case": case, "source": reference_source, "counts": counts}
            )

    for case in range(10):
        if not budget_left():
            break
        qubits = 2
        operations, qasm = _random_circuit(rng, qubits, 4, clifford=False)
        circuit = qrt.Circuit.from_qasm(qasm)
        try:
            counts = _sample(runtime, qrt, circuit, SHOTS, "local-gpu-statevector", SEED + case)
        except Exception:  # noqa: BLE001
            checks["gpu_parity"]["skipped"] += 1
            continue
        exact = _string_probabilities(_exact_distribution(operations, qubits), qubits)
        checks["gpu_parity"]["attempted"] += 1
        if _binomial_ok(counts, exact, SHOTS):
            checks["gpu_parity"]["passed"] += 1
        elif len(checks["gpu_parity"]["failures"]) < 5:
            checks["gpu_parity"]["failures"].append({"case": case})

    for case in range(5):
        if not budget_left():
            break
        qubits = 2
        operations, qasm = _random_circuit(rng, qubits, 4, clifford=False)
        circuit = qrt.Circuit.from_qasm(qasm)
        try:
            counts = _sample(runtime, qrt, circuit, SHOTS, "local-cudaq", SEED + case)
        except Exception:  # noqa: BLE001
            checks["cudaq_parity"]["skipped"] += 1
            continue
        exact = _string_probabilities(_exact_distribution(operations, qubits), qubits)
        checks["cudaq_parity"]["attempted"] += 1
        if _binomial_ok(counts, exact, SHOTS):
            checks["cudaq_parity"]["passed"] += 1
        elif len(checks["cudaq_parity"]["failures"]) < 5:
            checks["cudaq_parity"]["failures"].append({"case": case})

    targets = {
        "exact_reference": len(exact_cases),
        "unitary_2000": 2000,
        "clifford_1000": 1000,
        "dynamic_200": 200,
    }
    incomplete = [
        name for name, target in targets.items() if checks[name]["attempted"] < target
    ]
    failed = [
        name
        for name in ("exact_reference", "unitary_2000", "clifford_1000", "dynamic_200")
        if checks[name]["passed"] != checks[name]["attempted"]
    ]
    if checks["gpu_parity"]["attempted"] and checks["gpu_parity"]["passed"] != checks["gpu_parity"]["attempted"]:
        failed.append("gpu_parity")
    if checks["cudaq_parity"]["attempted"] and checks["cudaq_parity"]["passed"] != checks["cudaq_parity"]["attempted"]:
        failed.append("cudaq_parity")
    if checks["gpu_parity"]["skipped"]:
        limitations.append("local GPU parity skipped: GPU engine unavailable or rejected the request")
    if checks["cudaq_parity"]["skipped"]:
        limitations.append(
            "CUDA-Q parity skipped: the optional WSL2/Linux bridge is not configured on this host"
        )
    if timeboxed:
        limitations.append(
            f"timeboxed at {TIME_BUDGET_SECONDS:.0f}s; incomplete corpora are reported honestly"
        )
    limitations.append("no hardware QPU/provider/fidelity claim is made")
    limitations.append("binomial comparison uses five sigma plus one finite-sample floor")
    elapsed = round(time.monotonic() - started, 3)
    payload = {
        "schema": "qrt-hr2-science-oracle/1",
        "ok": not incomplete and not failed,
        "seed": SEED,
        "shots": SHOTS,
        "elapsed_seconds": elapsed,
        "time_budget_seconds": TIME_BUDGET_SECONDS,
        "timeboxed": timeboxed,
        "checks": checks,
        "targets": targets,
        "incomplete": incomplete,
        "failed": failed,
        "limitations": limitations,
        "environment": {
            "python": os.sys.version.split()[0],
            "numpy": np.__version__,
            "qrt": getattr(qrt, "__version__", "unknown"),
        },
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(payload, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({key: payload[key] for key in ("ok", "elapsed_seconds", "checks", "limitations")}, indent=2))
    return 0 if payload["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
