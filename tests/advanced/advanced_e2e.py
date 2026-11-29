#!/usr/bin/env python3
"""N08 advanced backend integration through HTTP and CLI."""
from __future__ import annotations

import json
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "debug" / ("qrt.exe" if not sys.platform.startswith("win") else "qrt.exe")
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def request(port: int, method: str, path: str, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}", data=data, method=method,
        headers={"Content-Type": "application/json"} if data else {},
    )
    try:
        with urllib.request.urlopen(req, timeout=15) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        payload = error.read()
        try:
            return error.code, json.loads(payload)
        except Exception:  # noqa: BLE001
            return error.code, {"raw": payload[:300].decode("utf-8", "replace")}


def main() -> int:
    failures = []
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-advanced-e2e-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        port = free_port()
        process = subprocess.Popen(
            [str(CLI), "--store", str(temp / "jobs.sqlite"), "serve", "--listen", f"127.0.0.1:{port}", "--workers", "1"],
            cwd=str(ROOT), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            deadline = time.time() + 20
            while time.time() < deadline:
                try:
                    status, health = request(port, "GET", "/healthz")
                    if status == 200:
                        break
                except Exception:  # noqa: BLE001
                    pass
                time.sleep(0.1)
            else:
                raise AssertionError("server did not become ready")
            status, backends = request(port, "GET", "/v1/backends")
            if status != 200 or not any(
                b["capabilities"]["id"] == "local-aer-noise" for b in backends["data"]["backends"]
            ):
                failures.append({"id": "http-advanced-discovery", "data": backends})
            checks.append("advanced-discovery")
            status, submitted = request(
                port, "POST", "/v1/jobs",
                {
                    "qasm": BELL, "shots": 200, "seed": 4,
                    "backend": "local-aer-noise", "allow_approximation": True,
                    "backend_options": {"noise_model": "depolarizing", "p": "0.2"},
                },
            )
            if status != 202 or not submitted.get("ok"):
                failures.append({"id": "http-advanced-submit", "data": submitted})
            else:
                job_id = submitted["data"]["job_id"]
                deadline = time.time() + 60
                record = None
                while time.time() < deadline:
                    status, fetched = request(port, "GET", f"/v1/jobs/{job_id}")
                    record = fetched.get("data")
                    if record and record["state"] in {"succeeded", "failed", "cancelled", "timed_out", "reconciled"}:
                        break
                    time.sleep(0.15)
                if not record or record["state"] != "succeeded":
                    failures.append({"id": "http-advanced-job", "data": record})
                else:
                    provenance = record["result"]["provenance"]
                    if provenance["selected_backend"] != "local-aer-noise" or provenance["mode"] != "noisy_simulation":
                        failures.append({"id": "http-advanced-provenance", "provenance": provenance})
                    if sum(record["result"]["result"]["counts"]["counts"].values()) != 200:
                        failures.append({"id": "http-advanced-counts", "result": record["result"]})
            checks.append("http-advanced-job")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
    report = {"schema": "qrt-advanced-e2e/1", "ok": not failures, "checks": checks, "failures": failures}
    out = ROOT / "artifacts" / "reports" / "advanced_e2e.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
