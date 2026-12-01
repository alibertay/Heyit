#!/usr/bin/env python3
"""HR12 capability/availability matrix and typed offline discovery evidence.

Distinguishes configured offline fixture, live-configured device, discoverable
capability snapshot, usable execution permission and unavailable. No credential
value, authentication or provider network call is used.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
FIXTURES = ROOT / "tests" / "providers" / "fixtures"
REPORTS = ROOT / "artifacts" / "reports"


def fixture(directory: Path, provider: str) -> Path:
    source = (
        FIXTURES / "ibm_target_5q.json"
        if provider == "ibm-quantum"
        else FIXTURES / "braket_qpu_device.json"
    )
    document = json.loads(source.read_text(encoding="utf-8"))
    document["cost"] = {
        "fixed_microusd": 10,
        "per_shot_microusd": 2,
        "source": "hr12_matrix_quote",
        "quoted_unix": int(time.time()),
    }
    document["queue"] = {
        "known": True,
        "estimate_seconds": 0.5,
        "source": "hr12_matrix_queue",
    }
    path = directory / f"{provider}-{time.time_ns()}.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return path


def config(directory: Path, provider: str, *, live: bool, fixture_path: Path | None, allow_live: bool) -> Path:
    entry: dict = {
        "id": provider,
        "enabled": True,
        "live": live,
        "credential_ref": "env:QRT_MATRIX_CREDENTIAL",
        "snapshot_ttl_seconds": 86400,
    }
    if fixture_path is not None:
        entry["offline_fixture"] = str(fixture_path)
    if provider == "aws-braket":
        entry.update(
            {
                "region": "us-east-1",
                "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                "s3_bucket": "qrt-matrix-bucket",
                "s3_prefix": "qrt/matrix",
            }
        )
    path = directory / f"providers-{time.time_ns()}.json"
    path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "allow_live_qpu": allow_live,
                "provider_budget_microusd": 0,
                "providers": [entry],
            }
        ),
        encoding="utf-8",
    )
    return path


def cli(arguments: list[str], environment: dict | None = None) -> tuple[int, dict | None, str]:
    completed = subprocess.run(
        [str(BINARY), "--json", *arguments],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=180,
        env=environment or os.environ.copy(),
    )
    document = json.loads(completed.stdout) if completed.stdout.strip() else None
    return completed.returncode, document, completed.stderr


def status_for(config_path: Path, provider: str = "ibm-quantum") -> dict:
    code, document, stderr = cli(
        ["provider", "doctor", "--provider", provider, "--config", str(config_path)]
    )
    assert code == 0, stderr
    return document["data"][0]


def main() -> int:
    if not BINARY.exists():
        print(json.dumps({"ok": False, "error": "build the qrt CLI first"}, indent=2))
        return 1
    with tempfile.TemporaryDirectory(prefix="qrt-capability-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        directory = Path(temp)
        environment = os.environ.copy()
        environment["PYTHONPATH"] = str(ROOT / "python")
        environment["QRT_PROVIDERS_PYTHON"] = sys.executable
        cases: dict[str, dict] = {}

        # 1. No configuration is a typed NOT_CONFIGURED refusal, not QPU availability.
        code, document, _ = cli(
            ["provider", "doctor", "--config", str(directory / "missing.json")], environment
        )
        cases["missing_configuration"] = {
            "exit_code": code,
            "ok": bool(document and document.get("ok")),
            "error_code": (document or {}).get("error", {}).get("details", {}).get("provider_code"),
        }

        # 2. Offline fixture only: snapshot + offline simulation permission.
        ibm_fixture = fixture(directory, "ibm-quantum")
        fixture_only = config(
            directory, "ibm-quantum", live=False, fixture_path=ibm_fixture, allow_live=False
        )
        status = status_for(fixture_only)
        cases["offline_fixture_only"] = {
            key: status.get(key)
            for key in (
                "state",
                "configured",
                "live_configured",
                "live_verified",
                "fixture_present",
                "discoverable",
                "capability_source",
                "execution_permission",
                "result_kinds",
            )
        }
        assert status["state"] == "OFFLINE_CONTRACT_VERIFIED"
        assert status["live_configured"] is False
        assert status["execution_permission"] == "offline_fixture_simulation_only"
        assert "counts" in status["result_kinds"]

        # 3. Live configuration without any fixture: configured but unverified.
        live_only = config(
            directory, "ibm-quantum", live=True, fixture_path=None, allow_live=True
        )
        status = status_for(live_only)
        cases["live_configured_without_fixture"] = {
            key: status.get(key)
            for key in (
                "state",
                "live_configured",
                "live_verified",
                "fixture_present",
                "discoverable",
                "capability_source",
                "execution_permission",
            )
        }
        assert status["state"] == "CONFIGURED_NOT_VERIFIED"
        assert status["live_configured"] is True
        assert status["live_verified"] is False
        assert status["capability_source"] == "none"

        # 4. Live + fixture: snapshot verified but execution still needs explicit
        # admission; a fixture is never presented as live QPU availability.
        live_and_fixture = config(
            directory, "ibm-quantum", live=True, fixture_path=ibm_fixture, allow_live=True
        )
        status = status_for(live_and_fixture)
        cases["live_configured_with_fixture"] = {
            key: status.get(key)
            for key in (
                "state",
                "live_configured",
                "live_verified",
                "fixture_present",
                "capability_source",
                "execution_permission",
                "result_kinds",
            )
        }
        assert status["state"] == "OFFLINE_CONTRACT_VERIFIED"
        assert status["live_configured"] is True
        assert status["live_verified"] is False
        assert status["execution_permission"] == "live_configured_requires_explicit_admission"

        # 5. Typed opt-in offline discovery.
        code, document, stderr = cli(
            [
                "provider",
                "discover",
                "--provider",
                "ibm-quantum",
                "--config",
                str(fixture_only),
            ],
            environment,
        )
        assert code == 0, stderr
        snapshot = document["data"][0]
        cases["offline_discovery"] = {
            "source": snapshot["source"],
            "evidence_class": snapshot["evidence_class"],
            "network_used": snapshot["network_used"],
            "auth_used": snapshot["auth_used"],
            "live": snapshot["live"],
            "result_kinds": snapshot["result_kinds"],
        }
        assert snapshot["network_used"] is False
        assert snapshot["auth_used"] is False

        # 6. Missing fixture file / unavailable capability.
        deleted = fixture(directory, "ibm-quantum")
        deleted_config = config(
            directory, "ibm-quantum", live=False, fixture_path=deleted, allow_live=False
        )
        deleted.unlink()
        status = status_for(deleted_config)
        cases["unavailable_fixture"] = {
            key: status.get(key)
            for key in ("state", "execution_permission", "unavailable_reason", "fixture_present")
        }
        assert status["fixture_present"] is False
        assert status["execution_permission"] == "unavailable"

        # 7. Braket matrix parity.
        braket_fixture = fixture(directory, "aws-braket")
        braket_config = config(
            directory, "aws-braket", live=True, fixture_path=braket_fixture, allow_live=True
        )
        status = status_for(braket_config, "aws-braket")
        cases["braket_live_configured_with_fixture"] = {
            key: status.get(key)
            for key in (
                "state",
                "live_configured",
                "live_verified",
                "capability_source",
                "execution_permission",
            )
        }
        assert status["state"] == "OFFLINE_CONTRACT_VERIFIED"

        pinned = {
            provider: status.get("sdk_versions")
            for provider, status in {
                "ibm-quantum": status_for(live_and_fixture),
                "aws-braket": status_for(braket_config, "aws-braket"),
            }.items()
        }
        assert pinned["ibm-quantum"].get("qiskit") == "2.6.2"
        assert pinned["aws-braket"].get("amazon-braket-sdk") == "1.128.2"

        report = {
            "ok": True,
            "suite": "provider-capability-matrix",
            "pinned_sdk": pinned,
            "cases": cases,
            "result_kinds": ["counts"],
            "live_verified": False,
            "network_used": False,
            "auth_used": False,
            "notes": [
                "A configured offline fixture is a capability snapshot, never live QPU availability.",
                "Discovery is opt-in, fixture-backed and typed; planning itself remains no-network.",
                "Live execution additionally requires an armed admission, a fresh quote and a positive global budget.",
            ],
        }
        REPORTS.mkdir(parents=True, exist_ok=True)
        (REPORTS / "hr12_capability_matrix.json").write_text(
            json.dumps(report, indent=2), encoding="utf-8"
        )
        print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
