#!/usr/bin/env python3
"""N04 evidence: packed-tableau stabilizer parity, large cases, latency and RSS.

Compares QRT Clifford sampling against Stim on deterministic sign cases and
random Clifford circuits, runs 100/500/1000-qubit GHZ cases through the Rust
benchmark example, verifies non-Clifford rejection, and records the measured
pre-optimization baseline retained from this session.
"""
from __future__ import annotations

import json
import os
import platform
import random
import statistics
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

import psutil
import stim
from scipy import stats

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "release" / "qrt.exe"
if not CLI.exists():
    CLI = ROOT / "target" / "release" / "qrt"
EXAMPLE = ROOT / "target" / "release" / "examples" / "stabilizer_bench.exe"
if not EXAMPLE.exists():
    EXAMPLE = ROOT / "target" / "release" / "examples" / "stabilizer_bench"


def run(command: list[str], timeout: int = 900) -> dict:
    start = time.perf_counter()
    print("RUN", " ".join(map(str, command)), flush=True)
    stdout_file = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    stderr_file = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(
        command,
        cwd=str(ROOT),
        stdout=stdout_file,
        stderr=stderr_file,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    peak = 0
    timed_out = False
    while proc.poll() is None:
        if time.perf_counter() - start > timeout:
            proc.kill()
            proc.wait(timeout=10)
            timed_out = True
            break
        try:
            info = psutil.Process(proc.pid).memory_info()
            peak = max(peak, getattr(info, "peak_wset", info.rss))
        except psutil.Error:
            pass
        time.sleep(0.002)
    proc.wait()
    stdout_file.seek(0)
    stderr_file.seek(0)
    stdout = stdout_file.read()
    stderr = stderr_file.read()
    stdout_file.close()
    stderr_file.close()
    return {
        "command": command,
        "exit_code": None if timed_out else proc.returncode,
        "timed_out": timed_out,
        "wall_seconds": round(time.perf_counter() - start, 6),
        "peak_rss_bytes": peak,
        "stdout_tail": stdout[-64000:],
        "stderr_tail": stderr[-4000:],
    }


def parse_last_json(result: dict) -> dict | None:
    lines = [line for line in result["stdout_tail"].splitlines() if line.strip()]
    if not lines:
        return None
    try:
        return json.loads(lines[-1])
    except json.JSONDecodeError:
        return None


def qasm_header(n: int) -> list[str]:
    return ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]


def stim_circuit(lines: list[str]) -> stim.Circuit:
    return stim.Circuit("\n".join(lines))


def random_clifford_ops(n: int, depth: int, seed: int) -> list[tuple]:
    rng = random.Random(seed)
    one = ["h", "s", "sdg", "x", "y", "z"]
    two = ["cx", "cz", "swap"]
    ops: list[tuple] = []
    for _ in range(depth):
        if rng.random() < 0.6 or n < 2:
            ops.append((rng.choice(one), rng.randrange(n)))
        else:
            q0, q1 = rng.sample(range(n), 2)
            ops.append((rng.choice(two), q0, q1))
    return ops


