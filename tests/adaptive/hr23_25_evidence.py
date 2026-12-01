#!/usr/bin/env python3
"""Validate HR23-HR25 evidence and generate curated sanitized artifacts.

The script never invents timings, coverage or counterfactuals. It runs the
registered focused Rust tests, validates the frozen evidence artifacts they
write, and drives the real public CLI QEA path for a local CPU job and (when the
device is actually available) the local GPU backend. Any unavailable optional
path is recorded as BLOCKED_ENV, not as a pass.

Usage:
    python tests/adaptive/hr23_25_evidence.py --task HR23
    python tests/adaptive/hr23_25_evidence.py --task HR24
    python tests/adaptive/hr23_25_evidence.py --task HR25
    python tests/adaptive/hr23_25_evidence.py --task all
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
REPORTS = ROOT / "artifacts" / "reports"
TMP = ROOT / "artifacts" / "tmp"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")

BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""


def utc_now() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    for value, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
        (tempfile.gettempdir(), "<tmp>"),
    ):
        text = text.replace(value, replacement)
    return text


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(argv: list[str], timeout: int) -> dict:
    completed = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    return {
        "command": sanitize(" ".join(argv)),
        "exit_code": completed.returncode,
        "status": "pass" if completed.returncode == 0 else "fail",
        "stdout_tail": sanitize(completed.stdout[-2000:]),
        "stderr_tail": sanitize(completed.stderr[-2000:]),
    }


def load(path: Path) -> dict:
    if not path.exists():
        raise SystemExit(f"missing evidence artifact: {path.relative_to(ROOT)}")
    return json.loads(path.read_text(encoding="utf-8"))


def check_coverage(report: dict) -> dict:
    floors = {}
    for workload in report["workloads"]:
        for strategy in workload["strategies"]:
            key = f"{workload['workload']}:{strategy['strategy']}"
            floors[key] = strategy["coverage"]
    return floors


def hr23() -> dict:
    tests = [
        run(
            [
                "cargo",
                "test",
                "-p",
                "qrt-engine",
                "adaptive_controller::tests::preregistered_controller_calibration_writes_evidence",
            ],
            timeout=1800,
        ),
        run(
            [
                "cargo",
                "test",
                "-p",
                "qrt-engine",
                "adaptive_controller::tests::statevector_controller_uses_exact_truth_and_reports_unmet_targets",
            ],
            timeout=900,
        ),
        run(
            [
                "cargo",
                "test",
                "-p",
                "qrt-engine",
                "noise_proxy::tests::aer_depolarizing_proxy_matches_reference_when_bridge_is_available",
            ],
            timeout=900,
        ),
        run(
            [
                "cargo",
                "test",
                "-p",
                "qrt-engine",
                "adaptive_controller::tests::aer_noise_actual_controller_run_reports_sampling_interval_not_hardware_truth",
            ],
            timeout=900,
        ),
    ]
    calibration = load(REPORTS / "hr23_controller_calibration.json")
    statevector = load(REPORTS / "adaptive_statevector_calibration.json")
    noise = load(REPORTS / "adaptive_noise_proxy.json")
    aer_controller = load(REPORTS / "hr23_aer_noise_controller.json")
    floors = check_coverage(calibration)
    strategies = {
        strategy["strategy"]
        for workload in calibration["workloads"]
        for strategy in workload["strategies"]
    }
    required = {
        "fixed_n_uniform",
        "prespecified_looks_uniform",
        "anytime_uniform",
        "anytime_variance_replanned",
    }
    checks = {
        "focused_tests_pass": all(test["status"] == "pass" for test in tests),
        "four_workload_families": len(calibration["workloads"]) >= 4,
        "replications_per_family_ge_2000": calibration["protocol"][
            "replications_per_family"
        ]
        >= 2000,
        "equal_precision_and_confidence_strategies": required <= strategies,
        "coverage_floor_ge_0_92": min(floors.values()) >= 0.92,
        "statevector_truth_source_exact": all(
            workload["truth_source"] == "exact native statevector expectation"
            for workload in statevector["workloads"]
        ),
        "statevector_compares_original_hoeffding_and_variance": all(
            {
                "original_prespecified_hoeffding",
                "fixed_n_per_term",
                "prespecified_looks_per_term",
                "anytime_confidence_sequence",
                "variance_aware_anytime_confidence_sequence",
            }
            <= {strategy["strategy"] for strategy in workload["strategies"]}
            for workload in statevector["workloads"]
        ),
        "statevector_coverage_floor_ge_0_92": min(
            strategy["coverage"]
            for workload in statevector["workloads"]
            for strategy in workload["strategies"]
        )
        >= 0.92,
        "aer_noise_actual_run_within_tolerance": noise["absolute_difference"]
        < noise["tolerance"],
        "aer_noise_is_labelled_proxy_not_hardware": "not_hardware" in noise["label"],
        "aer_noise_controller_interval_covers_analytic_reference": aer_controller[
            "interval"
        ]["lower"]
        <= aer_controller["analytic_reference"]
        <= aer_controller["interval"]["upper"],
        "aer_noise_controller_reports_unknown_systematic_bias": aer_controller[
            "systematic_bias"
        ]["status"]
        == "unknown",
    }
    payload = {
        "schema": "qrt-research/hr23-controller-evidence/1",
        "generated_utc": utc_now(),
        "checks": checks,
        "all_checks_pass": all(checks.values()),
        "tests": tests,
        "calibration": {
            "protocol": calibration["protocol"],
            "coverage_by_workload_strategy": floors,
            "negative_evidence": calibration["negative_evidence"],
            "decision": calibration["decision"],
        },
        "statevector_coverage_floor": min(
            strategy["coverage"]
            for workload in statevector["workloads"]
            for strategy in workload["strategies"]
        ),
        "aer_noise": {
            "proxy_value": noise["proxy_value"],
            "analytic_reference": noise["analytic_reference"],
            "absolute_difference": noise["absolute_difference"],
            "tolerance": noise["tolerance"],
            "label": noise["label"],
        },
        "aer_noise_controller": {
            "value": aer_controller["value"],
            "interval": aer_controller["interval"],
            "analytic_reference": aer_controller["analytic_reference"],
            "attainment": aer_controller["attainment"],
            "total_shots": aer_controller["total_shots"],
            "label": aer_controller["status"],
        },
        "source_hashes": {
            "crates/qrt-engine/src/adaptive_controller.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "adaptive_controller.rs"
            ),
            "crates/qrt-engine/src/adaptive.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "adaptive.rs"
            ),
        },
    }
    output = REPORTS / "hr23_controller.json"
    output.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return payload


def run_cli(args: list[str], timeout: int = 120) -> tuple[dict, dict]:
    completed = subprocess.run(
        [str(BINARY), "--json", *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    try:
        payload = json.loads(completed.stdout)
    except json.JSONDecodeError:
        payload = {"ok": False, "error": {"message": sanitize(completed.stderr[-1000:])}}
    return payload, {
        "command": sanitize("qrt " + " ".join(args)),
        "exit_code": completed.returncode,
        "status": "pass" if completed.returncode == 0 and payload.get("ok") else "fail",
        "stderr_tail": sanitize(completed.stderr[-1000:]),
    }


def qea_for_job(store: Path, job_id: str, tenant: str = "tenant-a") -> tuple[dict, dict]:
    return run_cli(["--store", str(store), "qea", job_id, "--tenant", tenant])


def hr24() -> dict:
    tests = [
        run(["cargo", "test", "-p", "qrt-engine", "qea::tests"], timeout=900),
    ]
    TMP.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="hr24-qea-", dir=str(TMP)))
    checks: dict[str, bool] = {}
    details: dict[str, object] = {}
    try:
        qasm = work / "bell.qasm"
        qasm.write_text(BELL, encoding="utf-8")
        store = work / "jobs.sqlite"
        cpu_run, cpu_cmd = run_cli(
            ["--store", str(store), "run", str(qasm), "--shots", "64", "--seed", "7"],
            timeout=180,
        )
        details["cpu_run"] = cpu_cmd
        checks["cpu_run"] = cpu_cmd["status"] == "pass"
        cpu_job = cpu_run.get("data", {}).get("job_id", "")
        cpu_qea, cpu_qea_cmd = qea_for_job(store, cpu_job)
        details["cpu_qea_command"] = cpu_qea_cmd
        cpu_record = cpu_qea.get("data", {}).get("qea", {})
        details["cpu_qea"] = {
            "job_id": cpu_record.get("job_id"),
            "evidence": cpu_record.get("evidence"),
            "backend": cpu_record.get("decision", {}).get("chosen_backend"),
            "rejected_alternatives": len(
                cpu_record.get("decision", {}).get("rejected_alternatives", [])
            ),
            "record_hash": cpu_record.get("record_hash"),
            "reconciled": cpu_qea.get("data", {}).get("reconciliation", {}),
            "unknown_usage": cpu_record.get("money", {}).get("unknown_usage"),
            "contains_circuit_data": cpu_record.get("provenance", {}).get(
                "contains_circuit_data"
            ),
            "contains_secrets": cpu_record.get("provenance", {}).get(
                "contains_secrets"
            ),
        }
        checks["cpu_qea"] = bool(
            cpu_qea_cmd["status"] == "pass"
            and cpu_record.get("evidence") == "actual_local"
            and cpu_record.get("record_id") == cpu_record.get("record_hash")
            and cpu_record.get("provenance", {}).get("contains_circuit_data") is False
            and cpu_record.get("provenance", {}).get("contains_secrets") is False
            and cpu_qea.get("data", {}).get("reconciliation", {}).get(
                "reserved_matches_job"
            )
            is True
            and cpu_qea.get("data", {}).get("reconciliation", {}).get(
                "actual_matches_ledger"
            )
            is True
        )

        gpu_store = work / "gpu.sqlite"
        gpu_run, gpu_cmd = run_cli(
            [
                "--store",
                str(gpu_store),
                "run",
                str(qasm),
                "--shots",
                "32",
                "--seed",
                "11",
                "--backend",
                "local-gpu-statevector",
            ],
            timeout=300,
        )
        details["gpu_run"] = gpu_cmd
        if gpu_cmd["status"] == "pass":
            gpu_job = gpu_run.get("data", {}).get("job_id", "")
            gpu_qea, gpu_qea_cmd = qea_for_job(gpu_store, gpu_job)
            gpu_record = gpu_qea.get("data", {}).get("qea", {})
            details["gpu_qea"] = {
                "job_id": gpu_record.get("job_id"),
                "evidence": gpu_record.get("evidence"),
                "backend": gpu_record.get("decision", {}).get("chosen_backend"),
                "record_hash": gpu_record.get("record_hash"),
            }
            checks["gpu_qea"] = bool(
                gpu_qea_cmd["status"] == "pass"
                and gpu_record.get("evidence") == "actual_local"
                and gpu_record.get("decision", {}).get("chosen_backend")
                == "local-gpu-statevector"
            )
        else:
            details["gpu_qea"] = {
                "status": "BLOCKED_ENV",
                "reason": sanitize(gpu_run.get("error", {}).get("message", "")),
            }
            checks["gpu_qea"] = False

        labels = load(REPORTS / "hr24_qea_labels.json")
        checks["intercepted_provider_label_distinct"] = (
            labels["intercepted_provider_evidence"] == "intercepted_provider"
            and labels["local_evidence"] == "actual_local"
        )
        checks["counterfactual_alternatives_labelled"] = (
            labels["counterfactual_alternative_evidence"] == "counterfactual_estimate"
        )
        checks["no_raw_external_id_or_circuit_or_secret"] = not any(
            labels[key]
            for key in (
                "raw_external_id_present",
                "raw_circuit_present",
                "credential_env_present",
                "fixture_path_present",
            )
        )
        provider_runtime = REPORTS / "providers_runtime_tests.json"
        if provider_runtime.exists():
            provider = load(provider_runtime)
            checks["real_intercepted_provider_suite_present"] = (
                provider.get("ok") is True
                and "intercepted-real-sdk-transport" in provider.get("checks", [])
                and provider.get("network_used") is False
                and provider.get("live_calls_made") is False
            )
            details["provider_runtime_intercepted"] = {
                "checks": provider.get("checks"),
                "network_used": provider.get("network_used"),
                "live_calls_made": provider.get("live_calls_made"),
            }
        else:
            checks["real_intercepted_provider_suite_present"] = False
        checks["focused_tests_pass"] = all(test["status"] == "pass" for test in tests)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    payload = {
        "schema": "qrt-research/hr24-qea-evidence/1",
        "generated_utc": utc_now(),
        "checks": checks,
        "all_checks_pass": all(checks.values()),
        "tests": tests,
        "details": details,
        "qea_contract": {
            "schema_version": 1,
            "default_retention": "disabled",
            "export": "opt_in",
            "tenant_isolation": "store keyed by tenant; cross-tenant lookups fail",
            "replay": "content hash + frozen record; no re-execution",
            "training_gate": "synthetic/replay evidence is refused unless explicitly research-only",
        },
        "source_hashes": {
            "crates/qrt-engine/src/qea.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "qea.rs"
            ),
            "crates/qrt-engine/src/runtime.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "runtime.rs"
            ),
        },
    }
    output = REPORTS / "hr24_qea.json"
    output.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return payload


def hr25() -> dict:
    tests = [
        run(["cargo", "test", "-p", "qrt-engine", "adaptive_research::tests"], timeout=900),
    ]
    replay = load(REPORTS / "hr25_strategy_comparison_replay.json")
    local = load(REPORTS / "hr25_local_workloads.json")
    hybrid = load(REPORTS / "hr25_hybrid_dag.json")
    comparison = replay["comparison"]
    local_comparison = local["comparison"]
    invariants_ok = all(
        metric["invariant_violations"] == 0
        for metric in comparison["strategies"] + local_comparison["strategies"]
    )
    static_retained = any(
        metric["strategy"] == "static_best" and metric["promotion"] == "BASELINE_RETAINED"
        for metric in comparison["strategies"]
    )
    adaptive_not_promoted_without_evidence = all(
        metric["promotion"] != "PROMOTED"
        for metric in comparison["strategies"]
        if metric["strategy"] == "adaptive" and metric["scenarios"] < 200
    )
    checks = {
        "focused_tests_pass": all(test["status"] == "pass" for test in tests),
        "zero_invariant_violations": invariants_ok,
        "static_baseline_retained": static_retained,
        "no_promotion_without_supported_holdout": adaptive_not_promoted_without_evidence,
        "holdout_not_used_for_tuning": "no holdout outcome selects"
        in " ".join(comparison["notes"]).lower(),
        "actual_local_workloads_present": local["evidence"] == "actual_local_measured_jobs",
        "hybrid_vqe_qaoa_dag_reused": hybrid["evidence"]
        == "actual_local_exact_workflow_dag"
        and hybrid["vqe_evaluations"] > 0
        and hybrid["qaoa_evaluations"] > 0,
        "drift_and_unseen_family_in_comparison": "unseen-drift"
        in replay.get("families", [])
        and replay.get("drift_scenarios", 0) > 0,
    }
    payload = {
        "schema": "qrt-research/hr25-research-evidence/1",
        "generated_utc": utc_now(),
        "checks": checks,
        "all_checks_pass": all(checks.values()),
        "tests": tests,
        "replay_comparison": comparison,
        "local_workload_comparison": local_comparison,
        "promotion": {
            "adaptive_online": "INCONCLUSIVE"
            if not any(
                metric["strategy"] == "adaptive" and metric["promotion"] == "PROMOTED"
                for metric in comparison["strategies"] + local_comparison["strategies"]
            )
            else "PROMOTED_ELSEWHERE",
            "production_default": "deterministic BALANCED/SINGLE",
            "reasons": [
                "No sufficiently large holdout demonstration exceeded the static baseline by the predeclared margin.",
                "The learner remains disabled by default with a feature flag, shadow mode, bounded state, kill switch and rollback.",
            ],
        },
        "source_hashes": {
            "crates/qrt-engine/src/adaptive_research.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "adaptive_research.rs"
            ),
            "crates/qrt-engine/src/adaptive_planner.rs": sha256(
                ROOT / "crates" / "qrt-engine" / "src" / "adaptive_planner.rs"
            ),
        },
    }
    output = REPORTS / "hr25_research.json"
    output.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return payload


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--task", choices=["HR23", "HR24", "HR25", "all"], default="all")
    args = parser.parse_args()
    if not BINARY.exists() and args.task in {"HR24", "all"}:
        raise SystemExit("build target/debug/qrt first")
    results = {}
    if args.task in {"HR23", "all"}:
        results["HR23"] = hr23()
        print(json.dumps({"task": "HR23", "all_checks_pass": results["HR23"]["all_checks_pass"]}))
    if args.task in {"HR24", "all"}:
        results["HR24"] = hr24()
        print(json.dumps({"task": "HR24", "all_checks_pass": results["HR24"]["all_checks_pass"]}))
    if args.task in {"HR25", "all"}:
        results["HR25"] = hr25()
        print(json.dumps({"task": "HR25", "all_checks_pass": results["HR25"]["all_checks_pass"]}))
    ok = all(result["all_checks_pass"] for result in results.values())
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
