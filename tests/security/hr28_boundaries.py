#!/usr/bin/env python3
"""HR28 adversarial boundaries: auth, bounds/overflow, optional engine loading,
secret redaction and provider-config refusal. No live provider call is made."""
from __future__ import annotations

import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr28_boundaries.json"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
if not BINARY.exists():
    BINARY = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")


def run(args, env=None, timeout=120):
    environment = os.environ.copy()
    if env:
        environment.update(env)
    return subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=environment,
    )


def parse(completed, label):
    try:
        return json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(f"{label}: invalid JSON stdout={completed.stdout[-500:]} stderr={completed.stderr[-500:]}") from error


def expect_error(completed, label, kinds):
    document = parse(completed, label)
    assert completed.returncode != 0 and document.get("ok") is False, (label, completed.returncode, document)
    kind = document["error"].get("kind")
    assert kind in kinds, (label, kind, document["error"])
    return document["error"]


def free_port():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def http(port, method, path, body=None, token=None):
    data = None if body is None else (body if isinstance(body, bytes) else json.dumps(body).encode())
    headers = {"Content-Type": "application/json"} if data is not None else {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        try:
            return error.code, error.read()
        except ConnectionError:
            return error.code, b""
    except ConnectionError:
        return 0, b""


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-hr28-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        # Secret redaction: fake values must never appear in doctor output.
        fake = {
            "QRT_IBM_TOKEN": "SEKRET-IBM-TOKEN-VALUE-123456",
            "AWS_ACCESS_KEY_ID": "AKIAIOSFODNN7EXAMPLE",
            "AWS_SECRET_ACCESS_KEY": "SEKRET-AWS-SECRET-VALUE-123456",
            "QRT_SERVER_TOKEN": "SEKRET-SERVER-TOKEN-VALUE-123456",
        }
        doctor = run(["--json", "doctor"], env=fake)
        assert doctor.returncode == 0, doctor.stderr
        combined = doctor.stdout + doctor.stderr
        for value in fake.values():
            assert value not in combined, "doctor leaked a secret-like environment value"
        checks.append("secret-redaction")

        # Bounds/overflow: huge cost cap and huge shot values must be typed.
        expect_error(
            run(["--json", "--no-store", "run", "examples/bell.qasm", "--shots", "100", "--max-provider-cost-usd", "999999999999999999999999999"]),
            "cost-overflow",
            {"budget", "invalid_input"},
        )
        overflow = run(["--json", "--no-store", "run", "examples/bell.qasm", "--shots", "18446744073709551616"])
        assert overflow.returncode != 0, overflow.stdout
        assert "panicked at" not in (overflow.stdout + overflow.stderr)
        checks.append("bounds-overflow")

        # Optional engine loading must fail closed, never silently use CPU.
        missing = temp / "missing-python.exe"
        gpu = run(
            ["--json", "--no-store", "run", "examples/ghz.qasm", "--shots", "8", "--backend", "local-gpu-statevector"],
            env={"QRT_GPU_PYTHON": str(missing), "QRT_GPU_WORKER": str(missing), "QRT_GPU_ONESHOT_WORKER": str(missing)},
        )
        document = parse(gpu, "gpu-missing")
        assert gpu.returncode != 0 and document.get("ok") is False, document
        assert document["error"]["kind"] in {"backend_unavailable", "budget"}, document["error"]
        assert "local-statevector" not in gpu.stdout
        checks.append("optional-engine-fail-closed")

        # Malformed provider config is a typed refusal before any send.
        bad_config = temp / "bad-config.json"
        bad_config.write_text("{not json", encoding="utf-8")
        expect_error(
            run(["--json", "provider", "plan", "examples/bell.qasm", "--provider", "ibm-quantum", "--config", str(bad_config)]),
            "malformed-provider-config",
            {"invalid_input", "storage", "io", "backend_unavailable"},
        )
        checks.append("provider-config-refusal")

        # HTTP auth/body/id boundaries.
        token = "hr28-local-token-123456"
        port = free_port()
        process = subprocess.Popen(
            [str(BINARY), "--store", str(temp / "jobs.sqlite"), "serve", "--listen", f"127.0.0.1:{port}", "--workers", "1"],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            env={**os.environ, "QRT_SERVER_TOKEN": token},
        )
        try:
            deadline = time.time() + 30
            while time.time() < deadline:
                if process.poll() is not None:
                    raise AssertionError(process.stderr.read()[-1000:])
                try:
                    status, _ = http(port, "GET", "/healthz", token=token)
                    if status == 200:
                        break
                except Exception:  # noqa: BLE001
                    pass
                time.sleep(0.1)
            else:
                raise AssertionError("server did not start")
            status, _ = http(port, "GET", "/healthz")
            assert status == 401, status
            status, _ = http(port, "GET", "/healthz", token="wrong-token")
            assert status == 401, status
            status, _ = http(port, "GET", "/healthz", token=token)
            assert status == 200, status
            status, _ = http(port, "POST", "/v1/plan", b"{not json", token=token)
            assert status == 400, status
            status, _ = http(port, "POST", "/v1/plan", b"{" + b"a" * (1024 * 1024 + 32) + b"}", token=token)
            assert status in {413, 0}, status
            status, _ = http(port, "GET", "/v1/jobs/..%2Fescape", token=token)
            assert status in {400, 404}, status
            checks.append("http-auth-body-id-boundaries")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()

    evidence = {
        "schema": "qrt-hr28-boundaries/1",
        "status": "PASS",
        "checks": checks,
        "network_used": False,
        "live_provider_calls": False,
        "credentials_read": False,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(json.dumps({"ok": True, "checks": checks, "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