def ops_to_qasm(ops: list[tuple], n: int) -> str:
    lines = qasm_header(n)
    for op in ops:
        if len(op) == 2:
            lines.append(f"{op[0]} q[{op[1]}];")
        else:
            lines.append(f"{op[0]} q[{op[1]}], q[{op[2]}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def ops_to_stim_unitary(ops: list[tuple]) -> stim.Circuit:
    name = {"sdg": "S_DAG", "cx": "CX", "cz": "CZ", "swap": "SWAP"}
    lines: list[str] = []
    for op in ops:
        gate = name.get(op[0], op[0].upper())
        if len(op) == 2:
            lines.append(f"{gate} {op[1]}")
        else:
            lines.append(f"{gate} {op[1]} {op[2]}")
    return stim_circuit(lines)


def stim_exact_distribution(ops: list[tuple], n: int) -> dict[str, float]:
    tableau = stim.Tableau.from_circuit(ops_to_stim_unitary(ops))
    vector = tableau.to_state_vector()
    probabilities: dict[str, float] = {}
    for index, amplitude in enumerate(vector):
        probability = float(abs(amplitude) ** 2)
        if probability <= 1e-12:
            continue
        key = "".join(
            "1" if (index >> k) & 1 else "0" for k in range(n - 1, -1, -1)
        )
        probabilities[key] = probabilities.get(key, 0.0) + probability
    return probabilities


def chi_square_test(
    observed_counts: dict[str, int], expected_probabilities: dict[str, float], shots: int
) -> dict:
    extra = set(observed_counts) - set(expected_probabilities)
    keys = list(expected_probabilities)
    expected = [expected_probabilities[key] * shots for key in keys]
    observed = [observed_counts.get(key, 0) for key in keys]
    kept_expected = []
    kept_observed = []
    residual_expected = 0.0
    residual_observed = 0.0
    for obs, exp in zip(observed, expected):
        if exp >= 5.0:
            kept_expected.append(exp)
            kept_observed.append(obs)
        else:
            residual_expected += exp
            residual_observed += obs
    if residual_expected > 0:
        kept_expected.append(residual_expected)
        kept_observed.append(residual_observed)
    for key in extra:
        residual_observed += observed_counts[key]
    if extra:
        return {
            "chi_square": None,
            "dof": None,
            "p_value": 0.0,
            "unexpected_outcomes": sorted(extra),
            "pass": False,
        }
    chi_square = sum(
        (obs - exp) ** 2 / exp for obs, exp in zip(kept_observed, kept_expected)
    )
    dof = max(1, len(kept_expected) - 1)
    p_value = float(stats.chi2.sf(chi_square, dof))
    return {
        "chi_square": chi_square,
        "dof": dof,
        "p_value": p_value,
        "unexpected_outcomes": [],
        "pass": p_value > 1e-6,
    }


def run_qrt_counts(path: Path, shots: int, seed: int) -> tuple[dict[str, int], dict]:
    result = run(
        [
            str(CLI),
            "--json",
            "--no-store",
            "run",
            str(path),
            "--shots",
            str(shots),
            "--seed",
            str(seed),
            "--backend",
            "local-stabilizer",
        ]
    )
    if result["exit_code"] != 0:
        raise RuntimeError(result["stderr_tail"][-1000:])
    payload = json.loads(result["stdout_tail"])
    body = payload.get("data", payload)
    counts = body["outcome"]["result"]["counts"]["counts"]
    return counts, result


def stim_counts(circuit: stim.Circuit, shots: int, seed: int) -> dict[str, int]:
    sampler = circuit.compile_sampler(seed=seed)
    samples = sampler.sample(shots)
    counts: Counter[str] = Counter()
    for row in samples:
        counts["".join("1" if value else "0" for value in row[::-1])] += 1
    return dict(counts)


def main() -> int:
    report: dict = {
        "schema": "qrt-stabilizer-perf-evidence/1",
        "generated_unix": int(time.time()),
        "platform": {
            "machine": platform.machine(),
            "processor": platform.processor(),
            "os": platform.platform(),
            "logical_cpus": psutil.cpu_count(logical=True),
        },
        "stim_version": stim.__version__,
        "commands": [],
        "parity": [],
        "sign_cases": [],
        "large_cases": [],
        "baseline_before_n04": {
            "source": (
                "Measured in this session with the same stabilizer_bench example and "
                "GHZ/shot protocol before the packed-tableau rewrite."
            ),
            "shots": 20,
            "repeats": 2,
            "runs": [
                {"qubits": 100, "timings_ms": [63.4429, 63.5563], "median_ms": 63.4996},
                {"qubits": 500, "timings_ms": [5687.829, 5633.3169], "median_ms": 5660.573},
                {"qubits": 1000, "timings_ms": [44998.8681, 45381.0995], "median_ms": 45189.984},
            ],
        },
    }

    for command in (
        ["cargo", "build", "--release", "-p", "qrt-cli"],
        ["cargo", "build", "--release", "-p", "qrt-sim", "--example", "stabilizer_bench"],
    ):
        result = run(command)
        report["commands"].append(result)
        if result["exit_code"] != 0:
            report["pass"] = False
            out = ROOT / "artifacts" / "reports" / "stabilizer_perf.json"
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(report, indent=2), encoding="utf-8")
            print(json.dumps(report, indent=2))
            return 1

    tests = [
        "stabilizer::tests::ghz_500_and_1000_qubits_are_tractable",
        "stabilizer::tests::terminal_fast_path_matches_trajectory_replay_exactly",
        "stabilizer::tests::nontrivial_clifford_signs_are_deterministic",
        "stabilizer::tests::non_clifford_is_rejected",
        "stabilizer::tests::sg_adg_and_swap_update_phases",
        "stabilizer::tests::cancellation_is_observed_for_stabilizer_sampling",
    ]
    report["rust_tests"] = []
    for test in tests:
        result = run(["cargo", "test", "-p", "qrt-sim", "--release", test])
        result["test"] = test
        report["rust_tests"].append(result)

    sign_cases = [
        ("X S", ["x q[0];", "s q[0];"], "1", ["X 0", "S 0", "M 0"]),
        ("X Sdg", ["x q[0];", "sdg q[0];"], "1", ["X 0", "S_DAG 0", "M 0"]),
        ("Y", ["y q[0];"], "1", ["Y 0", "M 0"]),
        ("X Y", ["x q[0];", "y q[0];"], "0", ["X 0", "Y 0", "M 0"]),
        ("H Z H", ["h q[0];", "z q[0];", "h q[0];"], "1", ["H 0", "Z 0", "H 0", "M 0"]),
        (
            "H S S H",
            ["h q[0];", "s q[0];", "s q[0];", "h q[0];"],
            "1",
            ["H 0", "S 0", "S 0", "H 0", "M 0"],
        ),
    ]
    with tempfile.TemporaryDirectory(prefix="qrt-stab-n04-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp_path = Path(temp)
        for label, gates, expected, stim_lines in sign_cases:
            path = temp_path / f"sign_{label.replace(' ', '_')}.qasm"
            qasm = qasm_header(1) + gates + ["c = measure q;"]
            path.write_text("\n".join(qasm) + "\n", encoding="utf-8")
            qrt, qrt_run = run_qrt_counts(path, 64, 7)
            stim_counts_value = stim_counts(stim_circuit(stim_lines), 64, 7)
            report["sign_cases"].append(
                {
                    "label": label,
                    "expected_outcome": expected,
                    "qrt_counts": qrt,
                    "stim_counts": stim_counts_value,
                    "qrt_exact": qrt == {expected: 64},
                    "stim_exact": stim_counts_value == {expected: 64},
                    "qrt_peak_rss_bytes": qrt_run["peak_rss_bytes"],
                }
            )

        for n in (4, 5, 6, 7, 8):
            for circuit_index in range(2):
                seed = 1000 * n + circuit_index
                ops = random_clifford_ops(n, depth=16, seed=seed)
                path = temp_path / f"random_{n}_{circuit_index}.qasm"
                path.write_text(ops_to_qasm(ops, n), encoding="utf-8")
                shots = 50000
                qrt, qrt_run = run_qrt_counts(path, shots, seed)
                exact = stim_exact_distribution(ops, n)
                keys = set(qrt) | set(exact)
                distance = 0.5 * sum(
                    abs(qrt.get(key, 0) / shots - exact.get(key, 0.0)) for key in keys
                )
                statistic = chi_square_test(qrt, exact, shots)
                report["parity"].append(
                    {
                        "qubits": n,
                        "circuit_index": circuit_index,
                        "seed": seed,
                        "depth": 16,
                        "shots": shots,
                        "tvd_vs_stim_exact": distance,
                        "chi_square": statistic,
                        "qrt_outcomes": len(qrt),
                        "stim_nonzero_outcomes": len(exact),
                        "qrt_peak_rss_bytes": qrt_run["peak_rss_bytes"],
                        "pass": statistic["pass"],
                    }
                )

    for n in (100, 500, 1000):
        result = run(
            [
                str(EXAMPLE),
                "--qubits",
                str(n),
                "--shots",
                "20",
                "--repeats",
                "3",
                "--seed",
                "42",
            ]
        )
        payload = parse_last_json(result)
        report["large_cases"].append(
            {
                "qubits": n,
                "shots": 20,
                "exit_code": result["exit_code"],
                "wall_seconds": result["wall_seconds"],
                "peak_rss_bytes": result["peak_rss_bytes"],
                "payload": payload,
            }
        )
        circuit = stim_circuit(
            ["H 0"]
            + [f"CX {q - 1} {q}" for q in range(1, n)]
            + [f"M {q}" for q in range(n)]
        )
        start = time.perf_counter()
        sampler = circuit.compile_sampler(seed=42)
        sampled = sampler.sample(20)
        stim_seconds = time.perf_counter() - start
        zeros = "0" * n
        ones = "1" * n
        stim_keys = {
            "".join("1" if value else "0" for value in row[::-1]) for row in sampled
        }
        report["large_cases"][-1]["stim_seconds_in_process"] = stim_seconds
        report["large_cases"][-1]["stim_keys_are_ghz"] = stim_keys <= {zeros, ones}

    non_clifford = ROOT / "artifacts" / "tmp" / "non_clifford_n04.qasm"
    non_clifford.parent.mkdir(parents=True, exist_ok=True)
    non_clifford.write_text(
        "\n".join(qasm_header(1) + ["t q[0];", "c = measure q;"]) + "\n",
        encoding="utf-8",
    )
    rejection = run(
        [
            str(CLI),
            "--json",
            "--no-store",
            "run",
            str(non_clifford),
            "--shots",
            "4",
            "--backend",
            "local-stabilizer",
        ]
    )
    rejection_text = (rejection["stderr_tail"] + rejection["stdout_tail"]).lower()
    report["non_clifford_rejection"] = {
        "exit_code": rejection["exit_code"],
        "stderr_tail": rejection["stderr_tail"],
        "ok": rejection["exit_code"] != 0
        and (
            "unsupported" in rejection_text
            or "not supported" in rejection_text
            or "clifford" in rejection_text
        ),
    }

    checks = [
        all(case["qrt_exact"] and case["stim_exact"] for case in report["sign_cases"]),
        all(entry["pass"] for entry in report["parity"]),
        all(
            entry["exit_code"] == 0
            and entry.get("payload")
            and entry["payload"]["distinct_outcomes"] <= 2
            for entry in report["large_cases"]
        ),
        all(entry.get("stim_keys_are_ghz") for entry in report["large_cases"]),
        report["non_clifford_rejection"]["ok"],
        all(result["exit_code"] == 0 for result in report["rust_tests"]),
    ]
    report["pass"] = all(checks)
    out = ROOT / "artifacts" / "reports" / "stabilizer_perf.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["pass"] else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
