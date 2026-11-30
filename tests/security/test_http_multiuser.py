#!/usr/bin/env python3
"""E02 secure multi-user HTTP verification.

Runs a real Rustls TLS listener with a versioned bearer-token config and checks
unauthorized access, tenant isolation, token rotation, replay rejection, quotas,
worker trust separation, fail-closed binding, TLS downgrade refusal and log
redaction. Uses only the standard library plus the repository's own certgen.
"""
from __future__ import annotations

import hashlib
import http.client
import json
import os
import platform
import secrets
import socket
import ssl
import subprocess
import tempfile
import time
import traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
QRTD = ROOT / "target" / "debug" / ("qrtd.exe" if os.name == "nt" else "qrtd")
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


def sha256(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def token(prefix: str) -> str:
    return prefix + secrets.token_urlsafe(32)


def auth_document(tokens, tenants):
    return {
        "schema_version": 1,
        "replay_window_seconds": 120,
        "nonce_cache_capacity": 1024,
        "defaults": {
            "max_jobs_per_minute": 30,
            "max_concurrent_jobs": 4,
            "max_shots": 5000,
            "max_memory_bytes": 64 * 1024 * 1024,
            "max_body_bytes": 200_000,
            "max_queued_jobs": 8,
        },
        "tenants": tenants,
        "tokens": tokens,
    }


def write_auth(path: Path, document: dict):
    path.write_text(json.dumps(document, indent=2), encoding="utf-8")
    future = time.time() + 5
    os.utime(path, (future, future))


def ensure_certgen():
    if not QRTD.exists():
        subprocess.run(
            ["cargo", "build", "-p", "qrt-distributed", "--bin", "qrtd"],
            cwd=str(ROOT),
            check=True,
            capture_output=True,
            text=True,
        )
    out = ROOT / "artifacts" / "tmp" / "http-multiuser-pki"
    if (out / "coordinator.pem").exists() and (out / "ca.pem").exists():
        return out / "ca.pem", out / "coordinator.pem", out / "coordinator.key"
    result = subprocess.run(
        [str(QRTD), "certgen", "--out", str(out), "--workers", "1"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        check=True,
    )
    summary = json.loads(result.stdout)
    return (
        Path(summary["ca_cert"]),
        Path(summary["coordinator"]["cert"]),
        Path(summary["coordinator"]["key"]),
    )


def new_nonce() -> str:
    return secrets.token_hex(12)


class Client:
    def __init__(self, port: int, ca: Path):
        self.port = port
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.context.load_verify_locations(cafile=str(ca))
        self.context.check_hostname = True
        self.context.verify_mode = ssl.CERT_REQUIRED

    def request(
        self,
        method: str,
        path: str,
        body: dict | None = None,
        bearer: str | None = None,
        nonce: str | None = None,
        timestamp: int | None = None,
        headers: dict | None = None,
        raw_body: bytes | None = None,
        context: ssl.SSLContext | None = None,
    ):
        data = raw_body
        if data is None and body is not None:
            data = json.dumps(body).encode()
        request_headers = dict(headers or {})
        if data is not None:
            request_headers.setdefault("Content-Type", "application/json")
        if bearer is not None:
            request_headers["Authorization"] = f"Bearer {bearer}"
        request_headers["X-QRT-Timestamp"] = str(
            int(time.time()) if timestamp is None else timestamp
        )
        request_headers["X-QRT-Nonce"] = new_nonce() if nonce is None else nonce
        connection = http.client.HTTPSConnection(
            "127.0.0.1", self.port, timeout=10, context=context or self.context
        )
        try:
            connection.request(method, path, body=data, headers=request_headers)
            response = connection.getresponse()
            payload = response.read()
            try:
                parsed = json.loads(payload)
            except Exception:
                parsed = {"raw": payload[:300].decode("utf-8", "replace")}
            return response.status, parsed
        finally:
            connection.close()


def wait_ready(client: Client, alice: str, process: subprocess.Popen, timeout=25):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        if process.poll() is not None:
            out = (process.stdout.read() if process.stdout else "")[-2000:]
            err = (process.stderr.read() if process.stderr else "")[-2000:]
            raise AssertionError(f"server exited early\nstdout={out}\nstderr={err}")
        try:
            status, document = client.request("GET", "/healthz", bearer=alice)
            if status == 200 and document.get("ok"):
                return
            last = (status, document)
        except (ssl.SSLError, OSError, ConnectionError) as error:
            last = repr(error)
        time.sleep(0.1)
    raise AssertionError(f"server did not become ready: {last}")


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    ca, cert, key = ensure_certgen()
    checks = []
    alice_token = token("alice-")
    alice_rotated = token("alice2-")
    bob_token = token("bob-")
    worker_token = token("worker-")
    limited_token = token("limited-")
    tenants = [
        {"id": "alice"},
        {"id": "bob"},
        {
            "id": "limited",
            "quota": {
                "max_jobs_per_minute": 1,
                "max_concurrent_jobs": 1,
                "max_shots": 100,
                "max_memory_bytes": 8 * 1024 * 1024,
                "max_body_bytes": 50_000,
                "max_queued_jobs": 2,
            },
        },
        {"id": "system"},
    ]
    tokens = [
        {"id": "alice-1", "tenant": "alice", "role": "user", "token_sha256": sha256(alice_token)},
        {"id": "bob-1", "tenant": "bob", "role": "user", "token_sha256": sha256(bob_token)},
        {
            "id": "worker-1",
            "tenant": "system",
            "role": "worker",
            "token_sha256": sha256(worker_token),
        },
        {
            "id": "limited-1",
            "tenant": "limited",
            "role": "user",
            "token_sha256": sha256(limited_token),
        },
    ]
    with tempfile.TemporaryDirectory(
        prefix="qrt-multiuser-", dir=str(ROOT / "artifacts" / "tmp")
    ) as temp:
        temp = Path(temp)
        auth_path = temp / "auth.json"
        write_auth(auth_path, auth_document(tokens, tenants))
        port = free_port()
        process = subprocess.Popen(
            [
                str(BINARY),
                "--store",
                str(temp / "jobs.sqlite"),
                "--json",
                "serve",
                "--listen",
                f"127.0.0.1:{port}",
                "--workers",
                "2",
                "--tls-cert",
                str(cert),
                "--tls-key",
                str(key),
                "--auth-config",
                str(auth_path),
                "--state-dir",
                str(temp / "server-state"),
            ],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        client = Client(port, ca)
        try:
            wait_ready(client, alice_token, process)
            checks.append("tls-ready")

            status, _ = client.request("GET", "/v1/backends")
            assert status == 401, status
            status, _ = client.request("GET", "/v1/backends", bearer="wrong-" + "0" * 40)
            assert status == 401, status
            checks.append("unauthorized")

            status, document = client.request("GET", "/v1/features", bearer=alice_token)
            assert status == 200 and document["ok"], document
            assert document["data"]["schema"] == "qrt-features/1"
            assert document["data"]["external_execution"]["enabled_by_default"] is False
            status, document = client.request("GET", "/v1/version", bearer=alice_token)
            assert status == 200 and document["data"]["api_version"] == "1.0.0"
            checks.append("features-and-version")

            status, submitted = client.request(
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 200, "seed": 7},
                bearer=alice_token,
            )
            assert status == 202 and submitted["ok"], submitted
            alice_job = submitted["data"]["job_id"]
            status, listed = client.request("GET", "/v1/jobs", bearer=alice_token)
            assert status == 200 and any(item["id"] == alice_job for item in listed["data"])
            status, crossed = client.request("GET", f"/v1/jobs/{alice_job}", bearer=bob_token)
            assert status == 404, crossed
            status, crossed = client.request(
                "GET", f"/v1/jobs/{alice_job}/result", bearer=bob_token
            )
            assert status == 404, crossed
            status, bob_list = client.request("GET", "/v1/jobs", bearer=bob_token)
            assert status == 200 and all(item["id"] != alice_job for item in bob_list["data"])
            checks.append("tenant-isolation")

            status, _ = client.request("GET", f"/v1/jobs/{alice_job}", bearer=worker_token)
            assert status in {403, 404}, status
            status, _ = client.request("GET", "/v1/jobs", bearer=worker_token)
            assert status == 403, status
            status, worker_status = client.request(
                "GET", "/v1/worker/status", bearer=worker_token
            )
            assert status == 200 and worker_status["data"]["role"] == "worker"
            status, _ = client.request("GET", "/v1/worker/status", bearer=alice_token)
            assert status == 403, status
            checks.append("worker-trust-separation")

            nonce = new_nonce()
            stamp = int(time.time())
            status, first = client.request(
                "POST",
                "/v1/analyze",
                {"qasm": BELL},
                bearer=alice_token,
                nonce=nonce,
                timestamp=stamp,
            )
            assert status == 200 and first["ok"], first
            status, replay = client.request(
                "POST",
                "/v1/analyze",
                {"qasm": BELL},
                bearer=alice_token,
                nonce=nonce,
                timestamp=stamp,
            )
            assert status == 409, replay
            status, stale = client.request(
                "POST",
                "/v1/analyze",
                {"qasm": BELL},
                bearer=alice_token,
                timestamp=stamp - 600,
            )
            assert status == 409, stale
            checks.append("replay-protection")

            status, too_large = client.request(
                "POST",
                "/v1/analyze",
                {"qasm": BELL},
                bearer=limited_token,
                raw_body=b"{" + b" " * 60_000 + b"}",
            )
            assert status == 413, too_large
            status, shots = client.request(
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 1000},
                bearer=limited_token,
            )
            assert status == 429, shots
            status, ok = client.request(
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 10},
                bearer=limited_token,
            )
            assert status == 202, ok
            status, rate = client.request(
                "POST",
                "/v1/jobs",
                {"qasm": BELL, "shots": 10},
                bearer=limited_token,
            )
            assert status == 429, rate
            checks.append("tenant-quotas")

            rotated_tokens = [
                {
                    "id": "alice-2",
                    "tenant": "alice",
                    "role": "user",
                    "token_sha256": sha256(alice_rotated),
                },
                {"id": "bob-1", "tenant": "bob", "role": "user", "token_sha256": sha256(bob_token)},
                {
                    "id": "worker-1",
                    "tenant": "system",
                    "role": "worker",
                    "token_sha256": sha256(worker_token),
                },
                {
                    "id": "limited-1",
                    "tenant": "limited",
                    "role": "user",
                    "token_sha256": sha256(limited_token),
                },
            ]
            write_auth(auth_path, auth_document(rotated_tokens, tenants))
            status, _ = client.request("GET", "/v1/backends", bearer=alice_token)
            assert status == 401, status
            status, after = client.request("GET", "/v1/backends", bearer=alice_rotated)
            assert status == 200 and after["ok"], after
            checks.append("token-rotation")

            wrong_context = ssl.create_default_context()
            try:
                status, _ = client.request(
                    "GET", "/v1/backends", bearer=alice_rotated, context=wrong_context
                )
                raise AssertionError(f"untrusted CA unexpectedly accepted: {status}")
            except ssl.SSLError:
                pass
            checks.append("tls-client-verification")

            raw = socket.create_connection(("127.0.0.1", port), timeout=5)
            try:
                raw.sendall(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
                received = raw.recv(200)
                assert b"200 OK" not in received, received
            except OSError:
                pass
            finally:
                raw.close()
            checks.append("tls-downgrade-refused")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
            stdout = process.stdout.read() if process.stdout else ""
            stderr = process.stderr.read() if process.stderr else ""
            combined = stdout + stderr
            for secret_value in (
                alice_token,
                alice_rotated,
                bob_token,
                worker_token,
                limited_token,
            ):
                assert secret_value not in combined, "token leaked into server logs"
            assert "Authorization" not in combined
            assert "OPENQASM" not in combined
            assert '"event": "http_request"' in combined.splitlines()[0] or "http_request" in combined, combined[-1000:]
            checks.append("log-redaction")

        for args, label in (
            (
                [
                    str(BINARY),
                    "--store",
                    str(temp / "remote1.sqlite"),
                    "serve",
                    "--listen",
                    f"0.0.0.0:{free_port()}",
                    "--allow-remote",
                ],
                "nonloopback-without-tls-auth",
            ),
            (
                [
                    str(BINARY),
                    "--store",
                    str(temp / "remote2.sqlite"),
                    "serve",
                    "--listen",
                    f"0.0.0.0:{free_port()}",
                    "--allow-remote",
                    "--tls-cert",
                    str(cert),
                    "--tls-key",
                    str(key),
                ],
                "nonloopback-without-auth",
            ),
        ):
            refused = subprocess.run(
                args,
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=20,
            )
            assert refused.returncode != 0, label
            assert "non-loopback" in (refused.stdout + refused.stderr).lower(), label
            checks.append(label)

        auth_text = auth_path.read_text(encoding="utf-8")
        assert alice_token not in auth_text and bob_token not in auth_text
        checks.append("auth-config-digests-only")
    evidence = {
        "ok": True,
        "suite": "e02-http-multiuser",
        "checks": checks,
        "tls": "rustls",
        "auth": "sha256-bearer-with-nonce-timestamp",
        "live_calls_made": False,
        "network_used": False,
        "limitations": [
            "Loopback topology only; this is not a public-internet deployment test.",
            "Bearer tokens plus nonce/timestamp replay protection are used; request-signing HMAC/OAuth are out of scope."
        ],
    }
    reports = ROOT / "artifacts" / "reports"
    reports.mkdir(parents=True, exist_ok=True)
    (reports / "e02_http_multiuser.json").write_text(
        json.dumps(evidence, indent=2), encoding="utf-8"
    )
    print(json.dumps({"ok": True, "checks": checks}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(
            json.dumps(
                {"ok": False, "error": str(error), "traceback": traceback.format_exc()},
                indent=2,
            )
        )
        raise SystemExit(1)
