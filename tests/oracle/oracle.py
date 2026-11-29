#!/usr/bin/env python3
"""Independent NumPy oracle for the QRT QASM/state-vector contract.

This implementation does not import or reuse the Rust simulator. It generates a
deterministic corpus (special fixtures plus seeded random circuits), asks the CLI's
internal oracle driver for state vectors, and compares phase-aligned amplitudes.

Qiskit is optional. When unavailable its status is recorded as BLOCKED, not PASS.
"""
from __future__ import annotations

import argparse
import json
import math
import random
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent.parent


def rz(theta: float) -> np.ndarray:
    return np.diag([np.exp(-0.5j * theta), np.exp(0.5j * theta)])


ONE = {
    "id": np.eye(2, dtype=complex),
    "x": np.array([[0, 1], [1, 0]], dtype=complex),
    "y": np.array([[0, -1j], [1j, 0]], dtype=complex),
    "z": np.diag([1, -1]).astype(complex),
    "h": np.array([[1, 1], [1, -1]], dtype=complex) / math.sqrt(2.0),
    "s": np.diag([1, 1j]).astype(complex),
    "sdg": np.diag([1, -1j]).astype(complex),
    "t": np.diag([1, np.exp(1j * math.pi / 4)]).astype(complex),
    "tdg": np.diag([1, np.exp(-1j * math.pi / 4)]).astype(complex),
}
RZ_NAMES = {"rx", "ry", "rz"}


def one_matrix(name: str, angle: float | None) -> np.ndarray:
    if name in ONE:
        return ONE[name]
    if angle is None:
        raise ValueError(f"missing angle for {name}")
    c = math.cos(angle / 2.0)
    s = math.sin(angle / 2.0)
    if name == "rx":
        return np.array([[c, -1j * s], [-1j * s, c]], dtype=complex)
    if name == "ry":
        return np.array([[c, -s], [s, c]], dtype=complex)
    if name == "rz":
        return rz(angle)
    raise ValueError(f"unknown gate {name}")


def two_matrix(name: str) -> np.ndarray:
    if name == "cx":
        return np.array(
            [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 0, 1], [0, 0, 1, 0]],
            dtype=complex,
        )
    if name == "cz":
        return np.diag([1, 1, 1, -1]).astype(complex)
    if name == "swap":
        return np.array(
            [[1, 0, 0, 0], [0, 0, 1, 0], [0, 1, 0, 0], [0, 0, 0, 1]],
            dtype=complex,
        )
    raise ValueError(f"unknown two-qubit gate {name}")


def apply_one(state: np.ndarray, qubit: int, matrix: np.ndarray) -> None:
    mask = 1 << qubit
    data = state.copy()
    for index in range(state.size):
        if index & mask:
            continue
        a = data[index]
        b = data[index | mask]
        state[index] = matrix[0, 0] * a + matrix[0, 1] * b
        state[index | mask] = matrix[1, 0] * a + matrix[1, 1] * b


def apply_two(state: np.ndarray, q0: int, q1: int, matrix: np.ndarray) -> None:
    m0 = 1 << q0
    m1 = 1 << q1
    data = state.copy()
    for base in range(state.size):
        if base & (m0 | m1):
            continue
        indices = [base, base | m1, base | m0, base | (m0 | m1)]
        amplitudes = [data[i] for i in indices]
        for out in range(4):
            state[indices[out]] = sum(
                matrix[out, inp] * amplitudes[inp] for inp in range(4)
            )


def simulate(gates: list[dict], num_qubits: int) -> np.ndarray:
    state = np.zeros(1 << num_qubits, dtype=complex)
    state[0] = 1.0
    for gate in gates:
        name = gate["name"]
        if name in ONE or name in RZ_NAMES:
            apply_one(state, gate["targets"][0], one_matrix(name, gate.get("angle")))
        elif name in {"cx", "cz", "swap"}:
            apply_two(state, gate["targets"][0], gate["targets"][1], two_matrix(name))
        else:
            raise ValueError(f"unsupported oracle gate {name}")
    return state


