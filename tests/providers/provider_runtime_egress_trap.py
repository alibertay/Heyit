#!/usr/bin/env python3
"""Zero-network trap for the HR14 common provider lifecycle.

Runs submit -> reconcile -> result -> cancel through the real bridge protocol
with the SDK transport intercepted, while a sitecustomize trap blocks every
socket connect. The trap log must stay empty. Credential values are dummy and
must never appear in stdout/stderr.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
WRAPPER = ROOT / "tests" / "providers" / "intercept_bridge.py"
FIXTURES = ROOT / "tests" / "providers" / "fixtures"
REPORTS = ROOT / "artifacts" / "reports"

SITE_CUSTOMIZE = '''
import json
import os

_LOG = os.environ.get("QRT_PROVIDER_EGRESS_LOG")


def _record(event):
    if _LOG:
        with open(_LOG, "a", encoding="utf-8") as stream:
            stream.write(json.dumps({"event": event}) + "\\n")


def _blocked(*args, **kwargs):
    _record("blocked-network-call")
    raise OSError("provider bridge egress is blocked by the QRT trap test")


import socket

socket.socket.connect = _blocked
socket.create_connection = _blocked
socket.socket.connect_ex = _blocked
'''

BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""


def circuit() -> dict:
    return {
        "qasm": BELL,
        "num_qubits": 2,
        "num_clbits": 2,
        "measurements": [[0, 0], [1, 1]],
        "operations": [
            {"name": "h", "qubits": [0]},
            {"name": "cx", "qubits": [0, 1]},
        ],
        "bindings": {},
    }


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
        "source": "hr12_egress_trap_quote",
        "quoted_unix": int(time.time()),
    }
    document["queue"] = {
        "known": True,
        "estimate_seconds": 0.5,
        "source": "hr12_egress_trap_queue",
    }
    path = directory / f"{provider}.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return path


def request(command: str, provider: str, fixture_path: Path, attempt: str, **extra) -> dict:
    device = (
        {
            "name": "offline-ibm-5q-line-fixture",
            "arn": "offline-ibm-5q-line-fixture",
        }
        if provider == "ibm-quantum"
        else {
            "arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            "region": "us-east-1",
            "s3_bucket": "qrt-trap-bucket",
            "s3_prefix": "qrt/trap",
        }
    )
    document = {
        "protocol_version": 1,
        "request_id": f"req-trap-{command}-{provider}-{attempt}",
        "command": command,
        "provider": provider,
        "fixture": {
            "path": str(fixture_path),
            "kind": "ibm-target" if provider == "ibm-quantum" else "braket-device",
        },
        "shots": 20,
        "seed": 7,
        "timeout_seconds": 600,
        "credential": {"env_var": "QRT_TRAP_CREDENTIAL"},
        "device": device,
        "state_dir": str(fixture_path.parent / "attempts"),
        "attempt": {"attempt_id": attempt},
    }
    document.update(extra)
    return document


def run(document: dict, environment: dict) -> dict:
    completed = subprocess.run(
        [sys.executable, str(WRAPPER)],
        input=json.dumps(document).encode("utf-8"),
        capture_output=True,
        timeout=600,
        env=environment,
        cwd=str(ROOT),
    )
    stdout = completed.stdout.decode("utf-8", "replace")
    stderr = completed.stderr.decode("utf-8", "replace")
    assert completed.returncode == 0, (completed.returncode, stdout[-1000:], stderr[-1000:])
    assert "dummy-egress-secret" not in stdout + stderr
    reply = json.loads(stdout)
    assert reply["request_id"] == document["request_id"], (reply, stderr[-1500:])
    return reply


def main() -> int:
    secret = "dummy-egress-secret-hr14"
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-runtime-egress-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        trap_dir = temp / "trap"
        trap_dir.mkdir()
        (trap_dir / "sitecustomize.py").write_text(SITE_CUSTOMIZE, encoding="utf-8")
        log = temp / "egress.log"
        environment = os.environ.copy()
        environment["PYTHONPATH"] = str(trap_dir) + os.pathsep + environment.get("PYTHONPATH", "")
        environment["PYTHONIOENCODING"] = "utf-8"
        environment["PYTHONDONTWRITEBYTECODE"] = "1"
        environment["QRT_PROVIDER_EGRESS_LOG"] = str(log)
        environment["QRT_PROVIDER_TRANSPORT"] = "intercepted_offline"
        environment["QRT_TRAP_CREDENTIAL"] = secret
        environment["QRT_INTERCEPT_MODE"] = "success"
        environment["QRT_INTERCEPT_STATUS"] = "DONE"
        environment["QRT_INTERCEPT_SHOTS"] = "20"
        environment["QRT_INTERCEPT_CLBITS"] = "2"
        environment["QRT_INTERCEPT_QUBITS"] = "2"
        environment["QRT_INTERCEPT_BUCKET"] = "qrt-trap-bucket"
        environment["QRT_INTERCEPT_PREFIX"] = "qrt/trap"
        environment["QRT_INTERCEPT_USAGE_MICROUSD"] = "50"

        for provider in ("ibm-quantum", "aws-braket"):
            path = fixture(temp, provider)
            attempt = f"att-trap-{provider.split('-')[0]}-1"
            authorization = {
                "armed": True,
                "allow_live": True,
                "owner": "trap-owner",
                "device_allowlist": [
                    "offline-ibm-5q-line-fixture"
                    if provider == "ibm-quantum"
                    else "arn:aws:braket:us-east-1::device/qpu/fixture/offline"
                ],
                "max_cost_microusd": 1000,
                "s3_bucket": "qrt-trap-bucket",
                "s3_prefix": "qrt/trap",
                "region": "us-east-1",
            }
            submitted = run(
                request(
                    "submit",
                    provider,
                    path,
                    attempt,
                    circuit=circuit(),
                    authorization=authorization,
                    cost={"max_cost_microusd": 1000, "allow_unknown": False},
                    provider_options={"channel": "ibm_quantum_platform"},
                ),
                environment,
            )
            assert submitted["ok"], submitted
            assert submitted["data"]["transport"] == "intercepted_offline"
            checks.append(f"{provider}-submit-zero-network")

            status = run(
                request(
                    "reconcile",
                    provider,
                    path,
                    attempt,
                    provider_options={"channel": "ibm_quantum_platform"},
                ),
                environment,
            )
            assert status["ok"] and status["data"]["terminal"], status
            checks.append(f"{provider}-reconcile-zero-network")

            result = run(
                request(
                    "result",
                    provider,
                    path,
                    attempt,
                    circuit=circuit(),
                    provider_options={"channel": "ibm_quantum_platform"},
                ),
                environment,
            )
            assert result["ok"], result
            assert result["data"]["counts"]["shots"] == 20
            checks.append(f"{provider}-result-zero-network")

            cancelled = run(
                request(
                    "cancel",
                    provider,
                    path,
                    attempt,
                    provider_options={"channel": "ibm_quantum_platform"},
                ),
                environment,
            )
            assert cancelled["ok"], cancelled
            assert cancelled["data"]["cancel_requested"] is True
            checks.append(f"{provider}-cancel-zero-network")

        if log.exists() and log.read_text(encoding="utf-8").strip():
            raise AssertionError(f"blocked egress attempts were recorded: {log.read_text()}")

    evidence = {
        "ok": True,
        "suite": "provider-runtime-egress-trap",
        "checks": checks,
        "blocked_network_attempts": 0,
        "credential_values_emitted": False,
        "live_calls_made": False,
        "transport": "intercepted_offline",
        "python": sys.version.split()[0],
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    (REPORTS / "providers_runtime_egress_trap.json").write_text(
        json.dumps(evidence, indent=2), encoding="utf-8"
    )
    print(json.dumps(evidence, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
