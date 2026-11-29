#!/usr/bin/env python3
"""Independent v2 oracle: NumPy + Qiskit Statevector + Stim + Qiskit Aer.

Unitary circuits are generated deterministically in Python and compared against
the Rust CLI batch state-vector driver, an independent NumPy simulator and Qiskit
Statevector. Clifford circuits additionally use Stim. Dynamic circuits compare
sampled terminal distributions against Qiskit Aer statistically. No network or
provider credentials are used.
"""
from __future__ import annotations

import argparse
import datetime
import importlib.metadata as md
import json
import math
import random
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent.parent

try:
    import qiskit
    from qiskit import QuantumCircuit, transpile
    from qiskit.quantum_info import Statevector
    from qiskit_aer import AerSimulator
except Exception as error:  # pragma: no cover - required in v2 toolchain
    qiskit = None
    QISKIT_ERROR = f"{type(error).__name__}: {error}"

try:
    import stim
except Exception as error:  # pragma: no cover
    stim = None
    STIM_ERROR = f"{type(error).__name__}: {error}"

ONE = {
    "id": np.eye(2, dtype=complex),
    "x": np.array([[0, 1], [1, 0]], dtype=complex),
    "y": np.array([[0, -1j], [1j, 0]], dtype=complex),
    "z": np.diag([1, -1]).astype(complex),
    "h": np.array([[1, 1], [1, -1]], dtype=complex) / math.sqrt(2),
    "s": np.diag([1, 1j]).astype(complex),
    "sdg": np.diag([1, -1j]).astype(complex),
    "t": np.diag([1, np.exp(1j * math.pi / 4)]).astype(complex),
    "tdg": np.diag([1, np.exp(-1j * math.pi / 4)]).astype(complex),
}
ROT = {"rx", "ry", "rz"}
TWO = {"cx", "cz", "swap"}
CLIFFORD = {"id", "x", "y", "z", "h", "s", "sdg"}
CLIFFORD_TWO = {"cx", "cz", "swap"}


def rz(theta: float) -> np.ndarray:
    return np.diag([np.exp(-0.5j * theta), np.exp(0.5j * theta)])


def one_matrix(name: str, angle: float | None) -> np.ndarray:
    if name in ONE:
        return ONE[name]
    c, s = math.cos(angle / 2), math.sin(angle / 2)
    if name == "rx":
        return np.array([[c, -1j * s], [-1j * s, c]], dtype=complex)
    if name == "ry":
        return np.array([[c, -s], [s, c]], dtype=complex)
    if name == "rz":
        return rz(angle)
    raise ValueError(name)


def apply_one(state: np.ndarray, q: int, m: np.ndarray) -> None:
    mask = 1 << q
    data = state.copy()
    for i in range(state.size):
        if i & mask:
            continue
        a, b = data[i], data[i | mask]
        state[i] = m[0, 0] * a + m[0, 1] * b
        state[i | mask] = m[1, 0] * a + m[1, 1] * b


def apply_two(state: np.ndarray, a: int, b: int, m: np.ndarray) -> None:
    ma, mb = 1 << a, 1 << b
    data = state.copy()
    for base in range(state.size):
        if base & (ma | mb):
            continue
        idx = [base, base | mb, base | ma, base | (ma | mb)]
        amp = [data[i] for i in idx]
        for out in range(4):
            state[idx[out]] = sum(m[out][inp] * amp[inp] for inp in range(4))


def sim_numpy(gates: list[dict], n: int) -> np.ndarray:
    state = np.zeros(1 << n, dtype=complex)
    state[0] = 1
    for g in gates:
        name = g["name"]
        if name in ONE or name in ROT:
            apply_one(state, g["targets"][0], one_matrix(name, g.get("angle")))
        elif name == "cx":
            apply_two(state, g["targets"][0], g["targets"][1], np.array([[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 0, 1], [0, 0, 1, 0]], dtype=complex))
        elif name == "cz":
            apply_two(state, g["targets"][0], g["targets"][1], np.diag([1, 1, 1, -1]).astype(complex))
        elif name == "swap":
            apply_two(state, g["targets"][0], g["targets"][1], np.array([[1, 0, 0, 0], [0, 0, 1, 0], [0, 1, 0, 0], [0, 0, 0, 1]], dtype=complex))
        elif name == "cp":
            angle = g["angle"]
            apply_two(state, g["targets"][0], g["targets"][1], np.diag([1, 1, 1, np.exp(1j * angle)]).astype(complex))
        else:
            raise ValueError(name)
    return state