def qasm_for(num_qubits: int, gates: list[dict]) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{num_qubits}] q;"]
    for gate in gates:
        name = gate["name"]
        if name in ONE:
            lines.append(f"{name} q[{gate['targets'][0]}];")
        elif name in RZ_NAMES:
            lines.append(f"{name}({gate['angle']:.17g}) q[{gate['targets'][0]}];")
        else:
            lines.append(
                f"{name} q[{gate['targets'][0]}], q[{gate['targets'][1]}];"
            )
    return "\n".join(lines) + "\n"


def cphase_sequence(control: int, target: int, conjugate: bool = False) -> list[dict]:
    theta = math.pi / 2.0
    if conjugate:
        sequence = [
            ("rz", control, -theta / 2.0),
            ("cx", control, target, None),
            ("rz", target, theta / 2.0),
            ("cx", control, target, None),
            ("rz", target, -theta / 2.0),
        ]
    else:
        sequence = [
            ("rz", target, theta / 2.0),
            ("cx", control, target, None),
            ("rz", target, -theta / 2.0),
            ("cx", control, target, None),
            ("rz", control, theta / 2.0),
        ]
    gates = []
    for item in sequence:
        if item[0] == "cx":
            gates.append({"name": "cx", "targets": [item[1], item[2]]})
        else:
            gates.append(
                {"name": item[0], "targets": [item[1]], "angle": item[2]}
            )
    return gates


def dft_matrix(n: int) -> np.ndarray:
    size = 1 << n
    matrix = np.zeros((size, size), dtype=complex)
    root = np.exp(2j * math.pi / size)
    for x in range(size):
        for y in range(size):
            matrix[y, x] = root ** (x * y) / math.sqrt(size)
    return matrix


def qft_gates() -> list[dict]:
    gates = [{"name": "swap", "targets": [0, 1]}]
    gates.append({"name": "h", "targets": [0]})
    gates.extend(cphase_sequence(0, 1))
    gates.append({"name": "h", "targets": [1]})
    return gates


def inverse_qft_gates() -> list[dict]:
    gates = [{"name": "h", "targets": [1]}]
    gates.extend(cphase_sequence(0, 1, conjugate=True))
    gates.append({"name": "h", "targets": [0]})
    gates.append({"name": "swap", "targets": [0, 1]})
    return gates


def special_circuits() -> list[dict]:
    def gate(name, targets, angle=None):
        item = {"name": name, "targets": list(targets)}
        if angle is not None:
            item["angle"] = angle
        return item

    cases = []
    cases.append({"id": "zero-3q", "n": 3, "gates": []})
    cases.append({"id": "x-q0", "n": 3, "gates": [gate("x", [0])]})
    cases.append({"id": "x-q2", "n": 3, "gates": [gate("x", [2])]})
    cases.append({"id": "h-q1", "n": 2, "gates": [gate("h", [1])]})
    cases.append(
        {
            "id": "bell",
            "n": 2,
            "gates": [gate("h", [0]), gate("cx", [0, 1])],
        }
    )
    cases.append(
        {
            "id": "ghz-3q",
            "n": 3,
            "gates": [
                gate("h", [0]),
                gate("cx", [0, 1]),
                gate("cx", [1, 2]),
            ],
        }
    )
    cases.append(
        {
            "id": "asymmetric-cx",
            "n": 3,
            "gates": [gate("x", [0]), gate("h", [2]), gate("cx", [0, 2])],
        }
    )
    cases.append(
        {
            "id": "cz-swap",
            "n": 3,
            "gates": [
                gate("h", [0]),
                gate("cz", [0, 2]),
                gate("swap", [0, 1]),
                gate("cz", [1, 2]),
            ],
        }
    )
    cases.append(
        {
            "id": "phase-family",
            "n": 3,
            "gates": [
                gate("h", [0]),
                gate("s", [0]),
                gate("sdg", [1]),
                gate("t", [1]),
                gate("tdg", [2]),
                gate("y", [2]),
            ],
        }
    )
    cases.append(
        {
            "id": "rotations",
            "n": 3,
            "gates": [
                gate("rx", [0], 0.37),
                gate("ry", [1], -1.1),
                gate("rz", [2], 2.3),
                gate("cx", [0, 2]),
                gate("ry", [0], -0.37),
                gate("rx", [0], 0.37),
            ],
        }
    )
    cases.append(
        {
            "id": "qft2",
            "n": 2,
            "gates": [gate("x", [0])] + qft_gates(),
            "qft_input": 1,
        }
    )
    cases.append(
        {
            "id": "qft2-inverse",
            "n": 2,
            "gates": [gate("x", [1])] + inverse_qft_gates(),
            "qft_input": 2,
            "qft_inverse": True,
        }
    )
    return cases


