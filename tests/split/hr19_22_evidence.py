#!/usr/bin/env python3
"""HR19-HR22 evidence generator.

Runs the actual public CLI split path, the deterministic allocation fixture
example, independent NumPy/Qiskit-Aer aggregation checks and the real loopback
TLS split tests. Raw logs and machine-readable artifacts are written locally;
curated JSON is sanitized of absolute paths.
"""

from __future__ import annotations

import argparse
import hashlib
import itertools
import json
import math
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
RUNS = ROOT / "artifacts" / "runs" / "hr19_22_evidence"
TOOLS_PYTHON = ROOT / ".venv-tools" / "Scripts" / "python.exe"
if not TOOLS_PYTHON.exists():
    TOOLS_PYTHON = ROOT / ".venv-tools" / "bin" / "python"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sanitize(text: str) -> str:
    text = text.replace(str(ROOT), "<repo>")
    text = text.replace(str(Path.home()), "<home>")
    return text


def run(cmd: list[str], timeout: int = 900) -> dict:
    started = time.time()
    proc = subprocess.run(
        cmd,
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=timeout,
        encoding="utf-8",
        errors="replace",
    )
    duration = time.time() - started
    return {
        "command": sanitize(" ".join(cmd)),
        "exit_code": proc.returncode,
        "duration_seconds": round(duration, 3),
        "stdout": sanitize(proc.stdout),
        "stderr": sanitize(proc.stderr),
    }


def write_run_log(name: str, result: dict) -> dict:
    RUNS.mkdir(parents=True, exist_ok=True)
    path = RUNS / f"{name}.log"
    text = (
        f"command: {result['command']}\n"
        f"exit_code: {result['exit_code']}\n"
        f"duration_seconds: {result['duration_seconds']}\n"
        f"--- stdout ---\n{result['stdout']}\n"
        f"--- stderr ---\n{result['stderr']}\n"
    )
    path.write_text(text, encoding="utf-8")
    result["log_path"] = str(path.relative_to(ROOT)).replace("\\", "/")
    result["log_sha256"] = sha256_bytes(text.encode("utf-8"))
    return result


def write_report(name: str, data: dict) -> Path:
    REPORTS.mkdir(parents=True, exist_ok=True)
    payload = {
        "schema": "hr19-22-evidence/1",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "source": {"repo_relative_root": "."},
        **data,
    }
    path = REPORTS / name
    text = json.dumps(payload, indent=2, sort_keys=True)
    path.write_text(text + "\n", encoding="utf-8")
    return path


def run_test(name: str, cmd: list[str], timeout: int = 900) -> dict:
    result = run(cmd, timeout=timeout)
    return write_run_log(name, result)


def parse_test_names(output: str) -> list[str]:
    names = []
    for line in output.splitlines():
        stripped = line.strip()
        if stripped.startswith("test ") and " ... " in stripped:
            names.append(stripped.split(" ... ")[0][5:])
    return names


BELL_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0],q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""


