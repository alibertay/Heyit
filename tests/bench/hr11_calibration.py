#!/usr/bin/env python3
"""HR11 calibrated backend profiles and local cost predictions.

Collects actual warm local workload traces, fits the split-conformal cost model
on train data and calibration/validation residuals, evaluates the untouched
holdout split, and records typed backend profiles and price-fixture arithmetic.
Provider metadata remains offline/synthetic; no provider or QPU call occurs.
"""
from __future__ import annotations

import json
import os
import statistics
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
RUN_DIR = ROOT / "artifacts" / "runs" / "hr11_calibration"
TRACE_EXAMPLE_NAME = "hr11_cost_traces"
FIT_EXAMPLE_NAME = "hr11_fit_cost_model"
TRACE_EXAMPLE = ROOT / "target" / "release" / "examples" / (
    "hr11_cost_traces.exe" if os.name == "nt" else "hr11_cost_traces"
)
FIT_EXAMPLE = ROOT / "target" / "release" / "examples" / (
    "hr11_fit_cost_model.exe" if os.name == "nt" else "hr11_fit_cost_model"
)
TRACE_PATH = REPORTS / "hr11_cost_traces.json"
PROFILE_PATH = REPORTS / "hr11_backend_profiles.json"
CALIBRATION_PATH = REPORTS / "hr11_calibration.json"


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    value = str(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
        value = value.replace(absolute.replace("\\", "\\\\"), replacement)
    return value


def sanitize_value(value):
    if isinstance(value, str):
        return sanitize(value)
    if isinstance(value, list):
        return [sanitize_value(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize_value(item) for key, item in value.items()}
    return value


def sha256_bytes(payload: bytes) -> str:
    import hashlib

    return hashlib.sha256(payload).hexdigest()


def run(argv: list[str], timeout: int = 1800) -> subprocess.CompletedProcess:
    return subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        timeout=timeout,
    )


def load_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def summary_rows(traces: list[dict], split: str) -> dict:
    rows = [row for row in traces if row["split"] == split]
    if not rows:
        return {"split": split, "samples": 0}
    families = sorted({row["workload_family"] for row in rows})
    methods = sorted({row["method"] for row in rows})
    seconds = sorted(row["measured_seconds"] for row in rows)
    return {
        "split": split,
        "samples": len(rows),
        "families": families,
        "methods": methods,
        "min_qubits": min(row["qubits"] for row in rows),
        "max_qubits": max(row["qubits"] for row in rows),
        "min_gates": min(row["gates"] for row in rows),
        "max_gates": max(row["gates"] for row in rows),
        "min_shots": min(row["shots"] for row in rows),
        "max_shots": max(row["shots"] for row in rows),
        "median_seconds": statistics.median(seconds),
    }


def main() -> int:
    RUN_DIR.mkdir(parents=True, exist_ok=True)
    build_traces = run(
        ["cargo", "build", "--release", "-p", "qrt-engine", "--example", TRACE_EXAMPLE_NAME],
        timeout=900,
    )
    build_fit = run(
        ["cargo", "build", "--release", "-p", "qrt-engine", "--example", FIT_EXAMPLE_NAME],
        timeout=900,
    )
    if build_traces.returncode != 0 or build_fit.returncode != 0:
        print(
            json.dumps(
                {
                    "ok": False,
                    "step": "build",
                    "trace_stderr": sanitize(
                        build_traces.stderr.decode("utf-8", errors="replace")
                    ),
                    "fit_stderr": sanitize(build_fit.stderr.decode("utf-8", errors="replace")),
                },
                indent=2,
            )
        )
        return 1
    traces_run = run([str(TRACE_EXAMPLE)], timeout=1800)
    if traces_run.returncode != 0:
        print(
            json.dumps(
                {
                    "ok": False,
                    "step": "traces",
                    "stderr": sanitize(traces_run.stderr.decode("utf-8", errors="replace")),
                },
                indent=2,
            )
        )
        return 1
    trace_document = json.loads(traces_run.stdout.decode("utf-8"))
    trace_set = trace_document["trace_set"]
    TRACE_PATH.write_text(
        json.dumps(sanitize_value(trace_set), indent=1), encoding="utf-8", newline="\n"
    )

    fit_run = run([str(FIT_EXAMPLE), str(TRACE_PATH)], timeout=300)
    if fit_run.returncode != 0:
        print(
            json.dumps(
                {
                    "ok": False,
                    "step": "fit",
                    "stderr": sanitize(fit_run.stderr.decode("utf-8", errors="replace")),
                },
                indent=2,
            )
        )
        return 1
    fit_document = json.loads(fit_run.stdout.decode("utf-8"))

    unit_tests = {
        "adaptive_cost": run(
            ["cargo", "test", "-p", "qrt-engine", "adaptive_cost::tests"], timeout=600
        ),
        "capabilities": run(
            ["cargo", "test", "-p", "qrt-engine", "capabilities::tests"], timeout=600
        ),
        "backend_profiles": run(
            ["cargo", "test", "-p", "qrt-engine", "backend::tests"], timeout=600
        ),
    }
    unit_test_results = {
        name: {
            "exit_code": result.returncode,
            "stdout_sha256": sha256_bytes(result.stdout),
            "stderr_tail": sanitize(result.stderr.decode("utf-8", errors="replace")[-2000:]),
        }
        for name, result in unit_tests.items()
    }

    traces = trace_set["traces"]
    profiles = trace_document.get("profiles", [])
    candidate_features = trace_document.get("candidate_features", [])
    price_fixtures = trace_document.get("price_fixtures", {})
    quotes = {item["shots"]: item["quote"] for item in price_fixtures.get("quotes", [])}
    fixture_quote_101 = quotes.get(101) or {}
    fixture_quote_1000 = quotes.get(1000) or {}
    unknown_quote = price_fixtures.get("unknown", {}).get("quote")
    observed_classes = sorted(
        {
            profile.get("evidence_class")
            for profile in profiles
            if profile.get("evidence_class")
        }
    )
    report = fit_document["report"]
    validation = report.get("validation") or {}
    holdout = report.get("holdout") or {}
    prior_path = REPORTS / "adaptive_cost_calibration.json"
    prior = load_json(prior_path) if prior_path.exists() else {}
    prior_validation = (prior.get("validation") or {}).get("interval_coverage")
    prior_holdout = (prior.get("holdout") or {}).get("interval_coverage")

    price_checks = {
        "activation_minimum_applied": fixture_quote_101.get("total_microusd") == 2000,
        "granularity_applied": fixture_quote_101.get("billable_shots") == 200,
        "checked_variable": fixture_quote_101.get("variable_microusd") == 600,
        "larger_quote_checked": fixture_quote_1000.get("total_microusd") == 4000,
        "unknown_stays_unknown": unknown_quote is None,
    }
    coverage_checks = {
        "holdout_interval_samples_positive": (holdout.get("interval_samples") or 0) > 0,
        "holdout_coverage_ge_0_90": (holdout.get("interval_coverage") or 0.0) >= 0.90,
        "holdout_wilson_lower_ge_0_80": (holdout.get("coverage_wilson_lower") or 0.0) >= 0.80,
        "refusals_explicit": (holdout.get("refused_samples") or 0) > 0,
        "validation_coverage_ge_0_90": (validation.get("interval_coverage") or 0.0) >= 0.90,
        "prior_gap_addressed": (holdout.get("interval_coverage") or 0.0)
        > (prior_holdout or 0.0),
    }
    integrity_checks = {
        "all_traces_actual_local": all(row["source"] == "actual_local" for row in traces),
        "no_skipped_workloads": not trace_set.get("skipped"),
        "holdout_rows_present": any(row["split"] == "holdout" for row in traces),
        "train_rows_present": any(row["split"] == "train" for row in traces),
        "validation_rows_present": any(row["split"] == "validation" for row in traces),
        "unit_tests_pass": all(result.returncode == 0 for result in unit_tests.values()),
        "ood_probe_refused": fit_document["probes"]["ood"]["status"] == "out_of_distribution"
        and fit_document["probes"]["ood"]["interval_seconds"] is None,
        "clock_skew_stale": fit_document["probes"]["clock_skew"]["status"] == "stale",
        "unknown_method_explicit": fit_document["probes"]["unknown_method"]["status"] == "unknown",
        "profiles_present": bool(profiles),
        "candidate_features_present": bool(candidate_features),
        "profile_evidence_typed": bool(observed_classes),
        "model_version_conformal": report.get("model_version", "").endswith("conformal"),
        "price_arithmetic": all(price_checks.values()),
    }
    checks = {**price_checks, **coverage_checks, **integrity_checks}
    report_artifact = {
        "schema": "qrt-hr11-calibration/2",
        "generated_utc": utc_now(),
        "ok": all(bool(value) for value in checks.values()),
        "source": {
            "git_head": run(["git", "rev-parse", "HEAD"]).stdout.decode().strip(),
            "tree_dirty": bool(run(["git", "status", "--porcelain"]).stdout.decode().strip()),
            "trace_set_sha256": sha256_bytes(TRACE_PATH.read_bytes()),
            "model_version": report.get("model_version"),
        },
        "commands": {
            "build_traces_exit_code": build_traces.returncode,
            "build_fit_exit_code": build_fit.returncode,
            "traces_exit_code": traces_run.returncode,
            "fit_exit_code": fit_run.returncode,
            "traces_stdout_sha256": sha256_bytes(traces_run.stdout),
            "fit_stdout_sha256": sha256_bytes(fit_run.stdout),
        },
        "unit_tests": unit_test_results,
        "trace_counts": fit_document.get("trace_counts"),
        "model": report,
        "fit_document": fit_document,
        "backend_profiles": profiles,
        "candidate_features": candidate_features,
        "profile_evidence_classes": observed_classes,
        "price_fixtures": price_fixtures,
        "price_checks": price_checks,
        "coverage": {
            "nominal": report.get("nominal_confidence"),
            "calibration_method": report.get("calibration_method"),
            "validation": validation,
            "holdout": holdout,
            "prior_reviewed_artifact": {
                "path": "artifacts/reports/adaptive_cost_calibration.json",
                "validation_interval_coverage": prior_validation,
                "holdout_interval_coverage": prior_holdout,
                "model_version": prior.get("model_version"),
            },
        },
        "distribution_shift": [
            summary_rows(traces, split)
            for split in ("train", "validation", "holdout")
        ],
        "workloads": trace_document.get("workloads"),
        "checks": checks,
        "limitations": [
            "Warm in-process wall times on one uncontrolled Windows laptop; not provider queue or hardware latency.",
            "Split-conformal marginal coverage assumes exchangeability between calibration and holdout rows; family/time shift is reported and OOD queries are refused.",
            "Aer/GPU rows are actual local bridge executions only when present; provider fixture prices are synthetic/offline and never live data.",
            "No claim of calibrated hardware fidelity or quantum advantage is made.",
        ],
        "negative_results": [
            "The prior reviewed cost model reported validation coverage 0.818 and holdout 0.909 against nominal 0.95; both are retained as historical negative evidence.",
            "Families with fewer than 19 independent calibration residuals (Aer/GPU in this run) refuse intervals instead of reporting an unreliable one.",
        ],
    }
    curated = sanitize_value(report_artifact)
    PROFILE_PATH.write_text(
        json.dumps(
            sanitize_value(
                {
                    "schema": "qrt-hr11-profiles/1",
                    "generated_utc": utc_now(),
                    "profiles": profiles,
                    "candidate_features": candidate_features,
                    "price_fixtures": price_fixtures,
                    "observed_evidence_classes": observed_classes,
                    "note": "Registry profiles are planning observations, not authorization or live device status.",
                }
            ),
            indent=1,
            sort_keys=True,
        ),
        encoding="utf-8",
        newline="\n",
    )
    CALIBRATION_PATH.write_text(
        json.dumps(curated, indent=1, sort_keys=True), encoding="utf-8", newline="\n"
    )
    print(
        json.dumps(
            {
                "ok": curated["ok"],
                "report": str(CALIBRATION_PATH.relative_to(ROOT)),
                "trace_count": len(traces),
                "holdout_coverage": holdout.get("interval_coverage"),
                "holdout_wilson_lower": holdout.get("coverage_wilson_lower"),
                "refused_samples": holdout.get("refused_samples"),
                "model_version": report.get("model_version"),
            },
            indent=2,
        )
    )
    return 0 if curated["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