def random_circuits(count: int, rng: random.Random, start_index: int) -> list[dict]:
    circuits = []
    one_names = ["id", "x", "y", "z", "h", "s", "sdg", "t", "tdg", "rx", "ry", "rz"]
    two_names = ["cx", "cz", "swap"]
    for index in range(count):
        n = rng.randint(1, 6)
        depth = rng.randint(1, 10)
        gates = []
        for _ in range(depth):
            if n >= 2 and rng.random() < 0.35:
                q0, q1 = rng.sample(range(n), 2)
                gates.append({"name": rng.choice(two_names), "targets": [q0, q1]})
            else:
                name = rng.choice(one_names)
                target = rng.randrange(n)
                if name in RZ_NAMES:
                    angle = round(rng.uniform(-2 * math.pi, 2 * math.pi), 12)
                    gates.append({"name": name, "targets": [target], "angle": angle})
                else:
                    gates.append({"name": name, "targets": [target]})
        circuits.append({"id": f"random-{start_index + index}", "n": n, "gates": gates})
    return circuits


def compare_phase_aligned(actual: np.ndarray, expected: np.ndarray) -> tuple[float, float, float]:
    overlap = np.vdot(expected, actual)
    magnitude = abs(overlap)
    if magnitude < 1e-12:
        return 1e9, 1e9, magnitude
    phase = overlap / magnitude
    rotated = actual * np.conj(phase)
    diff = rotated - expected
    l2 = float(np.sqrt(np.sum(np.abs(diff) ** 2)))
    max_error = float(np.max(np.abs(diff)))
    return l2, max_error, magnitude


def find_cli(value: str) -> Path:
    path = Path(value)
    if not path.is_absolute():
        path = (ROOT / path).resolve()
    if path.exists():
        return path
    if sys.platform.startswith("win"):
        candidate = path.with_suffix(".exe")
        if candidate.exists():
            return candidate
    raise FileNotFoundError(f"CLI binary not found: {path}")


def run_cli(cli: Path, corpus: list[dict]) -> dict[str, np.ndarray]:
    payload = [
        {"id": case["id"], "qasm": qasm_for(case["n"], case["gates"])}
        for case in corpus
    ]
    with tempfile.TemporaryDirectory(prefix="qrt-oracle-") as temp:
        input_path = Path(temp) / "corpus.json"
        input_path.write_text(json.dumps(payload), encoding="utf-8")
        command = [str(cli), "oracle-statevectors", "--input", str(input_path), "--json"]
        completed = subprocess.run(
            command,
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=1200,
        )
    if completed.returncode != 0:
        raise RuntimeError(
            f"CLI oracle driver failed ({completed.returncode}): {completed.stderr[-2000:]}"
        )
    try:
        document = json.loads(completed.stdout)
        vectors = document["data"]["vectors"]
    except Exception as error:  # noqa: BLE001
        raise RuntimeError(f"malformed CLI oracle output: {error}") from error
    result = {}
    for vector in vectors:
        amplitudes = np.array(
            [complex(re, im) for re, im in vector["amplitudes"]], dtype=complex
        )
        result[vector["id"]] = amplitudes
    return result


