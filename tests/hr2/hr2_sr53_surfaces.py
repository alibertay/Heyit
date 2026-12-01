#!/usr/bin/env python3
"""SR53 CLI truth: plan/run, jobs explain, QEA replay and model status/replay.

The seven-mode SDK/HTTP journeys remain covered by
tests/hr2/test_public_surfaces.py. This bounded check exercises the durable-job
explain surface, frozen QEA replay and serialized local-learning state surfaces
without a provider or paid call.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
REPORT = ROOT / "artifacts" / "reports" / "hr2_sr53_surfaces.json"


def run(argv: list[str], timeout: int = 180) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(CLI), *argv],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def main() -> int:
    if not CLI.exists():
        print("build target/debug/qrt first", file=sys.stderr)
        return 2
    checks = {}
    with tempfile.TemporaryDirectory(prefix="qrt-sr53-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        store = temp / "jobs.sqlite"
        run_job = run(
            [
                "--json",
                "--store",
                str(store),
                "run",
                "examples/bell.qasm",
                "--shots",
                "128",
                "--seed",
                "20261201",
            ]
        )
        if run_job.returncode != 0:
            raise SystemExit(run_job.stderr[-2000:])
        payload = json.loads(run_job.stdout)
        job_id = payload["data"]["job_id"]
        checks["durable_run"] = bool(job_id)

        explain = run(["--json", "--store", str(store), "jobs", "explain", job_id, "--tenant", "local"])
        if explain.returncode != 0:
            raise SystemExit(explain.stderr[-2000:])
        explain_doc = json.loads(explain.stdout)
        qea = explain_doc["data"]["qea"]
        checks["jobs_explain"] = bool(qea["decision"]["decision_trace"] or qea["decision"]["rationale"])
        checks["qea_reconciliation"] = "reconciliation" in explain_doc["data"]

        trace = temp / "qea.json"
        trace.write_text(json.dumps(qea), encoding="utf-8")
        replay = run(["--json", "router", "replay", str(trace)])
        if replay.returncode != 0:
            raise SystemExit(replay.stderr[-2000:])
        replay_doc = json.loads(replay.stdout)
        checks["qea_router_replay"] = replay_doc["data"]["replay"]["hash_matches"] is True

        status = run(["--json", "model", "status"])
        if status.returncode != 0:
            raise SystemExit(status.stderr[-2000:])
        status_doc = json.loads(status.stdout)
        checks["model_status_baseline"] = (
            status_doc["data"]["present"] is False
            and status_doc["data"]["enabled"] is False
            and status_doc["data"]["note"].startswith("No serialized LearningState")
        )

        state = {
            "schema_version": 1,
            "protocol_version": "qrt-learning/1",
            "config": {
                "enabled": False,
                "shadow_mode": True,
                "kill_switch": False,
                "min_train_rows": 6,
                "min_validation_rows": 1,
                "min_holdout_rows": 1,
                "validation_fraction": 0.2,
                "holdout_fraction": 0.2,
                "max_relative_holdout_error": 0.75,
                "drift_window": 8,
                "drift_threshold": 0.75,
                "ood_range_multiplier": 1.5,
                "max_age_seconds": 86400,
                "max_observations": 4096,
                "holdout_families": [],
            },
            "observations": [],
            "candidate": None,
            "promoted": None,
            "history": [],
            "ingest_count": 0,
            "predict_count": 0,
            "fallback_count": 0,
            "promotion_count": 0,
            "rollback_count": 0,
            "kill_count": 0,
        }
        state_path = temp / "model_state.json"
        state_path.write_text(json.dumps(state), encoding="utf-8")
        model_status = run(["--json", "model", "status", "--state", str(state_path)])
        if model_status.returncode != 0:
            raise SystemExit(model_status.stderr[-2000:])
        checks["model_status_serialized"] = json.loads(model_status.stdout)["data"]["state"]["config"]["enabled"] is False
        model_replay = run(["--json", "model", "replay", "--state", str(state_path)])
        if model_replay.returncode != 0:
            raise SystemExit(model_replay.stderr[-2000:])
        checks["model_replay_serialized"] = json.loads(model_replay.stdout)["data"]["replayed"] is True

    report = {
        "schema": "qrt-hr2-sr53-surfaces/1",
        "checks": checks,
        "ok": all(checks.values()),
        "scope": "CLI durable explain/QEA replay and serialized learning state; SDK/HTTP seven-mode parity is in hr2_public_surfaces.json",
        "limitations": [
            "model status/replay reads a serialized LearningState; it does not train a model itself.",
            "No provider, credential, paid job or QPU call is made.",
        ],
    }
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": report["ok"], "report": str(REPORT.relative_to(ROOT)), "checks": checks}, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
