#!/usr/bin/env python3
"""Loopback HTTP integration test for the local QRT service."""
from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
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


def request(port: int, method: str, path: str, body: dict | None = None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        payload = error.read()
        try:
            parsed = json.loads(payload)
        except Exception:  # noqa: BLE001
            parsed = {"raw": payload[:500].decode("utf-8", "replace")}
        return error.code, parsed


def wait_ready(port: int, process: subprocess.Popen, timeout=20):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError(f"server exited early: {process.stderr.read()[-2000:]}")
        try:
            status, document = request(port, "GET", "/healthz")
            if status == 200 and document.get("ok"):
                return
        except (urllib.error.URLError, ConnectionError, TimeoutError):
            pass
        time.sleep(0.15)
    raise AssertionError("server did not become ready")


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-http-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        store = temp / "jobs.sqlite"
        port = free_port()
        process = subprocess.Popen(
            [
                str(BINARY),
                "--store",
                str(store),
                "serve",
                "--listen",
                f"127.0.0.1:{port}",
                "--workers",
                "2",
                "--json",
            ],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        try:
            wait_ready(port, process)
            checks.append("health")
            status, backends = request(port, "GET", "/v1/backends")
            assert status == 200 and backends["ok"]
            assert any(
                entry["capabilities"]["id"] == "local-statevector"
                for entry in backends["data"]["backends"]
            )
            checks.append("backends")
            status, analyzed = request(port, "POST", "/v1/analyze", {"qasm": BELL})
            assert status == 200 and analyzed["ok"], analyzed
            assert analyzed["data"]["analysis"]["measurements"] == 2
            checks.append("analyze")
            status, planned = request(
                port, "POST", "/v1/plan", {"qasm": BELL, "shots": 1000, "seed": 42}
            )
            assert status == 200 and planned["ok"], planned
            assert planned["data"]["plan_hash"]
            checks.append("plan")

            status, split_planned = request(
                port,
                "POST",
                "/v1/plan",
                {
                    "qasm": BELL,
                    "shots": 100,
                    "seed": 42,
                    "allocation": "split",
                    "split_shots": [40, 60],
                },
            )
            assert status == 200 and split_planned["ok"], split_planned
            assert split_planned["data"]["split_plan"]["requested_shots"] == 100
            checks.append("split-plan")

            status, split_run = request(
                port,
                "POST",
                "/v1/split/run",
                {
                    "qasm": BELL,
                    "shots": 100,
                    "seed": 42,
                    "allocation": "split",
                    "split_shots": [40, 60],
                },
            )
            assert status == 200 and split_run["ok"], split_run
            pooled = split_run["data"]["pooled"]
            assert pooled["counts"]["shots"] == 100
            assert pooled["observed_shots"] == 100
            assert set(pooled["counts"]["counts"]) <= {"00", "11"}
            child_qea = split_run["data"]["qea_children"]
            assert len(child_qea) == 2
            assert all(child["parent_id"] == split_run["data"]["plan"]["parent_id"] for child in child_qea)
            checks.append("split-run")

            status, submitted = request(
                port,
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 2000, "seed": 42},
            )
            assert status == 202 and submitted["ok"], submitted
            job_id = submitted["data"]["job_id"]
            deadline = time.time() + 20
            record = None
            while time.time() < deadline:
                status, fetched = request(port, "GET", f"/v1/jobs/{job_id}")
                assert status == 200 and fetched["ok"], fetched
                record = fetched["data"]
                if record["state"] in {"succeeded", "failed", "cancelled", "timed_out", "reconciled"}:
                    break
                time.sleep(0.1)
            assert record is not None and record["state"] == "succeeded", record
            assert record["result"] is not None
            counts = record["result"]["result"]["counts"]["counts"]
            assert sum(counts.values()) == 2000
            assert set(counts) <= {"00", "11"}
            checks.append("jobs-submit-poll-result")

            status, result_payload = request(port, "GET", f"/v1/jobs/{job_id}/result")
            assert status == 200 and result_payload["ok"]
            assert result_payload["data"]["provenance"]["selected_backend"].startswith("local-")
            status, qea_payload = request(port, "GET", f"/v1/jobs/{job_id}/qea")
            assert status == 200 and qea_payload["ok"], qea_payload
            qea = qea_payload["data"]
            assert qea["job_id"] == job_id
            assert qea["evidence"] == "actual_local"
            assert qea["provenance"]["contains_circuit_data"] is False
            assert qea["provenance"]["contains_secrets"] is False
            assert qea["record_id"] == qea["record_hash"]
            assert qea["decision"]["rejected_alternatives"]
            checks.append("jobs-qea")
            status, listed = request(port, "GET", "/v1/jobs")
            assert status == 200 and any(entry["id"] == job_id for entry in listed["data"])
            checks.append("jobs-result-list")

            status, cancelled = request(port, "POST", f"/v1/jobs/{job_id}/cancel")
            assert status in {200, 400, 409}, (status, cancelled)
            checks.append("jobs-cancel-endpoint")

            status, invalid = request(
                port, "POST", "/v1/jobs", {"qasm": BELL, "mystery": True}
            )
            assert status == 400 and not invalid["ok"], invalid
            status, hardware = request(
                port,
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 10, "mode": "hardware"},
            )
            assert status in {400, 422, 503}, (status, hardware)
            assert not hardware["ok"]
            status, missing = request(port, "GET", "/v1/jobs/not-a-real-job")
            assert status == 404
            checks.append("http-errors")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)

        remote_port = free_port()
        refused = subprocess.run(
            [
                str(BINARY),
                "--store",
                str(temp / "remote.sqlite"),
                "serve",
                "--listen",
                f"0.0.0.0:{remote_port}",
                "--allow-remote",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=20,
        )
        assert refused.returncode != 0
        assert "non-loopback" in (refused.stdout + refused.stderr).lower()
        checks.append("remote-binding-denied")
    print(json.dumps({"ok": True, "checks": checks}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