def qiskit_status() -> dict:
    try:
        import qiskit  # noqa: F401

        return {
            "status": "available_but_not_used",
            "detail": "Qiskit import succeeded, but this oracle run uses the independent NumPy implementation only.",
        }
    except Exception as error:  # noqa: BLE001
        return {
            "status": "blocked",
            "detail": f"Qiskit is not installed ({type(error).__name__}); NumPy oracle is the mandatory independent check.",
        }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=100)
    parser.add_argument("--seed", type=int, default=20261128)
    parser.add_argument("--cli", default=str(ROOT / "target" / "debug" / "qrt"))
    parser.add_argument("--output", default="")
    args = parser.parse_args()
    if args.count < 1 or args.count > 100_000:
        print(json.dumps({"ok": False, "error": "count outside safe range"}))
        return 2
    rng = random.Random(args.seed)
    specials = special_circuits()
    random_count = max(0, args.count - len(specials))
    corpus = specials + random_circuits(random_count, rng, 0)
    corpus = corpus[: args.count]
    cli = find_cli(args.cli)
    actual_vectors = run_cli(cli, corpus)
    failures = []
    max_l2 = 0.0
    max_component = 0.0
    qft_checked = 0
    for case in corpus:
        expected = simulate(case["gates"], case["n"])
        if case["id"] in actual_vectors:
            actual = actual_vectors[case["id"]]
        else:
            failures.append({"id": case["id"], "reason": "missing state vector"})
            continue
        if actual.shape != expected.shape:
            failures.append(
                {
                    "id": case["id"],
                    "reason": f"shape mismatch {actual.shape} vs {expected.shape}",
                }
            )
            continue
        l2, component, overlap = compare_phase_aligned(actual, expected)
        norm_deviation = abs(float(np.sum(np.abs(actual) ** 2)) - 1.0)
        max_l2 = max(max_l2, l2)
        max_component = max(max_component, component)
        if l2 > 1e-9 or component > 1e-9 or norm_deviation > 1e-9 or overlap < 1e-12:
            failures.append(
                {
                    "id": case["id"],
                    "reason": "amplitude mismatch",
                    "l2_error": l2,
                    "max_component_error": component,
                    "norm_deviation": norm_deviation,
                    "overlap_magnitude": overlap,
                    "qasm": qasm_for(case["n"], case["gates"]),
                }
            )
        if "qft_input" in case:
            qft_checked += 1
            column = int(case["qft_input"])
            matrix = dft_matrix(case["n"])
            if case.get("qft_inverse"):
                analytic = matrix.conj().T[:, column]
            else:
                analytic = matrix[:, column]
            l2_qft, component_qft, overlap_qft = compare_phase_aligned(actual, analytic)
            if l2_qft > 1e-9 or component_qft > 1e-9 or overlap_qft < 1e-12:
                failures.append(
                    {
                        "id": case["id"] + "/analytic-dft",
                        "reason": "QFT does not match independent DFT matrix",
                        "l2_error": l2_qft,
                        "max_component_error": component_qft,
                    }
                )
    output = Path(args.output) if args.output else ROOT / "artifacts" / "reports" / f"oracle_{'quick' if args.count <= 100 else 'full'}.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    report = {
        "ok": not failures,
        "oracle": "independent-numpy",
        "count": len(corpus),
        "seed": args.seed,
        "cli": str(cli),
        "max_l2_error": max_l2,
        "max_component_error": max_component,
        "qft_analytic_checks": qft_checked,
        "qiskit": qiskit_status(),
        "tolerances": {"phase_aligned_l2": 1e-9, "max_component": 1e-9},
        "failures": failures[:20],
        "generated_utc": __import__("datetime").datetime.now(
            __import__("datetime").timezone.utc
        ).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({k: report[k] for k in ("ok", "count", "max_l2_error", "qft_analytic_checks", "qiskit", "failures")}, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
