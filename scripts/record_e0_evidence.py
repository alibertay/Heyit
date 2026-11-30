#!/usr/bin/env python3
"""Record E01 feature-matrix evidence from real entry points and prior suites."""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if sys.platform == "win32" else "qrt")
REPORTS = ROOT / "artifacts" / "reports"


def run(args):
    completed = subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
    )
    return completed


def load(name):
    path = REPORTS / name
    if not path.exists():
        return {"present": False}
    document = json.loads(path.read_text(encoding="utf-8"))
    return {
        "present": True,
        "ok": document.get("ok"),
        "path": f"artifacts/reports/{name}",
    }


def main() -> int:
    features_run = run(["--json", "features"])
    version_run = run(["--json", "version"])
    if features_run.returncode != 0 or version_run.returncode != 0:
        print(features_run.stderr, file=sys.stderr)
        print(version_run.stderr, file=sys.stderr)
        return 1
    features = json.loads(features_run.stdout)["data"]
    version = json.loads(version_run.stdout)["data"]
    provider_run = run(
        [
            "--json",
            "provider",
            "run-offline",
            "examples/bell.qasm",
            "--provider",
            "ibm-quantum",
            "--config",
            "examples/providers.offline.json",
            "--shots",
            "100",
        ]
    )
    provider_ok = provider_run.returncode == 0 and json.loads(provider_run.stdout).get("ok")
    evidence = {
        "ok": provider_ok,
        "suite": "e01-feature-matrix",
        "commands": {
            "features": "qrt --json features",
            "version": "qrt --json version",
            "provider_run_offline": "qrt --json provider run-offline examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100",
        },
        "version": version,
        "features": {
            "schema": features.get("schema"),
            "api_version": features.get("api_version"),
            "methods": features.get("methods"),
            "qir": features.get("inputs", {}).get("qir"),
            "backend_ids": [item["id"] for item in features.get("backends", [])],
            "optional_capabilities": features.get("optional_capabilities"),
            "providers": features.get("providers"),
            "external_execution": features.get("external_execution"),
            "jobs": features.get("jobs"),
        },
        "provider_offline_execution": (
            json.loads(provider_run.stdout)["data"]["offline_result"]["execution"]
            if provider_ok
            else None
        ),
        "related_evidence": {
            "api_parity": load("e01_api_parity.json"),
            "python_sdk": load("e01_sdk.json"),
            "qir": load("qir_tests.json"),
            "gpu_parity": load("gpu_parity.json"),
            "advanced_noise_mps": load("advanced_sim.json"),
            "providers_offline": load("providers_offline_tests.json"),
        },
        "live_calls_made": False,
        "network_used": False,
        "limitations": [
            "Provider execution in this evidence is an offline fixture simulation, never hardware.",
            "GPU availability is host-specific; see gpu_parity.json for the verified local device.",
        ],
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    (REPORTS / "e01_feature_matrix.json").write_text(
        json.dumps(evidence, indent=2), encoding="utf-8"
    )
    print(json.dumps({"ok": evidence["ok"], "path": str(REPORTS / "e01_feature_matrix.json")}))
    return 0 if evidence["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