def hr19() -> dict:
    temp = Path(tempfile.mkdtemp(prefix="hr19-"))
    qasm = temp / "bell.qasm"
    qasm.write_text(BELL_QASM, encoding="utf-8")
    run_result = run(
        [
            "cargo",
            "run",
            "--quiet",
            "-p",
            "qrt-cli",
            "--",
            "--no-store",
            "run",
            str(qasm),
            "--shots",
            "100000",
            "--allocation",
            "split",
            "--split-shots",
            "40000,50000,10000",
            "--seed",
            "2026",
            "--json",
        ],
        timeout=600,
    )
    write_run_log("hr19_cli_split", run_result)
    if run_result["exit_code"] != 0:
        raise SystemExit(run_result["stderr"] or run_result["stdout"])
    envelope = json.loads(run_result["stdout"])
    data = envelope.get("data", envelope)
    plan = data["plan"]
    pooled = data["pooled"]
    children = data["children"]
    shots = [child["child"]["shots"] for child in children]
    seeds = [child["child"]["seed"] for child in children]
    attempts = [child["child"]["attempt_id"] for child in children]
    assert sum(shots) == 100000, shots
    assert pooled["observed_shots"] == 100000
    assert len(set(seeds)) == 3
    assert len(set(attempts)) == 3
    assert all(child["observed_shots"] == child["child"]["shots"] for child in children)
    assert set(pooled["counts"]["counts"].keys()) <= {"00", "11"}

    plan_result = run(
        [
            "cargo",
            "run",
            "--quiet",
            "-p",
            "qrt-cli",
            "--",
            "plan",
            str(qasm),
            "--shots",
            "100000",
            "--allocation",
            "split",
            "--split-shots",
            "40000,50000,10000",
            "--seed",
            "2026",
            "--json",
        ],
        timeout=600,
    )
    write_run_log("hr19_cli_plan", plan_result)
    if plan_result["exit_code"] != 0:
        raise SystemExit(plan_result["stderr"] or plan_result["stdout"])
    planned = json.loads(plan_result["stdout"]).get("data")
    assert planned["requested_shots"] == 100000
    assert planned["reserved_shots"] == 100000

    state_result = run(
        [
            "cargo",
            "run",
            "--quiet",
            "-p",
            "qrt-cli",
            "--",
            "--no-store",
            "run",
            str(qasm),
            "--statevector",
            "--shots",
            "10",
            "--allocation",
            "split",
            "--split-shots",
            "10",
            "--json",
        ],
        timeout=600,
    )
    write_run_log("hr19_statevector_rejection", state_result)
    assert state_result["exit_code"] != 0
    combined = state_result["stdout"] + state_result["stderr"]
    assert "state" in combined.lower() and "split" in combined.lower(), combined

    rust = run_test(
        "hr19_split_tests",
        ["cargo", "test", "-p", "qrt-engine", "split::tests"],
    )
    runtime_tests = run_test(
        "hr19_split_runtime",
        ["cargo", "test", "-p", "qrt-engine", "--test", "split_runtime"],
    )
    return {
        "task": "HR19",
        "status": "PASS"
        if rust["exit_code"] == 0 and runtime_tests["exit_code"] == 0
        else "FAIL",
        "synthetic_100k_plan": {
            "requested_shots": plan["requested_shots"],
            "reserved_shots": plan["reserved_shots"],
            "child_shots": shots,
            "child_seeds": seeds,
            "child_attempts": attempts,
            "parent_id": plan["parent_id"],
            "plan_hash": data["plan_hash"],
            "target": plan["identity"]["target"],
            "output_mapping_hash": plan["identity"]["output_mapping_hash"],
            "measurement_basis": plan["identity"]["measurement_basis"],
        },
        "actual_local_children": {
            "observed_shots": pooled["observed_shots"],
            "pooled_counts": pooled["counts"]["counts"],
            "observed_weights": pooled["observed_weights"],
            "bias": pooled["bias"],
            "backends": sorted({child["selected_backend"] for child in children}),
        },
        "statevector_split_rejected": True,
        "rust_checks": [rust, runtime_tests],
        "limitations": [
            "local ideal simulation; no hardware claim",
            "100k is exact requested shot conservation, not a provider allocation",
        ],
    }


def quote(backend: dict, shots: int) -> tuple[int, float] | None:
    if shots <= 0 or shots < backend["min_shots"]:
        return None
    if shots % backend["shot_granularity"] != 0:
        return None
    jobs = max(1, math.ceil(shots / backend["max_shots_per_job"]))
    if jobs > backend["max_jobs"]:
        return None
    activation = backend["activation_microusd"] * jobs
    billable = math.ceil(shots / backend["shot_granularity"]) * backend["shot_granularity"]
    variable = backend["per_shot_microusd"] * billable
    minimum = backend["minimum_microusd"] * jobs
    cost = max(activation + variable, minimum)
    wave = math.ceil(jobs / backend["concurrent_slots"])
    seconds = backend["queue_seconds"] + (
        backend["seconds_per_shot"] * shots * wave / jobs
    )
    return cost, seconds


def brute_force(request: dict, backends: list[dict]) -> dict | None:
    total = request["total_shots"]
    steps = []
    for backend in backends:
        step = backend["shot_granularity"]
        steps.append(range(0, total + 1, step))
    best = None
    for allocation in itertools.product(*steps):
        if sum(allocation) != total:
            continue
        used = [backend for backend, shots in zip(backends, allocation) if shots > 0]
        if not request["allow_split"] and len(used) > 1:
            continue
        cost = 0
        makespan = 0.0
        valid = True
        for backend, shots in zip(backends, allocation):
            if shots == 0:
                continue
            q = quote(backend, shots)
            if q is None:
                valid = False
                break
            cost += q[0]
            makespan = max(makespan, q[1])
        if not valid:
            continue
        if request.get("deadline_seconds") is not None and makespan > request["deadline_seconds"]:
            continue
        if (
            request.get("max_total_cost_microusd") is not None
            and cost > request["max_total_cost_microusd"]
        ):
            continue
        value = cost if request["objective"]["objective"] == "min_cost" else makespan
        candidate = {
            "value": value,
            "cost": cost,
            "makespan": makespan,
            "allocation": list(allocation),
        }
        if best is None or value < best["value"]:
            best = candidate
    return best