def qasm_for(n: int, gates: list[dict]) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;"]
    for g in gates:
        name = g["name"]
        if name in ONE:
            lines.append(f"{name} q[{g['targets'][0]}];")
        elif name in ROT:
            lines.append(f"{name}({g['angle']:.17g}) q[{g['targets'][0]}];")
        elif name == "cp":
            lines.append(f"cp({g['angle']:.17g}) q[{g['targets'][0]}], q[{g['targets'][1]}];")
        else:
            lines.append(f"{name} q[{g['targets'][0]}], q[{g['targets'][1]}];")
    return "\n".join(lines) + "\n"


def qiskit_for(n: int, gates: list[dict]) -> "QuantumCircuit":
    qc = QuantumCircuit(n)
    for g in gates:
        name = g["name"]
        arity = 2 if name in TWO else 1
        if name == "id":
            qc.id(*g["targets"])
        elif name in ONE:
            getattr(qc, name)(*g["targets"])
        elif name in ROT:
            getattr(qc, name)(g["angle"], *g["targets"])
        elif name == "cx":
            qc.cx(*g["targets"])
        elif name == "cz":
            qc.cz(*g["targets"])
        elif name == "swap":
            qc.swap(*g["targets"])
        elif name == "cp":
            qc.cp(g["angle"], *g["targets"])
        else:
            raise ValueError(f"{name} arity {arity}")
    return qc


def stim_for(n: int, gates: list[dict]) -> "stim.Circuit":
    mapping = {"x": "X", "y": "Y", "z": "Z", "h": "H", "s": "S", "sdg": "S_DAG", "cx": "CX", "cz": "CZ", "swap": "SWAP"}
    text = []
    for g in gates:
        name = g["name"]
        if name == "id":
            continue
        text.append(mapping[name] + " " + " ".join(str(t) for t in g["targets"]))
    return stim.Circuit("\n".join(text))


def cphase_gates(control: int, target: int, conjugate: bool = False) -> list[dict]:
    theta = math.pi / 2
    seq = (
        [("rz", control, -theta / 2), ("cx", control, target), ("rz", target, theta / 2), ("cx", control, target), ("rz", target, -theta / 2)]
        if conjugate
        else [("rz", target, theta / 2), ("cx", control, target), ("rz", target, -theta / 2), ("cx", control, target), ("rz", control, theta / 2)]
    )
    out = []
    for item in seq:
        if item[0] == "cx":
            out.append({"name": "cx", "targets": [item[1], item[2]]})
        else:
            out.append({"name": item[0], "targets": [item[1]], "angle": item[2]})
    return out


def qft_gates() -> list[dict]:
    return [{"name": "swap", "targets": [0, 1]}, {"name": "h", "targets": [0]}] + cphase_gates(0, 1) + [{"name": "h", "targets": [1]}]


def inverse_qft_gates() -> list[dict]:
    return [{"name": "h", "targets": [1]}] + cphase_gates(0, 1, True) + [{"name": "h", "targets": [0]}, {"name": "swap", "targets": [0, 1]}]


