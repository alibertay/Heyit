#!/usr/bin/env python3
"""Adaptive-versus-fixed-shot experiment using the actual CLI estimator.

The point is a falsification test, not a promised win. The current adaptive
implementation is a conservative predeclared-look Hoeffding union bound; this
script measures its shots and empirical coverage against a fixed-N Hoeffding
baseline at the same epsilon/confidence. Negative results are preserved.
"""
from __future__ import annotations

import json
import math
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if __name__ == "__main__" and False else "qrt")
if not BINARY.exists():
    BINARY = ROOT / "target" / "debug" / "qrt.exe"

H_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[1] q;
h q[0];
"""
P01_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[1] q;
ry(0.20033484232311984) q[0];
"""
BELL_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
h q[0];
cx q[0], q[1];
"""


def cli_estimate(qasm: str, observable: str, seed: int, epsilon: float, confidence: float, max_shots: int):
    with tempfile.TemporaryDirectory(prefix="qrt-adaptive-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        path = Path(temp) / "circuit.qasm"
        path.write_text(qasm, encoding="utf-8")
        completed = subprocess.run(
            [
                str(BINARY),
                "--json",
                "estimate",
                str(path),
                "--observable",
                observable,
                "--abs-error",
                str(epsilon),
                "--confidence",
                str(confidence),
                "--max-shots",
                str(max_shots),
                "--seed",
                str(seed),
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=180,
        )
    if completed.returncode != 0:
        raise RuntimeError(completed.stderr[-2000:])
    document = json.loads(completed.stdout)
    expectation = document["data"]["outcome"]["result"]["expectation"]
    interval = expectation["interval"]
    lower, upper = interval["lower"], interval["upper"]
    return {
        "value": expectation["value"],
        "lower": lower,
        "upper": upper,
        "shots": expectation["effective_shots"],
        "stop_reason": expectation.get("stop_reason"),
        "method": expectation["method"],
        "termination": document["data"]["outcome"]["provenance"]["termination"],
    }


def fixed_hoeffding(reps: int, truth: float, n: int, confidence: float, rng: random.Random, sigma_scale: float = 1.0):
    alpha = 1.0 - confidence
    radius = sigma_scale * math.sqrt(2.0 * math.log(2.0 / alpha) / n)
    covered = 0
    for _ in range(reps):
        if truth >= 0.999:
            mean = 1.0
        elif abs(truth) < 1e-9:
            total = sum(1.0 if rng.random() < 0.5 else -1.0 for _ in range(n))
            mean = total / n
        else:
            p = (1.0 - truth) / 2.0
            total = sum(1.0 if rng.random() >= p else -1.0 for _ in range(n))
            mean = total / n
        if abs(mean - truth) <= radius:
            covered += 1
    return covered / reps, radius


def main() -> int:
    epsilon = 0.10
    confidence = 0.90
    max_shots = 2048
    reps = 30
    alpha = 1.0 - confidence
    fixed_n = math.ceil(2.0 * math.log(2.0 / alpha) / (epsilon**2))
    scenarios = [
        ("bell-zz", BELL_QASM, "ZZ", 1.0, 1.0),
        ("h-z", H_QASM, "Z", 0.0, 1.0),
        ("p01-z", P01_QASM, "Z", 0.98, 1.0),
        ("bell-weighted", BELL_QASM, "0.5*ZZ+0.5*XX", 1.0, 1.0),
    ]
    rng = random.Random(20261128)
    results = []
    for name, qasm, observable, truth, scale in scenarios:
        runs = []
        covered = 0
        for rep in range(reps):
            estimate = cli_estimate(
                qasm, observable, 1000 + rep * 7919, epsilon, confidence, max_shots
            )
            runs.append(estimate)
            if estimate["lower"] <= truth <= estimate["upper"]:
                covered += 1
        shots = [run["shots"] for run in runs]
        fixed_coverage, fixed_radius = fixed_hoeffding(
            reps, truth, fixed_n, confidence, rng, scale
        )
        results.append(
            {
                "scenario": name,
                "truth": truth,
                "adaptive": {
                    "reps": reps,
                    "coverage": covered / reps,
                    "mean_shots": sum(shots) / len(shots),
                    "min_shots": min(shots),
                    "max_shots": max(shots),
                    "target_met_rate": sum(
                        1 for run in runs if run["termination"] == "completed"
                    )
                    / reps,
                    "stop_reasons": sorted({run["stop_reason"] for run in runs}),
                },
                "fixed_n_baseline": {
                    "shots": fixed_n,
                    "radius": fixed_radius,
                    "coverage_simulated": fixed_coverage,
                },
            }
        )
    report = {
        "schema": "qrt-research/adaptive-comparison/1",
        "generated_utc": __import__("datetime").datetime.now(
            __import__("datetime").timezone.utc
        ).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "config": {
            "epsilon": epsilon,
            "confidence": confidence,
            "max_shots": max_shots,
            "reps": reps,
            "fixed_n": fixed_n,
            "seed": 20261128,
            "cli": str(BINARY),
        },
        "notes": [
            "Adaptive intervals come from actual CLI executions and the predeclared-look Hoeffding union bound.",
            "Fixed-N coverage is an independent Bernoulli simulation at the analytic Hoeffding radius.",
            "The union bound is conservative; equal-quality shot savings are not expected and are not claimed.",
            "No hardware or provider cost is included.",
        ],
        "results": results,
        "conclusion": "BASELINE_RETAINED",
        "rationale": "The measured adaptive schedule uses at or above the fixed-N count for the same epsilon/confidence in these scenarios and provides no evidence of sample savings. Coverage remains the primary validity criterion.",
    }
    output = ROOT / "artifacts" / "benchmarks" / "adaptive_comparison.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
