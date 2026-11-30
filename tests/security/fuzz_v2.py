#!/usr/bin/env python3
"""Bounded, deterministic adversarial fuzz smoke suite for E04.

Covers the QASM/QIR parser boundary, JSON/HTTP request parsing, job identifiers,
provider configuration parsing and process survival. This is not a replacement
for libFuzzer/ASAN (unavailable on this Windows host) and records that limitation
honestly in evidence.
"""
from __future__ import annotations

import hashlib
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
CORPUS = Path(__file__).resolve().parent / "corpus"
EVIDENCE = ROOT / "artifacts" / "reports" / "e04_fuzz.json"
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


def run(args, timeout=20, env=None):
    environment = os.environ.copy()
    if env:
        environment.update(env)
    try:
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
    except subprocess.TimeoutExpired:
        return None


def envelope_ok(completed) -> bool:
    if completed is None:
        return False
    try:
        document = json.loads(completed.stdout)
    except Exception:  # noqa: BLE001
        return False
    return isinstance(document, dict) and isinstance(document.get("ok"), bool)


def mutate_qasm(base: str, rng: random.Random) -> str:
    operations = rng.randrange(6)
    data = list(base)
    if operations == 0 and data:
        for _ in range(rng.randrange(1, 12)):
            index = rng.randrange(len(data))
            data[index] = chr(rng.randrange(32, 127))
    elif operations == 1:
        return base[: rng.randrange(len(base) + 1)]
    elif operations == 2:
        insert = rng.randrange(len(data) + 1)
        data[insert:insert] = list("q[999999999999];" * rng.randrange(1, 20))
    elif operations == 3:
        data = list(base) * rng.randrange(2, 8)
    elif operations == 4:
        insert = rng.randrange(len(data) + 1)
        data[insert:insert] = list("(" * rng.randrange(10, 200) + ")" * rng.randrange(10, 200))
    else:
        data = [chr(rng.randrange(0, 256)) for _ in range(rng.randrange(0, 512))]
    return "".join(data)


def fuzz_qasm(rng: random.Random, work: Path, iterations=120):
    bases = [
        (CORPUS / "qasm" / "bell.qasm").read_text(encoding="utf-8"),
        (CORPUS / "qasm" / "deep_expr.qasm").read_text(encoding="utf-8"),
        (CORPUS / "qasm" / "bounded_loop.qasm").read_text(encoding="utf-8"),
        (CORPUS / "qasm" / "bad_include.qasm").read_text(encoding="utf-8"),
    ]
    failures = []
    accepted = 0
    target = work / "fuzz.qasm"
    for index in range(iterations):
        source = mutate_qasm(rng.choice(bases), rng)
        source = source[: 64 * 1024]
        target.write_text(source, encoding="utf-8", errors="replace")
        completed = run(["--json", "--no-store", "analyze", str(target)])
        if completed is None or not envelope_ok(completed):
            failures.append({"case": index, "reason": "timeout_or_invalid_envelope"})
            continue
        if "panicked at" in (completed.stdout + completed.stderr):
            failures.append({"case": index, "reason": "panic"})
            continue
        if completed.returncode not in range(0, 12):
            failures.append({"case": index, "reason": f"exit_{completed.returncode}"})
            continue
        if completed.returncode == 0:
            accepted += 1
    return {"iterations": iterations, "accepted": accepted, "failures": failures}


def fuzz_json_http(rng: random.Random, work: Path, iterations=80):
    port = free_port()
    process = subprocess.Popen(
        [
            str(BINARY),
            "--store",
            str(work / "fuzz-jobs.sqlite"),
            "serve",
            "--listen",
            f"127.0.0.1:{port}",
            "--json",
        ],
        cwd=str(ROOT),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    failures = []
    try:
        deadline = time.time() + 15
        while time.time() < deadline:
            try:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/healthz", timeout=1
                ) as response:
                    if response.status == 200:
                        break
            except Exception:  # noqa: BLE001
                time.sleep(0.1)
        else:
            raise AssertionError("fuzz server did not start")

        def post(payload: bytes):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/v1/analyze",
                data=payload,
                method="POST",
                headers={"Content-Type": "application/json"},
            )
            try:
                with urllib.request.urlopen(request, timeout=5) as response:
                    return response.status
            except urllib.error.HTTPError as error:
                return error.code
            except Exception:  # noqa: BLE001
                return -1

        seeds = ['{"qasm":"OPENQASM 3.0;","parameters":{}}', '{"qasm":}', "null", "[]", "{}"]
        for index in range(iterations):
            mode = rng.randrange(4)
            if mode == 0:
                payload = rng.choice(seeds).encode()
            elif mode == 1:
                depth = rng.randrange(10, 1500)
                payload = (b"[" * depth + b"]" * depth)[: 200_000]
            elif mode == 2:
                payload = json.dumps(
                    {"qasm": "OPENQASM 3.0;\n" + "//" + "A" * rng.randrange(0, 20000)}
                ).encode()
            else:
                payload = bytes(rng.randrange(0, 256) for _ in range(rng.randrange(0, 512)))
            status = post(payload)
            if status < 0 or status >= 500:
                failures.append({"case": index, "status": status})

        for hostile in (
            "'%20OR%201=1--",
            "../../../etc/passwd",
            "%00",
            "A" * 4096,
            "job-00000000-0000-0000-0000-000000000000%20OR%201",
        ):
            try:
                request = urllib.request.Request(
                    f"http://127.0.0.1:{port}/v1/jobs/{hostile}"
                )
                with urllib.request.urlopen(request, timeout=5) as response:
                    status = response.status
            except urllib.error.HTTPError as error:
                status = error.code
            except Exception:  # noqa: BLE001
                status = -1
            if status not in {400, 404}:
                failures.append({"case": "job-id", "status": status})

        raw_cases = [
            b"",
            b"garbage\r\n\r\n",
            b"GET /" + b"A" * 5000 + b" HTTP/1.1\r\n\r\n",
            b"GET /healthz HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            b"GET /healthz HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            b"POST /v1/analyze HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            b"POST /v1/analyze HTTP/1.1\r\n folded: yes\r\n\r\n",
            b"GET /healthz HTTP/1.1\r\n" + b"X: " + b"B" * 20000 + b"\r\n\r\n",
        ]
        for index, payload in enumerate(raw_cases):
            try:
                raw = socket.create_connection(("127.0.0.1", port), timeout=2)
                raw.sendall(payload)
                raw.settimeout(1)
                try:
                    raw.recv(1024)
                except OSError:
                    pass
                raw.close()
            except OSError as error:
                failures.append({"case": f"raw-{index}", "error": str(error)})

        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/healthz", timeout=5
            ) as response:
                if response.status != 200:
                    failures.append({"case": "survival", "status": response.status})
        except Exception as error:  # noqa: BLE001
            failures.append({"case": "survival", "error": str(error)})
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
        stdout = process.stdout.read() if process.stdout else ""
        stderr = process.stderr.read() if process.stderr else ""
        if "panicked at" in stdout + stderr:
            failures.append({"case": "server-panic"})
    return {"iterations": iterations, "raw_cases": 8, "failures": failures}


