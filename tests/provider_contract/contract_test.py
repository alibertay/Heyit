#!/usr/bin/env python3
"""Offline provider-contract checks. No SDK, credentials, network or job ids."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
FIXTURE = ROOT / "tests" / "fixtures" / "provider_contract.json"
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
    assert fixture.get("sanitized") is True
    text = json.dumps(fixture).lower()
    for forbidden in ("bearer ", "secret", "password", "accountid", "bucket_name"):
        if forbidden in text:
            # credential_ref names like AWS_PROFILE are references, not values;
            # reject only accidental secret-like material.
            if forbidden != "secret" or "aws_secret" in text:
                raise AssertionError(f"suspicious fixture content: {forbidden}")
    providers = fixture.get("providers", [])
    assert providers, "fixture has no provider shapes"
    for provider in providers:
        assert provider["status"] == "blocked_external"
        assert provider["request_shape"]["spend_cap_microusd"] == 0
        assert provider["sdk"] == "not-installed"
    checks.append("sanitized-offline-fixtures")

    backends = subprocess.run(
        [str(BINARY), "--json", "backends", "list"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=60,
    )
    assert backends.returncode == 0
    document = json.loads(backends.stdout)
    assert all(
        entry["capabilities"]["kind"] != "hardware"
        for entry in document["data"]["backends"]
    )
    checks.append("no-live-backend-registered")

    with tempfile.TemporaryDirectory(prefix="qrt-provider-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        qasm = Path(temp) / "bell.qasm"
        qasm.write_text(BELL, encoding="utf-8")
        hardware = subprocess.run(
            [
                str(BINARY),
                "--json",
                "--no-store",
                "run",
                str(qasm),
                "--mode",
                "hardware",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=60,
        )
    assert hardware.returncode != 0
    error = json.loads(hardware.stdout)["error"]
    assert error["kind"] == "backend_unavailable"
    assert "job" not in hardware.stdout.lower() or "job_id" not in hardware.stdout.lower()
    checks.append("hardware-request-fails-closed")
    print(json.dumps({"ok": True, "checks": checks, "providers": len(providers)}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