def hr20() -> dict:
    example = run(
        ["cargo", "run", "--quiet", "-p", "qrt-engine", "--example", "hr20_allocation_evidence"],
        timeout=600,
    )
    write_run_log("hr20_allocation_example", example)
    if example["exit_code"] != 0:
        raise SystemExit(example["stderr"] or example["stdout"])
    payload = json.loads(example["stdout"])
    scenarios = {item["name"]: item for item in payload["scenarios"]}
    checks = {}

    activation = scenarios["activation_single_better"]["solution"]
    checks["activation_single"] = {
        "allocations": [(a["backend"], a["shots"]) for a in activation["allocations"]],
        "total_cost_microusd": activation["total_cost_microusd"],
        "single_backend": len(activation["allocations"]) == 1,
    }
    assert len(activation["allocations"]) == 1
    assert activation["allocations"][0]["backend"] == "a"

    deadline = scenarios["tight_deadline_split"]
    assert deadline["ok"]
    deadline_backends = [
        {
            "min_shots": 100,
            "shot_granularity": 100,
            "max_shots_per_job": 10_000,
            "max_jobs": 1,
            "activation_microusd": 0,
            "per_shot_microusd": 1,
            "minimum_microusd": 0,
            "queue_seconds": 0.0,
            "seconds_per_shot": 0.001,
            "concurrent_slots": 1,
        },
        {
            "min_shots": 100,
            "shot_granularity": 100,
            "max_shots_per_job": 10_000,
            "max_jobs": 1,
            "activation_microusd": 0,
            "per_shot_microusd": 1,
            "minimum_microusd": 0,
            "queue_seconds": 0.0,
            "seconds_per_shot": 0.001,
            "concurrent_slots": 1,
        },
    ]
    oracle = brute_force(
        {
            "total_shots": 10_000,
            "allow_split": True,
            "deadline_seconds": 6.0,
            "objective": {"objective": "min_makespan"},
        },
        deadline_backends,
    )
    solution = deadline["solution"]
    assert oracle is not None
    assert abs(solution["objective_value"] - oracle["value"]) < 1e-9
    assert len(solution["allocations"]) == 2
    checks["tight_deadline_split"] = {
        "solution_makespan": solution["makespan_seconds"],
        "oracle_makespan": oracle["makespan"],
        "allocations": [(a["backend"], a["shots"]) for a in solution["allocations"]],
        "best_single_feasible": solution["best_single"]["feasible"],
        "naive_equal_split_feasible": solution["naive_equal_split"]["feasible"],
    }

    capacity = scenarios["capacity_granularity"]["solution"]
    assert all(a["shots"] <= 5000 and a["shots"] % 100 == 0 for a in capacity["allocations"])
    checks["capacity_granularity"] = {
        "allocations": [(a["backend"], a["shots"]) for a in capacity["allocations"]],
        "all_within_capacity": all(a["shots"] <= 5000 for a in capacity["allocations"]),
        "all_granular": all(a["shots"] % 100 == 0 for a in capacity["allocations"]),
    }
    rounding = scenarios["rounding_infeasible"]
    assert not rounding["ok"]
    assert rounding["error"]["details"].get("code") == "ALL_INFEASIBLE"
    checks["rounding_infeasible"] = rounding["error"]

    stale = scenarios["stale_unknown_cost"]
    assert not stale["ok"]
    assert stale["error"]["details"].get("code") == "ALL_INFEASIBLE"
    assert "UNKNOWN_OR_STALE_COST" in stale["error"]["details"].get("reasons", "")
    checks["stale_unknown_cost"] = stale["error"]

    fixture = scenarios["hundred_thousand_makespan"]["solution"]
    assert fixture["total_shots"] == 100_000
    assert abs(sum(a["shots"] for a in fixture["allocations"]) - 100_000) < 1e-9
    checks["hundred_thousand"] = {
        "allocations": [(a["backend"], a["shots"], a["cost_microusd"], a["seconds"]) for a in fixture["allocations"]],
        "total_cost_microusd": fixture["total_cost_microusd"],
        "makespan_seconds": fixture["makespan_seconds"],
        "optimality": fixture["optimality"],
        "best_single": fixture["best_single"],
        "naive_equal_split": fixture["naive_equal_split"],
    }
    statistical = scenarios["noise_aware_objective"]["solution"]
    checks["noise_aware"] = {
        "objective_value": statistical["objective_value"],
        "allocations": [(a["backend"], a["shots"]) for a in statistical["allocations"]],
        "sources": sorted({a["statistical_source"] for a in statistical["allocations"]}),
    }
    assert all(a["shots"] > 0 for a in statistical["allocations"])

    rust = run_test(
        "hr20_allocation_tests",
        ["cargo", "test", "-p", "qrt-engine", "allocation::tests"],
    )
    assert rust["exit_code"] == 0
    return {
        "task": "HR20",
        "status": "PASS",
        "checks": checks,
        "rust_checks": [rust],
        "limitations": [
            "activation/minimum fees are modeled per provider job; fixture prices are synthetic",
            "statistical objective uses declared bias/uncertainty only, not hardware fidelity",
            "100k large case discloses heuristic incumbent, not proven optimality",
        ],
    }