def fuzz_qir(work: Path, iterations=30):
    tool = ROOT / ".venv-tools" / ("Scripts" if os.name == "nt" else "bin")
    importer = ROOT / "python" / "qrt_qir" / "qir_import.py"
    available = tool.exists() and importer.exists()
    if not available:
        return {"available": False, "iterations": 0, "failures": [], "reason": "pinned QIR tool environment unavailable"}
    rng = random.Random(20261128)
    target = work / "fuzz.ll"
    failures = []
    seed = (CORPUS / "qir" / "invalid.ll").read_bytes()
    for index in range(iterations):
        payload = bytearray(seed)
        for _ in range(rng.randrange(1, 20)):
            if payload:
                payload[rng.randrange(len(payload))] = rng.randrange(0, 256)
        target.write_bytes(bytes(payload)[: 16 * 1024])
        completed = run(["--json", "--no-store", "analyze", "--qir", str(target)])
        if completed is None or not envelope_ok(completed):
            failures.append({"case": index, "reason": "timeout_or_invalid_envelope"})
            continue
        if "panicked at" in completed.stdout + completed.stderr:
            failures.append({"case": index, "reason": "panic"})
    return {"available": True, "iterations": iterations, "failures": failures}


def fuzz_provider_config(rng: random.Random, work: Path, iterations=20):
    failures = []
    for index in range(iterations):
        path = work / f"providers-{index}.json"
        mode = index % 4
        if mode == 0:
            path.write_text("{", encoding="utf-8")
        elif mode == 1:
            path.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "providers": [
                            {"id": "ibm-quantum", "enabled": True, "offline_fixture": "../../escape"}
                        ],
                    }
                ),
                encoding="utf-8",
            )
        elif mode == 2:
            path.write_text(
                "{" + '"x":' + "[" * 1200 + "]" * 1200 + "}", encoding="utf-8"
            )
        else:
            path.write_text(
                bytes(rng.randrange(0, 256) for _ in range(256)).decode("latin-1"),
                encoding="utf-8",
                errors="replace",
            )
        completed = run(["--json", "provider", "doctor", "--config", str(path)])
        if completed is None or not envelope_ok(completed):
            failures.append({"case": index, "reason": "timeout_or_invalid_envelope"})
        elif "panicked at" in completed.stdout + completed.stderr:
            failures.append({"case": index, "reason": "panic"})
    return {"iterations": iterations, "failures": failures}


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    started = time.perf_counter()
    rng = random.Random(20261128)
    (ROOT / "artifacts" / "reports").mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(
        prefix="qrt-fuzz-", dir=str(ROOT / "artifacts" / "tmp")
    ) as temp:
        work = Path(temp)
        qasm = fuzz_qasm(rng, work)
        http = fuzz_json_http(rng, work)
        qir = fuzz_qir(work)
        provider = fuzz_provider_config(rng, work)
    corpus_files = sorted(CORPUS.rglob("*"))
    corpus_hasher = hashlib.sha256()
    for path in corpus_files:
        if path.is_file():
            corpus_hasher.update(path.name.encode())
            corpus_hasher.update(path.read_bytes())
    result = {
        "ok": not (qasm["failures"] or http["failures"] or qir["failures"] or provider["failures"]),
        "suite": "e04-fuzz-smoke",
        "seed": 20261128,
        "bounded": True,
        "qasm": qasm,
        "http_json": http,
        "qir": qir,
        "provider_config": provider,
        "corpus_sha256": corpus_hasher.hexdigest(),
        "duration_seconds": round(time.perf_counter() - started, 2),
        "limitations": [
            "Windows host: libFuzzer/ASAN/UBSAN and cargo-fuzz are not available in this toolchain; this is a bounded deterministic smoke harness, not exhaustive fuzzing.",
            "QIR corpus coverage depends on the optional pinned PyQIR tool environment; absence is recorded rather than silently skipped.",
        ],
        "live_calls_made": False,
        "network_used": False,
    }
    EVIDENCE.write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps({key: result[key] for key in ("ok", "qasm", "http_json", "qir", "provider_config")}, indent=2))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
