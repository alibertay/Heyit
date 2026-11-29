#!/usr/bin/env python3
"""Local multi-worker demonstration and restart-safety probe.

This is a loopback two-worker test, not a multi-host scheduler. It also kills the
service abruptly and restarts it against the same SQLite store to verify that no
duplicate terminal results are produced and in-flight work is classified rather
than silently retried.
"""
from __future__ import annotations

import json
import os
import socket
import sqlite3
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")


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
            return error.code, json.loads(payload)
        except Exception:  # noqa: BLE001
            return error.code, {"raw": payload[:500].decode("utf-8", "replace")}


def wait_ready(port: int, process: subprocess.Popen, timeout=20):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError("server exited early")
        try:
            status, document = request(port, "GET", "/healthz")
            if status == 200 and document.get("ok"):
                return
        except Exception:  # noqa: BLE001
            pass
        time.sleep(0.1)
    raise AssertionError("server did not become ready")


def start_server(store: Path, workers: int) -> tuple[subprocess.Popen, int]:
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
            str(workers),
        ],
        cwd=str(ROOT),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    wait_ready(port, process)
    return process, port


def slow_qasm() -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        "qubit[12] q;",
        "bit[12] c;",
    ]
    for layer in range(8):
        for q in range(12):
            lines.append(f"h q[{q}];")
            lines.append(f"rz(0.{layer + 1}{q}) q[{q}];")
        for q in range(11):
            lines.append(f"cx q[{q}], q[{q + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def restart_qasm() -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        "qubit[18] q;",
        "bit[18] c;",
    ]
    for layer in range(10):
        for q in range(18):
            lines.append(f"h q[{q}];")
            lines.append(f"rz(0.{layer + 1}{q}) q[{q}];")
        for q in range(17):
            lines.append(f"cx q[{q}], q[{q + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def terminal(state: str) -> bool:
    return state in {"succeeded", "failed", "cancelled", "timed_out", "reconciled"}


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    qasm = slow_qasm()
    crash_qasm = restart_qasm()
    with tempfile.TemporaryDirectory(prefix="qrt-workers-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        store = temp / "jobs.sqlite"

        # Normal two-worker completion and cancellation API exercise.
        process, port = start_server(store, 2)
        try:
            def submit(_):
                status, payload = request(
                    port,
                    "POST",
                    "/v1/jobs",
                    {"qasm": qasm, "shots": 256, "seed": 7},
                )
                assert status == 202 and payload["ok"], payload
                return payload["data"]["job_id"]

            with ThreadPoolExecutor(max_workers=8) as pool:
                ids = list(pool.map(submit, range(12)))
            deadline = time.time() + 180
            pending = set(ids)
            while pending and time.time() < deadline:
                for job_id in list(pending):
                    status, payload = request(port, "GET", f"/v1/jobs/{job_id}")
                    assert status == 200, payload
                    record = payload["data"]
                    if terminal(record["state"]):
                        pending.discard(job_id)
                        assert record["state"] in {"succeeded"}, record["state"]
                time.sleep(0.15)
            assert not pending, f"jobs did not finish: {pending}"
            checks.append("two-workers-12-jobs")

            status, payload = request(port, "POST", f"/v1/jobs/{ids[0]}/cancel")
            assert status in {200, 400, 409}, (status, payload)
            checks.append("cancel-endpoint")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()

        # Abrupt kill and restart against the same durable store.
        process, port = start_server(store, 2)
        try:
            submitted = []
            for _ in range(4):
                status, payload = request(
                    port,
                    "POST",
                    "/v1/jobs",
                    {"qasm": crash_qasm, "shots": 2048, "seed": 11},
                )
                assert status == 202, payload
                submitted.append(payload["data"]["job_id"])
            time.sleep(0.02)
        finally:
            process.kill()
            process.wait(timeout=10)

        process, port = start_server(store, 2)
        try:
            # No job may have two result commits, and in-flight jobs must be
            # classified rather than silently reported as successful.
            connection = sqlite3.connect(str(store))
            duplicate_commits = connection.execute(
                "SELECT job_id, COUNT(*) FROM events WHERE reason = 'result_committed' GROUP BY job_id HAVING COUNT(*) > 1"
            ).fetchall()
            connection.close()
            assert not duplicate_commits, duplicate_commits
            observed_states = set()
            for job_id in submitted:
                status, payload = request(port, "GET", f"/v1/jobs/{job_id}")
                if status == 200:
                    state = payload["data"]["state"]
                    observed_states.add(state)
                    assert state != "succeeded" or payload["data"]["result"] is not None
            checks.append("restart-no-duplicate-terminal")
            checks.append("restart-states:" + ",".join(sorted(observed_states)))
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()

    print(json.dumps({"ok": True, "checks": checks}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
