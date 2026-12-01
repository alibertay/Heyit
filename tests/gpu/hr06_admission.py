#!/usr/bin/env python3
"""HR06 GPU admission, memory, latency and measured-crossover evidence.

Runs the release in-process probe in separate processes so each environment
(unavailable runtime, workspace cap, automatic opt-in) is genuine. Fits a
latency model to the HR04 warm trace and reports residuals and the measured
crossover instead of inventing one.
"""
from __future__ import annotations

import json
import os
import statistics
import subprocess
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / ("hr06_admission.exe" if os.name == "nt" else "hr06_admission")
HR04 = ROOT / "artifacts" / "reports" / "hr04_gpu_profile.json"
REPORT = ROOT / "artifacts" / "reports" / "hr06_gpu_admission.json"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr06_gpu_admission"


def utc_now() -> str:
    from datetime import datetime, timezone

    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    value = str(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
    return value


def run(scenario: str, env_extra: dict | None = None, timeout: int = 900) -> dict:
    env = dict(os.environ)
    env.update(env_extra or {})
    started = time.perf_counter()
    completed = subprocess.run(
        [str(EXE), "--scenario", scenario],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
    )
    duration = time.perf_counter() - started
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise RuntimeError(
            f"{scenario} returned invalid JSON: {error}: {sanitize(completed.stderr[-1500:])}"
        ) from error
    return {
        "scenario": scenario,
        "exit_code": completed.returncode,
        "duration_seconds": duration,
        "document": document,
        "stderr_tail": sanitize(completed.stderr[-1000:]),
    }


def fit_latency_model(runs: dict) -> dict:
    if not HR04.is_file():
        return {"available": False, "reason": "HR04 report missing"}
    trace = json.loads(HR04.read_text(encoding="utf-8"))
    rows = []
    for row in trace.get("warm", []):
        qubits = int(row["qubits"])
        depth = int(row["depth"])
        # layered benchmark gate count: depth * (2*q + (q-1)).
        gates = depth * (2 * qubits + max(0, qubits - 1))
        stages = row["stages_p50_seconds"]
        rows.append({
            "qubits": qubits,
            "gates": gates,
            "amplitudes": 2**qubits,
            "observed_seconds": stages["parent_round_trip_seconds"],
            "source": "hr04_warm_p50",
        })
    warm_doc = runs.get("warm_repeated", {}).get("document", {}).get("result", {})
    if warm_doc:
        gates = 4 * (2 * 20 + 19)
        for seconds in warm_doc.get("warm_samples", []):
            rows.append({
                "qubits": 20,
                "gates": gates,
                "amplitudes": 2**20,
                "observed_seconds": seconds,
                "source": "hr06_warm_repeated",
            })
    crossover_doc = runs.get("crossover", {}).get("document", {}).get("result", {})
    for row in crossover_doc.get("rows", []):
        qubits = int(row["qubits"])
        depth = int(row["depth"])
        gates = depth * (2 * qubits + max(0, qubits - 1))
        rows.append({
            "qubits": qubits,
            "gates": gates,
            "amplitudes": 2**qubits,
            "observed_seconds": row["gpu_p50_seconds"],
            "source": "hr06_crossover_gpu_p50",
        })
    if len(rows) < 6:
        return {"available": False, "reason": "too few warm samples"}
    # Model: fixed + per_gate*gates + per_gate_amplitude*gates*amplitudes
    #        + per_amplitude*amplitudes. Shots are bounded and contribute less
    #        than the fit residual here, so they are summarized but not fitted.
    features = []
    targets = []
    for row in rows:
        features.append([
            1.0,
            float(row["gates"]),
            float(row["gates"] * row["amplitudes"]),
            float(row["amplitudes"]),
        ])
        targets.append(row["observed_seconds"])
    matrix = np.array(features, dtype=float)
    values = np.array(targets, dtype=float)
    coefficients, *_ = np.linalg.lstsq(matrix, values, rcond=None)
    predictions = matrix @ coefficients
    residuals = predictions - values
    loo = []
    for index in range(len(rows)):
        keep = [j for j in range(len(rows)) if j != index]
        fit, *_ = np.linalg.lstsq(matrix[keep], values[keep], rcond=None)
        loo.append(float(matrix[index] @ fit - values[index]))
    loo = np.array(loo)
    return {
        "available": True,
        "features": ["intercept", "gates", "gate_amplitudes", "amplitudes"],
        "coefficients": {
            "fixed_seconds": float(coefficients[0]),
            "per_gate_seconds": float(coefficients[1]),
            "per_gate_amplitude_seconds": float(coefficients[2]),
            "per_amplitude_seconds": float(coefficients[3]),
        },
        "rows": rows,
        "observations": len(rows),
        "train_rmse_seconds": float(np.sqrt(np.mean(residuals**2))),
        "train_p95_abs_residual_seconds": float(np.quantile(np.abs(residuals), 0.95)),
        "loo_rmse_seconds": float(np.sqrt(np.mean(loo**2))),
        "loo_p95_abs_residual_seconds": float(np.quantile(np.abs(loo), 0.95)),
        "note": "Small-sample fit; a small negative per-amplitude term is a collinearity artifact, not a physical speedup. Routing keeps an explicit safety factor.",
        "out_of_distribution_policy": (
            "No extrapolation beyond the measured <=22q warm trace; automatic routing keeps "
            "the conservative safety factor and admission refuses sizes outside the GPU cap."
        ),
    }


def main() -> int:
    if not EXE.is_file():
        raise SystemExit("build `cargo build --release -p qrt-engine --examples` first")
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    runs = {}
    runs["probe"] = run("probe")
    runs["parity"] = run("parity")
    runs["selection"] = run("selection", {"QRT_GPU_AUTO": "1"})
    runs["insufficient"] = run("insufficient", {"QRT_GPU_MAX_WORKSPACE_MB": "32"})
    runs["unavailable"] = run(
        "unavailable", {"QRT_GPU_PYTHON": str(ROOT / "missing-python.exe")}
    )
    runs["warm_repeated"] = run("warm_repeated")
    runs["crossover"] = run("crossover")

    latency = fit_latency_model(runs)
    hr04 = json.loads(HR04.read_text(encoding="utf-8")) if HR04.is_file() else {}
    cold_median = None
    warm_median = None
    hr04_speedup = None
    if hr04:
        cold_walls = [row["wall"]["p50"] for row in hr04.get("cold", [])]
        warm_walls = [
            row["stages_p50_seconds"]["parent_round_trip_seconds"]
            for row in hr04.get("warm", [])
        ]
        if cold_walls and warm_walls:
            cold_median = statistics.median(cold_walls)
            warm_median = statistics.median(warm_walls)
            hr04_speedup = cold_median / warm_median
    warm_doc = runs["warm_repeated"]["document"]["result"]
    crossover = runs["crossover"]["document"]["result"]
    probe = runs["probe"]["document"]["result"]
    parity = runs["parity"]["document"]["result"]
    selection = runs["selection"]["document"]["result"]
    insufficient = runs["insufficient"]["document"]["result"]
    unavailable = runs["unavailable"]["document"]["result"]

    checks = {
        "actual_device_identity": probe.get("pass") is True,
        "f64_statevector_parity_larger": parity.get("pass") is True
        and all(row["pass"] for row in parity.get("statevector", [])),
        "counts_parity_20q_22q": parity.get("pass") is True
        and all(row["pass"] for row in parity.get("counts", [])),
        "largest_gpu_only_24q": parity.get("largest_gpu_only", {}).get("ok") is True,
        "auto_kept_cpu_in_measured_range": selection.get("auto_kept_cpu") is True,
        "forced_selected_gpu": selection.get("forced_selected_gpu") is True,
        "insufficient_memory_typed": insufficient.get("pass") is True
        and insufficient.get("error", {}).get("kind") == "Budget",
        "unavailable_gpu_typed_no_fallback": unavailable.get("pass") is True
        and unavailable.get("error", {}).get("kind") == "BackendUnavailable",
        "warm_repeated_all_ok": warm_doc.get("pass") is True,
        "warm_startup_reduction_ge_5x": bool(
            warm_doc.get("first_to_warm_speedup", 0) >= 5.0 and hr04_speedup and hr04_speedup >= 5.0
        ),
        "crossover_recorded": "measured_crossover_qubits" in crossover,
        "model_fitted": latency.get("available") is True,
        "no_gpu_label_on_cpu_auto": all(
            row.get("selected") != "local-gpu-statevector"
            for row in selection.get("rows", [])
        ),
    }
    report = {
        "schema": "qrt-hr06-gpu-admission/1",
        "generated_utc": utc_now(),
        "status": "PASS" if all(checks.values()) else "FAIL",
        "checks": checks,
        "device": probe.get("facts"),
        "admission_rows": probe.get("rows"),
        "latency_model_in_code": probe.get("latency_model"),
        "latency_fit": latency,
        "parity": parity,
        "selection": selection,
        "insufficient_memory": insufficient,
        "unavailable": unavailable,
        "warm_repeated": warm_doc,
        "hr04_cold_warm": {
            "cold_wall_p50_median_seconds": cold_median,
            "warm_round_trip_p50_median_seconds": warm_median,
            "median_speedup": hr04_speedup,
        },
        "crossover": crossover,
        "runs": {
            name: {
                "exit_code": run["exit_code"],
                "duration_seconds": run["duration_seconds"],
                "stderr_tail": run["stderr_tail"],
            }
            for name, run in runs.items()
        },
        "limitations": [
            "Crossover is measured only for the named layered workloads and local laptop state; no universal crossover is claimed.",
            "Automatic routing deliberately keeps the CPU in the measured <=22q range because no warm GPU win was observed; forced GPU remains available.",
            "GPU workspace is a conservative analytical bound plus live free-memory/configured-cap checks; injected cap rejection replaces uncontrolled VRAM exhaustion.",
            "No provider fee, cloud or QPU is involved.",
        ],
    }
    (RAW_DIR / "hr06_raw.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    for name, result in runs.items():
        (RAW_DIR / f"{name}.json").write_text(
            json.dumps(result["document"], indent=2), encoding="utf-8"
        )
    REPORT.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({
        "status": report["status"],
        "checks": checks,
        "crossover_qubits": crossover.get("measured_crossover_qubits"),
        "warm_speedup": warm_doc.get("first_to_warm_speedup"),
        "hr04_speedup": hr04_speedup,
        "report": str(REPORT.relative_to(ROOT)).replace(os.sep, "/"),
    }, indent=2))
    return 0 if report["status"] == "PASS" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