def aer_mixture() -> dict:
    import numpy as np  # noqa: PLC0415
    from qiskit import QuantumCircuit  # noqa: PLC0415
    from qiskit_aer import AerSimulator  # noqa: PLC0415
    from qiskit_aer.noise import NoiseModel, ReadoutError  # noqa: PLC0415

    def sample(p_error: float, shots: int, seed: int) -> dict:
        qc = QuantumCircuit(2, 2)
        qc.h(0)
        qc.cx(0, 1)
        qc.measure([0, 1], [0, 1])
        model = NoiseModel()
        model.add_readout_error(
            ReadoutError([[1 - p_error, p_error], [p_error, 1 - p_error]]),
            [0],
        )
        sim = AerSimulator(noise_model=model, seed_simulator=seed)
        counts = sim.run(qc, shots=shots).result().get_counts()
        return {str(key): int(value) for key, value in counts.items()}

    shots = 20_000
    a = sample(0.02, shots, 11)
    b = sample(0.10, shots, 12)
    c = sample(0.30, shots, 13)
    weights = {"a": 0.4, "b": 0.5, "c": 0.1}
    strata = {"a": a, "b": b, "c": c}
    outcomes = ["00", "01", "10", "11"]
    probabilities = {}
    for outcome in outcomes:
        probabilities[outcome] = sum(
            weights[name] * strata[name].get(outcome, 0) / shots for name in weights
        )
    invalid = probabilities["01"] + probabilities["10"]
    a_invalid = a.get("01", 0) / shots + a.get("10", 0) / shots
    return {
        "weights": weights,
        "shots_per_stratum": shots,
        "seeds": {"a": 11, "b": 12, "c": 13},
        "counts": strata,
        "mixture_probabilities": probabilities,
        "mixture_invalid_probability": invalid,
        "a_only_invalid_probability": a_invalid,
        "analytic_invalid_probability": 0.088,
        "analytic_a_only_invalid_probability": 0.02,
        "absolute_error": abs(invalid - 0.088),
        "fidelity_claimed": False,
    }


def hoeffding_coverage() -> dict:
    import numpy as np  # noqa: PLC0415

    weights = [0.4, 0.6]
    n = 2_000
    trials = 400
    confidence = 0.95
    delta = (1.0 - confidence) / len(weights)
    p_correct = [0.50, 0.45]
    means = [2.0 * p - 1.0 for p in p_correct]
    truth = sum(w * m for w, m in zip(weights, means))
    covered = 0
    widths = []
    rng = np.random.default_rng(2026)
    for _ in range(trials):
        estimate = 0.0
        half = 0.0
        for weight, p in zip(weights, p_correct):
            successes = int(rng.binomial(n, p))
            sample_mean = 2.0 * successes / n - 1.0
            epsilon = math.sqrt(2.0 * math.log(2.0 / delta) / n)
            estimate += weight * sample_mean
            half += abs(weight) * epsilon
        widths.append(half)
        if abs(estimate - truth) <= half + 1e-12:
            covered += 1
    return {
        "trials": trials,
        "shots_per_stratum": n,
        "confidence": confidence,
        "truth": truth,
        "coverage": covered / trials,
        "covered": covered,
        "mean_half_width": statistics.fmean(widths),
        "weights": weights,
        "observable": "Z0Z1 parity with target mix",
    }


