#!/usr/bin/env python3
"""Network-denied subprocess trap for the provider bridge.

Every bridge command exercised here must complete without opening a provider
socket. Any attempted connection fails the test and is recorded. Credential
values are dummy and must never appear in IPC/stdout/stderr.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BRIDGE = ROOT / "python" / "qrt_providers" / "bridge.py"
FIXTURES = ROOT / "tests" / "providers" / "fixtures"
IBM_FIXTURE = FIXTURES / "ibm_target_5q.json"
BRAKET_FIXTURE = FIXTURES / "braket_qpu_device.json"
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


def bridge_request(command: str, provider: str, **extra) -> dict:
    document = {
        "protocol_version": 1,
        "request_id": f"req-egress-{command}-{provider}",
        "command": command,
        "provider": provider,
        "timeout_seconds": 600,
    }
    document.update(extra)
    return document


def canonical_bell() -> dict:
    return {
        "qasm": """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
""",
        "num_qubits": 2,
        "num_clbits": 2,
        "measurements": [[0, 0], [1, 1]],
        "operations": [
            {"name": "h", "qubits": [0]},
            {"name": "cx", "qubits": [0, 1]},
        ],
        "bindings": {},
    }


def run(command: str, provider: str, trap_dir: Path, log: Path, secret_name: str, secret: str, **extra):
    environment = os.environ.copy()
    environment["PYTHONPATH"] = str(trap_dir) + os.pathsep + environment.get("PYTHONPATH", "")
    environment["PYTHONIOENCODING"] = "utf-8"
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    environment["QRT_PROVIDER_EGRESS_LOG"] = str(log)
    environment[secret_name] = secret
    request = bridge_request(command, provider, **extra)
    completed = subprocess.run(
        [sys.executable, str(BRIDGE)],
        input=json.dumps(request).encode("utf-8"),
        capture_output=True,
        timeout=600,
        env=environment,
        cwd=str(ROOT),
    )
    stdout = completed.stdout.decode("utf-8", "replace")
    stderr = completed.stderr.decode("utf-8", "replace")
    assert completed.returncode == 0, (completed.returncode, stdout[-1000:], stderr[-1000:])
    assert secret not in stdout and secret not in stderr
    reply = json.loads(stdout)
    assert reply["request_id"] == request["request_id"]
    return reply


def main() -> int:
    secret = "dummy-egress-test-secret-7f3b"
    with tempfile.TemporaryDirectory(prefix="qrt-provider-egress-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        trap_dir = temp / "trap"
        trap_dir.mkdir()
        (trap_dir / "sitecustomize.py").write_text(SITE_CUSTOMIZE, encoding="utf-8")
        log = temp / "egress.log"
        checks = []

        reply = run(
            "doctor",
            "ibm-quantum",
            trap_dir,
            log,
            "QRT_TEST_IBM_SECRET",
            secret,
            credential={"env_var": "QRT_TEST_IBM_SECRET"},
        )
        assert reply["ok"] is True
        assert reply["data"]["auth_attempted"] is False
        assert reply["data"]["network_attempted"] is False
        checks.append("ibm-doctor-no-network")

        reply = run(
            "doctor",
            "aws-braket",
            trap_dir,
            log,
            "QRT_TEST_AWS_SECRET",
            secret,
            credential={"env_var": "QRT_TEST_AWS_SECRET"},
        )
        assert reply["ok"] is True
        checks.append("braket-doctor-no-network")

        for provider, fixture, kind in (
            ("ibm-quantum", IBM_FIXTURE, "ibm-target"),
            ("aws-braket", BRAKET_FIXTURE, "braket-device"),
        ):
            extra = {
                "fixture": {"path": str(fixture), "kind": kind},
                "circuit": canonical_bell(),
                "shots": 20,
                "seed": 3,
                "cost": {"max_cost_microusd": 0, "allow_unknown": True},
            }
            reply = run(
                "plan",
                provider,
                trap_dir,
                log,
                "QRT_TEST_PROVIDER_SECRET",
                secret,
                **extra,
            )
            assert reply["ok"] is True, reply
            assert reply["data"]["execution"] == "dry_run_no_auth_no_network"
            reply = run(
                "run-offline",
                provider,
                trap_dir,
                log,
                "QRT_TEST_PROVIDER_SECRET",
                secret,
                **extra,
            )
            assert reply["ok"] is True, reply
            assert reply["data"]["execution"] == "offline_fixture_simulation_not_hardware"
            checks.append(f"{provider}-plan-offline-no-network")

        # Live submission must be refused before any SDK/network call when
        # authorization is absent.
        reply = run(
            "submit",
            "ibm-quantum",
            trap_dir,
            log,
            "QRT_TEST_IBM_SECRET",
            secret,
            fixture={"path": str(IBM_FIXTURE), "kind": "ibm-target"},
            circuit=canonical_bell(),
            shots=5,
            cost={"max_cost_microusd": 0, "allow_unknown": False},
            credential={"env_var": "QRT_TEST_IBM_SECRET"},
        )
        assert reply["ok"] is False
        assert reply["error"]["code"] == "AUTHORIZATION_REQUIRED", reply
        checks.append("live-submit-refused-before-network")

        if log.exists() and log.read_text(encoding="utf-8").strip():
            raise AssertionError(f"blocked egress attempts were recorded: {log.read_text()}")

    REPORTS.mkdir(parents=True, exist_ok=True)
    evidence = {
        "ok": True,
        "suite": "provider-egress-trap",
        "checks": checks,
        "blocked_network_attempts": 0,
        "credential_values_emitted": False,
        "live_calls_made": False,
        "python": sys.version.split()[0],
    }
    (REPORTS / "providers_egress_trap.json").write_text(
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
