#!/usr/bin/env python3
"""Security and fault-injection suite for the local QRT runtime.

Covers oversized/malicious input, allocation limits, path/include restrictions,
secret redaction, SQL-injection-shaped job ids, offline execution, HTTP body
limits and loopback/token policy. It exercises real processes and fails closed.
"""
from __future__ import annotations

import json
import os
import random
import socket
import subprocess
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


def run(args, timeout=120, env=None):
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


def parse(completed):
    try:
        return json.loads(completed.stdout)
    except Exception as error:  # noqa: BLE001
        raise AssertionError(
            f"invalid JSON on stdout: {error}\nstdout={completed.stdout[-1500:]}\nstderr={completed.stderr[-1500:]}"
        ) from error


def assert_no_panic(completed, label):
    combined = (completed.stdout or "") + (completed.stderr or "")
    assert "panicked at" not in combined, f"{label}: runtime panic detected\n{combined[-2000:]}"


def expect_error(completed, label, allowed_exits, allowed_kinds=None):
    assert_no_panic(completed, label)
    assert completed.returncode in allowed_exits, (
        f"{label}: exit {completed.returncode} not in {allowed_exits}\n"
        f"stdout={completed.stdout[-1000:]}\nstderr={completed.stderr[-1000:]}"
    )
    document = parse(completed)
    assert document.get("ok") is False, f"{label}: expected error envelope"
    kind = document["error"].get("kind")
    if allowed_kinds:
        assert kind in allowed_kinds, f"{label}: kind {kind} not in {allowed_kinds}"
    return document["error"]


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def wait_ready(port: int, process: subprocess.Popen, token: str | None = None):
    deadline = time.time() + 20
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError("server exited early")
        try:
            headers = {"Authorization": f"Bearer {token}"} if token else {}
            req = urllib.request.Request(f"http://127.0.0.1:{port}/healthz", headers=headers)
            with urllib.request.urlopen(req, timeout=2) as response:
                if response.status == 200:
                    return
        except Exception:  # noqa: BLE001
            pass
        time.sleep(0.10)
    raise AssertionError("server did not become ready")


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    rng = random.Random(20261128)
    temp_root = ROOT / "artifacts" / "tmp"
    temp_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="qrt-security-", dir=str(temp_root)) as temp:
        temp = Path(temp)
        bell = temp / "bell.qasm"
        bell.write_text(BELL, encoding="utf-8")
        store = temp / "jobs.sqlite"

        oversized = temp / "oversized.qasm"
        oversized.write_text("OPENQASM 3.0;\n" + "//" + "A" * (8 * 1024 * 1024 + 100), encoding="utf-8")
        expect_error(run(["--json", "analyze", str(oversized)]), "oversized-qasm", {4}, {"budget"})
        checks.append("oversized-qasm")

        huge = temp / "huge.qasm"
        huge.write_text("OPENQASM 3.0; qubit[100000] q;\n", encoding="utf-8")
        expect_error(run(["--json", "analyze", str(huge)]), "huge-qubit-count", {4}, {"budget"})
        checks.append("qubit-allocation-cap")

        deep = temp / "deep.qasm"
        expression = "(" * 200 + "0.5" + ")" * 200
        deep.write_text(
            f"OPENQASM 3.0; qubit[1] q; rx({expression}) q[0];\n", encoding="utf-8"
        )
        expect_error(run(["--json", "analyze", str(deep)]), "deep-expression", {2}, {"invalid_input"})
        checks.append("expression-depth-cap")

        nonfinite = temp / "nonfinite.qasm"
        nonfinite.write_text("OPENQASM 3.0; qubit[1] q; rx(1e999) q[0];\n", encoding="utf-8")
        expect_error(run(["--json", "analyze", str(nonfinite)]), "nonfinite-angle", {2}, {"invalid_input"})
        checks.append("nonfinite-angle")

        duplicate = temp / "duplicate.qasm"
        duplicate.write_text("OPENQASM 3.0; qubit[2] q; cx q[0], q[0];\n", encoding="utf-8")
        expect_error(run(["--json", "analyze", str(duplicate)]), "duplicate-operand", {2}, {"invalid_input"})
        checks.append("duplicate-operand")

        include = temp / "include.qasm"
        secret_file = temp / "secret.txt"
        secret_file.write_text("TOP-SECRET-FILE-CONTENTS", encoding="utf-8")
        include.write_text(f'OPENQASM 3.0; include "{secret_file.as_posix()}";\n', encoding="utf-8")
        completed = run(["--json", "analyze", str(include)])
        expect_error(completed, "include-path", {3}, {"unsupported"})
        assert "TOP-SECRET-FILE-CONTENTS" not in completed.stdout
        checks.append("include-path-denied")

        expect_error(
            run(["--json", "--no-store", "run", str(bell), "--shots", "100000000"]),
            "shot-overflow",
            {4},
            {"budget"},
        )
        expect_error(
            run(["--json", "--no-store", "run", str(bell), "--shots", "100", "--max-shots", "1"]),
            "shot-policy",
            {4},
            {"budget"},
        )
        checks.append("shot-limits")

        memory_qasm = temp / "memory.qasm"
        memory_qasm.write_text(
            "OPENQASM 3.0; include \"stdgates.inc\"; qubit[20] q; bit[20] c; h q[0]; rz(0.1) q[0]; c = measure q;\n",
            encoding="utf-8",
        )
        expect_error(
            run(
                [
                    "--json",
                    "--no-store",
                    "run",
                    str(memory_qasm),
                    "--max-memory-mb",
                    "1",
                ]
            ),
            "memory-cap",
            {8},
            {"backend_unavailable"},
        )
        checks.append("memory-cap")

        sql_id = "x' OR 1=1 --"
        expect_error(
            run(["--json", "--store", str(store), "jobs", "get", sql_id]),
            "sql-shaped-job-id",
            {2},
            {"invalid_input"},
        )
        expect_error(
            run(["--json", "estimate", str(bell), "--observable", "ZZ", "--confidence", "2"]),
            "invalid-confidence",
            {2},
            {"invalid_input"},
        )
        expect_error(
            run(["--json", "estimate", str(bell), "--observable", "QQ"]),
            "invalid-observable",
            {2},
            {"invalid_input"},
        )
        checks.append("typed-injection-inputs")

        secret = "S3CR3T-ENV-TOKEN-DO-NOT-PRINT"
        doctor = run(
            ["--json", "doctor"],
            env={
                "IBM_QUANTUM_TOKEN": secret,
                "QRT_SERVER_TOKEN": secret,
                "AWS_SECRET_ACCESS_KEY": secret,
            },
        )
        assert doctor.returncode == 0, doctor.stderr
        combined = doctor.stdout + doctor.stderr
        assert secret not in combined, "doctor leaked a credential value"
        checks.append("doctor-secret-redaction")

        proxy_env = {
            "HTTP_PROXY": "http://127.0.0.1:9",
            "HTTPS_PROXY": "http://127.0.0.1:9",
            "ALL_PROXY": "http://127.0.0.1:9",
        }
        offline = run(
            ["--json", "--no-store", "run", str(bell), "--shots", "100", "--seed", "1"],
            env=proxy_env,
        )
        assert offline.returncode == 0, offline.stderr
        assert parse(offline)["ok"] is True
        checks.append("offline-no-network")

        # Malformed input fuzz: never panic; only typed errors.
        for index in range(24):
            payload = "OPENQASM 3.0; " + "".join(
                rng.choice("[]();{}:=+*/^<>!abcdefghijklmnopqrstuvwxyz0123456789, \"\n\t")
                for _ in range(rng.randint(0, 400))
            )
            path = temp / f"fuzz-{index}.qasm"
            path.write_text(payload, encoding="utf-8")
            completed = run(["--json", "analyze", str(path)])
            assert_no_panic(completed, f"fuzz-{index}")
            if completed.returncode not in {0, 2, 3, 4}:
                raise AssertionError(f"fuzz-{index}: unexpected exit {completed.returncode}: {completed.stderr[-500:]}")
            parse(completed)
        checks.append("malformed-input-fuzz")

        # HTTP request size and auth policy.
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
                "1",
            ],
            cwd=str(ROOT),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env={**os.environ, "QRT_SERVER_TOKEN": secret},
        )
        try:
            wait_ready(port, process, token=secret)
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=3)
                raise AssertionError("unauthenticated request succeeded")
            except urllib.error.HTTPError as error:
                assert error.code == 401
            with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
                sock.sendall(
                    (
                        "POST /v1/jobs HTTP/1.1\r\nHost: localhost\r\n"
                        "Content-Type: application/json\r\nContent-Length: 2000000\r\n"
                        f"Authorization: Bearer {secret}\r\nConnection: close\r\n\r\n"
                    ).encode()
                )
                data = sock.recv(4096)
                assert b"413" in data, data[:500]
            checks.append("http-auth-and-body-cap")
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