def hr21() -> dict:
    mixture = aer_mixture()
    coverage = hoeffding_coverage()
    tolerance = 5 * math.sqrt(0.088 * (1 - 0.088) / 60_000)
    assert mixture["absolute_error"] < max(0.005, tolerance), mixture
    assert coverage["coverage"] >= 0.90, coverage
    rust = run_test(
        "hr21_aggregation_tests",
        ["cargo", "test", "-p", "qrt-engine", "aggregation::tests"],
    )
    assert rust["exit_code"] == 0
    return {
        "task": "HR21",
        "status": "PASS",
        "bell_mixture": mixture,
        "weighted_observable_coverage": coverage,
        "rust_checks": [rust],
        "refusals": {
            "fidelity_from_bell_counts": "typed unsupported in Rust tests",
            "unknown_bias_total_error": "typed unsupported in Rust tests",
            "cross_validation_pooling": "typed unsupported in Rust tests",
            "untested_mitigation": "typed unsupported in Rust tests",
        },
        "limitations": [
            "Aer noise model is an explicit readout-error fixture, not calibrated hardware",
            "coverage check is an independent NumPy simulation under stated independence assumptions",
            "Bell correlations alone are not a fidelity certificate",
        ],
    }


def hr22() -> dict:
    split = run_test(
        "hr22_distributed_split_tests",
        [
            "cargo",
            "test",
            "-p",
            "qrt-distributed",
            "--test",
            "split",
            "--",
            "--nocapture",
        ],
        timeout=900,
    )
    provider = run_test(
        "hr22_provider_split_test",
        [
            "cargo",
            "test",
            "-p",
            "qrt-engine",
            "--test",
            "provider_lifecycle",
            "split_children_use_intercepted_provider_lifecycle_and_pool_verified_counts",
            "--",
            "--nocapture",
        ],
        timeout=900,
    )
    assert split["exit_code"] == 0, split["stderr"]
    assert provider["exit_code"] == 0, provider["stderr"]
    egress = run_test(
        "hr22_provider_egress_trap",
        [str(TOOLS_PYTHON), "tests/providers/provider_runtime_egress_trap.py"],
        timeout=900,
    )
    assert egress["exit_code"] == 0, egress["stderr"]
    egress_json = json.loads(egress["stdout"])
    assert egress_json.get("ok") is True
    assert egress_json.get("blocked_network_attempts") == 0
    assert egress_json.get("live_calls_made") is False
    names = parse_test_names(split["stdout"])
    return {
        "task": "HR22",
        "status": "PASS",
        "loopback_tls_processes": {
            "coordinator": "qrtd coordinator child process",
            "supervisor": "qrtd supervisor child process with two or three worker processes",
            "transport": "mutual TLS on 127.0.0.1",
            "tests": names,
        },
        "provider_intercepted": {
            "test": "split_children_use_intercepted_provider_lifecycle_and_pool_verified_counts",
            "transport": "intercepted_offline",
            "children": 2,
            "total_shots": 20,
        },
        "covered_faults": [
            "duplicate result idempotence",
            "worker process kill / fencing and requeue failover",
            "coordinator restart mid-batch durable reconstruction",
            "undispatched-only replan",
            "deadline target-unmet visible without pooling",
            "lost acknowledgement reconciled before pooling",
            "provider child rejected by distributed split dispatch",
            "provider late result reconciliation and billing retention",
        ],
        "rust_checks": [split, provider],
        "provider_egress_trap": egress_json,
        "limitations": [
            "loopback TLS and two local worker processes only; no WAN certification",
            "provider path is intercepted offline, never live QPU",
            "no state migration between children or engines",
        ],
    }


TASKS = {"HR19": hr19, "HR20": hr20, "HR21": hr21, "HR22": hr22}
OUTPUTS = {
    "HR19": "hr19_split.json",
    "HR20": "hr20_allocation.json",
    "HR21": "hr21_aggregation.json",
    "HR22": "hr22_distributed_split.json",
}


def main() -> int:
    if (
        TOOLS_PYTHON.exists()
        and Path(sys.executable).resolve() != TOOLS_PYTHON.resolve()
    ):
        completed = subprocess.run(
            [str(TOOLS_PYTHON), str(Path(__file__).resolve()), *sys.argv[1:]],
            cwd=ROOT,
        )
        return completed.returncode
    parser = argparse.ArgumentParser()
    parser.add_argument("--task", choices=["HR19", "HR20", "HR21", "HR22", "all"], default="all")
    args = parser.parse_args()
    tasks = list(TASKS) if args.task == "all" else [args.task]
    failures = 0
    for task in tasks:
        try:
            result = TASKS[task]()
        except Exception as exc:  # noqa: BLE001
            result = {"task": task, "status": "FAIL", "error": sanitize(str(exc))}
            failures += 1
        path = write_report(OUTPUTS[task], result)
        print(json.dumps({"task": task, "status": result.get("status"), "report": str(path.relative_to(ROOT)).replace("\\", "/")}))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())