def qft_circuit_gates(n: int) -> list[dict]:
    gates = []
    for j in range(n - 1, -1, -1):
        gates.append({"name": "h", "targets": [j]})
        for k in range(j - 1, -1, -1):
            gates.append({"name": "cp", "targets": [j, k], "angle": math.pi / (2 ** (j - k))})
    for i in range(n // 2):
        gates.append({"name": "swap", "targets": [i, n - 1 - i]})
    return gates


def inverse_qft_circuit_gates(n: int) -> list[dict]:
    gates = []
    for i in range(n // 2 - 1, -1, -1):
        gates.append({"name": "swap", "targets": [i, n - 1 - i]})
    for j in range(n):
        for k in range(j):
            gates.append({"name": "cp", "targets": [j, k], "angle": -(math.pi / (2 ** (j - k)))})
        gates.append({"name": "h", "targets": [j]})
    return gates


def dft(n: int) -> np.ndarray:
    size = 1 << n
    root = np.exp(2j * math.pi / size)
    return np.array([[root ** (x * y) / math.sqrt(size) for x in range(size)] for y in range(size)])


def special_cases() -> list[dict]:
    def g(name, targets, angle=None):
        item = {"name": name, "targets": list(targets)}
        if angle is not None:
            item["angle"] = angle
        return item

    cases = [
        {"id": "zero-3q", "n": 3, "gates": []},
        {"id": "x-q0", "n": 3, "gates": [g("x", [0])]},
        {"id": "bell", "n": 2, "gates": [g("h", [0]), g("cx", [0, 1])]},
        {"id": "ghz-3q", "n": 3, "gates": [g("h", [0]), g("cx", [0, 1]), g("cx", [1, 2])]},
        {"id": "asymmetric", "n": 3, "gates": [g("x", [0]), g("h", [2]), g("cx", [0, 2]), g("cz", [2, 1]), g("swap", [0, 2])]},
        {"id": "phase-family", "n": 3, "gates": [g("h", [0]), g("s", [0]), g("sdg", [1]), g("t", [1]), g("tdg", [2]), g("y", [2])]},
        {"id": "rotations", "n": 3, "gates": [g("rx", [0], 0.37), g("ry", [1], -1.1), g("rz", [2], 2.3), g("cx", [0, 2]), g("ry", [0], -0.37)]},
    ]
    for n in range(1, 9):
        input_index = (n * 5 + 1) % (1 << n)
        prep = [g("x", [q]) for q in range(n) if (input_index >> q) & 1]
        cases.append({
            "id": f"qft-{n}q", "n": n, "gates": prep + qft_circuit_gates(n),
            "qft": True, "qft_col": input_index,
        })
        inverse_input = (n * 7 + 2) % (1 << n)
        prep_inv = [g("x", [q]) for q in range(n) if (inverse_input >> q) & 1]
        cases.append({
            "id": f"iqft-{n}q", "n": n, "gates": prep_inv + inverse_qft_circuit_gates(n),
            "qft": True, "qft_col": inverse_input, "qft_inverse": True,
        })
    return cases


def random_unitary(count: int, rng: random.Random, prefix: str, clifford: bool) -> list[dict]:
    out = []
    names = sorted(CLIFFORD) + ([] if clifford else ["rx", "ry", "rz", "t", "tdg"])
    for i in range(count):
        n = rng.randint(1, 6)
        gates = []
        for _ in range(rng.randint(1, 10)):
            if n >= 2 and rng.random() < 0.32:
                a, b = rng.sample(range(n), 2)
                gates.append({"name": rng.choice(sorted(CLIFFORD_TWO)), "targets": [a, b]})
            else:
                name = rng.choice(names)
                target = rng.randrange(n)
                if name in ROT:
                    gates.append({"name": name, "targets": [target], "angle": round(rng.uniform(-2 * math.pi, 2 * math.pi), 12)})
                else:
                    gates.append({"name": name, "targets": [target]})
        out.append({"id": f"{prefix}-{i}", "n": n, "gates": gates, "clifford": clifford})
    return out


def dynamic_cases(count: int, rng: random.Random) -> list[dict]:
    out = []
    clif = sorted(CLIFFORD)
    for i in range(count):
        n = rng.randint(1, 4)
        clbits = n + 2
        ops = []
        measured = []
        for _ in range(rng.randint(2, 9)):
            kind = rng.choices(["gate", "measure", "reset", "if"], weights=[6, 2, 1, 2])[0]
            if kind == "gate":
                if n >= 2 and rng.random() < 0.3:
                    a, b = rng.sample(range(n), 2)
                    ops.append({"kind": "gate", "name": rng.choice(sorted(CLIFFORD_TWO)), "targets": [a, b]})
                else:
                    ops.append({"kind": "gate", "name": rng.choice(clif), "targets": [rng.randrange(n)]})
            elif kind == "measure":
                q = rng.randrange(n)
                c = rng.randrange(clbits)
                ops.append({"kind": "measure", "qubit": q, "clbit": c})
                measured.append(c)
            elif kind == "reset":
                ops.append({"kind": "reset", "qubit": rng.randrange(n)})
            else:
                if not measured:
                    continue
                c = rng.choice(measured)
                a, b = rng.sample(range(n), 2) if n >= 2 and rng.random() < 0.3 else (rng.randrange(n), None)
                target = {"name": rng.choice(sorted(CLIFFORD_TWO) if b is not None else clif), "targets": [a, b] if b is not None else [a]}
                ops.append({"kind": "if", "clbit": c, "value": 1, "then": target})
        for c in range(clbits):
            ops.append({"kind": "measure", "qubit": rng.randrange(n), "clbit": c})
        out.append({"id": f"dynamic-{i}", "n": n, "clbits": clbits, "ops": ops})
    return out


def dynamic_qasm(case: dict) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{case['n']}] q;", f"bit[{case['clbits']}] c;"]
    for op in case["ops"]:
        kind = op["kind"]
        if kind == "gate":
            g = op
            if g["name"] in ROT:
                raise ValueError("dynamic corpus avoids rotations for qiskit parity")
            lines.append(f"{g['name']} q[{g['targets'][0]}]" + (f", q[{g['targets'][1]}]" if len(g["targets"]) == 2 else "") + ";")
        elif kind == "measure":
            lines.append(f"c[{op['clbit']}] = measure q[{op['qubit']}];")
        elif kind == "reset":
            lines.append(f"reset q[{op['qubit']}];")
        elif kind == "if":
            t = op["then"]
            gate = f"{t['name']} q[{t['targets'][0]}]" + (f", q[{t['targets'][1]}]" if len(t["targets"]) == 2 else "") + ";"
            lines.append(f"if (c[{op['clbit']}] == 1) {gate}")
    return "\n".join(lines) + "\n"


def dynamic_qiskit(case: dict) -> "QuantumCircuit":
    qc = QuantumCircuit(case["n"], case["clbits"])
    for op in case["ops"]:
        kind = op["kind"]
        if kind == "gate":
            name = op["name"]
            if name == "id":
                qc.id(*op["targets"])
            elif name in ONE:
                getattr(qc, name)(*op["targets"])
            elif name == "cx":
                qc.cx(*op["targets"])
            elif name == "cz":
                qc.cz(*op["targets"])
            elif name == "swap":
                qc.swap(*op["targets"])
            else:
                raise ValueError(name)
        elif kind == "measure":
            qc.measure(op["qubit"], op["clbit"])
        elif kind == "reset":
            qc.reset(op["qubit"])
        elif kind == "if":
            t = op["then"]
            with qc.if_test((qc.clbits[op["clbit"]], 1)):
                if t["name"] in ONE:
                    getattr(qc, t["name"])(*t["targets"])
                elif t["name"] == "cx":
                    qc.cx(*t["targets"])
                elif t["name"] == "cz":
                    qc.cz(*t["targets"])
                elif t["name"] == "swap":
                    qc.swap(*t["targets"])
    return qc


def phase_compare(actual: np.ndarray, expected: np.ndarray) -> tuple[float, float, float]:
    overlap = np.vdot(expected, actual)
    mag = abs(overlap)
    if mag < 1e-12:
        return 1e9, 1e9, mag
    phase = overlap / mag
    diff = actual * np.conj(phase) - expected
    return float(np.sqrt(np.sum(np.abs(diff) ** 2))), float(np.max(np.abs(diff))), mag


def run_rust_vectors(cli: Path, corpus: list[dict]) -> dict[str, np.ndarray]:
    payload = [{"id": c["id"], "qasm": qasm_for(c["n"], c["gates"])} for c in corpus]
    with tempfile.TemporaryDirectory(prefix="qrt-oracle2-") as temp:
        path = Path(temp) / "corpus.json"
        path.write_text(json.dumps(payload), encoding="utf-8")
        result = subprocess.run(
            [str(cli), "oracle-statevectors", "--input", str(path), "--json"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=1800,
        )
    if result.returncode != 0:
        raise RuntimeError(f"statevector batch failed: {result.stderr[-2000:]}")
    vectors = json.loads(result.stdout)["data"]["vectors"]
    return {v["id"]: np.array([complex(re, im) for re, im in v["amplitudes"]], dtype=complex) for v in vectors}


def run_rust_counts(cli: Path, cases: list[dict], shots: int, seed: int) -> dict[str, dict[str, int]]:
    payload = [{"id": c["id"], "qasm": dynamic_qasm(c), "shots": shots, "seed": seed + i} for i, c in enumerate(cases)]
    with tempfile.TemporaryDirectory(prefix="qrt-oracle2-counts-") as temp:
        path = Path(temp) / "corpus.json"
        path.write_text(json.dumps(payload), encoding="utf-8")
        result = subprocess.run(
            [str(cli), "oracle-counts", "--input", str(path), "--json"],
            cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=1800,
        )
    if result.returncode != 0:
        raise RuntimeError(f"counts batch failed: {result.stderr[-2000:]}")
    return {v["id"]: v["counts"] for v in json.loads(result.stdout)["data"]["counts"]}


def tvd(a: dict[str, int], b) -> float:
    if isinstance(b, list):
        merged: dict[str, int] = {}
        for item in b:
            merged.update(item)
        b = merged
    keys = set(a) | set(b)
    total_a = sum(a.values()) or 1
    total_b = sum(b.values()) or 1
    return 0.5 * sum(abs(a.get(k, 0) / total_a - b.get(k, 0) / total_b) for k in keys)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--count", type=int, default=2000)
    parser.add_argument("--clifford-count", type=int, default=1000)
    parser.add_argument("--dynamic-count", type=int, default=200)
    parser.add_argument("--seed", type=int, default=20261128)
    parser.add_argument("--cli", default=str(ROOT / "target" / "debug" / ("qrt.exe" if sys.platform.startswith("win") else "qrt")))
    parser.add_argument("--output", default=str(ROOT / "artifacts" / "reports" / "oracle_v2.json"))
    args = parser.parse_args()
    if qiskit is None or stim is None:
        print(json.dumps({"ok": False, "error": locals().get("QISKIT_ERROR", "") + " " + locals().get("STIM_ERROR", "")}))
        return 2
    cli = Path(args.cli)
    if not cli.is_absolute():
        cli = (ROOT / cli).resolve()
    if not cli.exists() and sys.platform.startswith("win"):
        cli = cli.with_suffix(".exe")
    if not cli.exists():
        raise SystemExit(f"CLI not found: {cli}")
    rng = random.Random(args.seed)
    unitary = special_cases() + random_unitary(max(0, args.count - len(special_cases())), rng, "unitary", False)
    unitary = unitary[: args.count]
    clifford = random_unitary(args.clifford_count, rng, "clifford", True)
    dynamic = dynamic_cases(args.dynamic_count, rng)
    rust_vectors = run_rust_vectors(cli, unitary + clifford)
    failures = []
    max_numpy = max_qiskit = max_stim = 0.0
    qft_checks = 0
    for case in unitary + clifford:
        expected_np = sim_numpy(case["gates"], case["n"])
        actual_rust = rust_vectors.get(case["id"])
        if actual_rust is None:
            failures.append({"id": case["id"], "reason": "rust vector missing"})
            continue
        l2, comp, ov = phase_compare(actual_rust, expected_np)
        max_numpy = max(max_numpy, l2)
        if l2 > 1e-10 or comp > 1e-10 or ov < 1e-12:
            failures.append({"id": case["id"], "oracle": "numpy", "l2": l2, "max": comp, "qasm": qasm_for(case["n"], case["gates"])})
        qc = qiskit_for(case["n"], case["gates"])
        expected_q = Statevector.from_instruction(qc).data
        l2q, compq, ovq = phase_compare(actual_rust, np.asarray(expected_q))
        max_qiskit = max(max_qiskit, l2q)
        if l2q > 1e-10 or compq > 1e-10 or ovq < 1e-12:
            failures.append({"id": case["id"], "oracle": "qiskit", "l2": l2q, "max": compq})
        if case.get("clifford"):
            sim = stim.TableauSimulator()
            sim.set_num_qubits(case["n"])
            sim.do_circuit(stim_for(case["n"], case["gates"]))
            expected_s = np.asarray(sim.state_vector(), dtype=complex)
            if actual_rust.shape != expected_s.shape:
                failures.append({
                    "id": case["id"], "oracle": "stim-shape",
                    "rust_shape": list(actual_rust.shape), "stim_shape": list(expected_s.shape),
                    "n": case["n"], "qasm": qasm_for(case["n"], case["gates"]),
                })
                continue
            l2s, comps, ovs = phase_compare(actual_rust, expected_s)
            max_stim = max(max_stim, l2s)
            if l2s > 1e-5 or comps > 1e-5 or ovs < 1e-6:
                failures.append({"id": case["id"], "oracle": "stim", "l2": l2s, "max": comps})
        if case.get("qft"):
            qft_checks += 1
            matrix = dft(case["n"])
            expected = matrix[:, case["qft_col"]] if not case.get("qft_inverse") else matrix.conj().T[:, case["qft_col"]]
            l2d, compd, ovd = phase_compare(actual_rust, expected)
            if l2d > 1e-10 or compd > 1e-10 or ovd < 1e-12:
                failures.append({"id": case["id"], "oracle": "analytic-dft", "l2": l2d, "max": compd})

    shots = 2000
    rust_counts = run_rust_counts(cli, dynamic, shots, args.seed + 17)
    aer = AerSimulator(method="statevector")
    max_tvd = 0.0
    dynamic_checked = 0
    for index, case in enumerate(dynamic):
        qc = dynamic_qiskit(case)
        qc.measure_all(add_bits=False) if False else None
        try:
            result = aer.run(qc, shots=shots, seed_simulator=args.seed + 1000 + index).result()
            counts = result.get_counts()
        except Exception as error:  # noqa: BLE001
            failures.append({"id": case["id"], "oracle": "qiskit-aer", "error": f"{type(error).__name__}: {error}", "qasm": dynamic_qasm(case)})
            continue
        distance = tvd(rust_counts.get(case["id"], {}), counts)
        max_tvd = max(max_tvd, distance)
        dynamic_checked += 1
        if distance > 0.12:
            failures.append({"id": case["id"], "oracle": "qiskit-aer-tvd", "tvd": distance, "qasm": dynamic_qasm(case)})
    report = {
        "schema": "qrt-oracle-v2/1",
        "ok": not failures,
        "generated_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "seed": args.seed,
        "counts": {"unitary": len(unitary), "clifford": len(clifford), "dynamic": dynamic_checked},
        "qft_analytic_checks": qft_checks,
        "max_phase_l2_numpy": max_numpy,
        "max_phase_l2_qiskit": max_qiskit,
        "max_phase_l2_stim_complex64": max_stim,
        "max_dynamic_tvd": max_tvd,
        "tolerances": {"numpy_qiskit_rust_l2": 1e-10, "stim_l2_complex64": 1e-5, "dynamic_tvd": 0.12},
        "versions": {
            "qiskit": md.version("qiskit"),
            "qiskit-aer": md.version("qiskit-aer"),
            "stim": md.version("stim"),
            "numpy": np.__version__,
        },
        "failures": failures[:50],
        "cli": str(cli),
    }
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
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
