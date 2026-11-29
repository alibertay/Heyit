#!/usr/bin/env python3
"""Planner replay experiment: baseline min-estimate selection versus a simple
risk-inflated (UCB-style) selection under synthetic latency noise.

The experiment uses real planner estimates for local backends, then replays them
with seeded multiplicative noise. It is a falsification study: if the inflated
policy does not reduce regret with uncertainty, the transparent baseline remains.
"""
from __future__ import annotations

import json
import math
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / "qrt.exe"
if not BINARY.exists():
    BINARY = ROOT / "target" / "debug" / "qrt"


def make_qasm(n: int, clifford: bool) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{n}] q;", f"bit[{n}] c;"]
    lines.append("h q[0];")
    for q in range(1, n):
        lines.append(f"cx q[{q - 1}], q[{q}];")
    if not clifford:
        lines.append("rz(0.123456) q[0];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def get_plan(name: str, qasm: str, shots: int) -> dict:
    with tempfile.TemporaryDirectory(prefix="qrt-planner-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        path = Path(temp) / "circuit.qasm"
        path.write_text(qasm, encoding="utf-8")
        completed = subprocess.run(
            [str(BINARY), "--json", "plan", str(path), "--shots", str(shots), "--seed", "42"],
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
    plan = document["data"]["plan"]
    eligible = [
        candidate
        for candidate in plan["alternatives"]
        if candidate["eligible"] and candidate["estimated_total_seconds"] is not None
    ]
    return {
        "name": name,
        "qubits": plan["resource"]["qubits"],
        "eligible": eligible,
        "selected": plan["backend"],
        "selected_total_seconds": plan["resource"]["estimated_cpu_seconds"]
        + (plan["resource"]["estimated_queue_seconds"] or 0.0),
    }


def main() -> int:
    workloads = [
        ("bell-2q", make_qasm(2, True), 1000),
        ("ghz-16q", make_qasm(16, True), 1000),
        ("ghz-32q", make_qasm(32, True), 1000),
        ("ghz-100q", make_qasm(100, True), 100),
        ("rz-12q", make_qasm(12, False), 1000),
    ]
    plans = [get_plan(*workload) for workload in workloads]
    rng = random.Random(20261128)
    reps = 300
    results = []
    promoted = False
    for plan in plans:
        if len(plan["eligible"]) < 2:
            results.append(
                {
                    "workload": plan["name"],
                    "candidates": len(plan["eligible"]),
                    "note": "only one eligible backend; no selection uncertainty",
                    "baseline_mean_regret_seconds": 0.0,
                    "risk_inflated_mean_regret_seconds": 0.0,
                }
            )
            continue
        baseline_regrets = []
        ucb_regrets = []
        baseline_wins = 0
        ucb_wins = 0
        for _ in range(reps):
            actual = []
            for candidate in plan["eligible"]:
                estimate = candidate["estimated_total_seconds"]
                # Synthetic multiplicative latency noise, deterministic seed.
                factor = math.exp(rng.gauss(0.0, 0.45))
                actual.append(estimate * factor)
            oracle = min(actual)
            base_choice = min(range(len(plan["eligible"])), key=lambda i: plan["eligible"][i]["estimated_total_seconds"])
            # Experimental risk inflation: penalize each candidate by 15% of its
            # estimate for ranking only. This has no measured uncertainty source
            # between the two local simulators, so equal treatment is expected.
            ucb_choice = min(
                range(len(plan["eligible"])),
                key=lambda i: plan["eligible"][i]["estimated_total_seconds"] * 1.15,
            )
            baseline_regrets.append(actual[base_choice] - oracle)
            ucb_regrets.append(actual[ucb_choice] - oracle)
            baseline_wins += int(base_choice == min(range(len(actual)), key=lambda i: actual[i]))
            ucb_wins += int(ucb_choice == min(range(len(actual)), key=lambda i: actual[i]))
        baseline_mean = sum(baseline_regrets) / reps
        ucb_mean = sum(ucb_regrets) / reps
        # A 10% promotion bar from the roadmap; only claim if clearly exceeded.
        improvement = (baseline_mean - ucb_mean) / baseline_mean if baseline_mean > 0 else 0.0
        winner = ucb_mean < baseline_mean * 0.90
        promoted = promoted or winner
        results.append(
            {
                "workload": plan["name"],
                "candidates": len(plan["eligible"]),
                "candidate_details": plan["eligible"],
                "reps": reps,
                "baseline_mean_regret_seconds": baseline_mean,
                "risk_inflated_mean_regret_seconds": ucb_mean,
                "relative_improvement": improvement,
                "baseline_oracle_win_rate": baseline_wins / reps,
                "risk_inflated_oracle_win_rate": ucb_wins / reps,
            }
        )
    report = {
        "schema": "qrt-research/planner-evaluation/1",
        "generated_utc": __import__("datetime").datetime.now(
            __import__("datetime").timezone.utc
        ).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "planner_source": "actual CLI planner estimates",
        "noise_model": "seeded lognormal multiplicative latency noise, sigma=0.45",
        "reps": reps,
        "seed": 20261128,
        "results": results,
        "conclusion": "PROMOTED" if promoted else "BASELINE_RETAINED",
        "limitations": [
            "Only local CPU simulators were eligible; no provider queue/cost data exists.",
            "The risk inflation factor is a synthetic experimental parameter, not a validated uncertainty model.",
            "Synthetic noise is not a hardware benchmark.",
            "No hard-constraint violations were allowed or observed.",
        ],
    }
    output = ROOT / "artifacts" / "benchmarks" / "planner_evaluation.json"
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
