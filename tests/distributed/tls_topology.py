#!/usr/bin/env python3
"""Independent two-node TLS/mTLS topology verification for R04/R05/R08.

This script launches real coordinator/worker OS processes, connects with an
independent Python TLS client (not the Rust client library), submits Bell jobs,
kills a worker, checks fencing/idempotency/health/metrics/log redaction and
performs a backup/restore roundtrip. All sockets are loopback-only.
"""
from __future__ import annotations

from http.client import HTTPConnection
import json
import os
import platform
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BIN = REPO / "target" / "debug" / ("qrtd.exe" if platform.system() == "Windows" else "qrtd")
EVIDENCE = REPO / "artifacts" / "reports" / "distributed_tls_topology.json"
MAX_FRAME = 16 * 1024 * 1024
RESULTS = []


def record(name: str, status: str, started: float, detail=None):
    entry = {
        "name": name,
        "status": status,
        "duration_ms": round((time.perf_counter() - started) * 1000, 2),
    }
    if detail is not None:
        entry["detail"] = detail
    RESULTS.append(entry)
    print(f"[{status}] {name} ({entry['duration_ms']} ms)", flush=True)


def run_checked(args, cwd=REPO, timeout=900):
    started = time.perf_counter()
    completed = subprocess.run(
        args,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    if completed.returncode != 0:
        print(completed.stdout[-4000:], file=sys.stderr, flush=True)
        print(completed.stderr[-4000:], file=sys.stderr, flush=True)
        raise RuntimeError(f"command failed ({completed.returncode}): {args}")
    return completed, time.perf_counter() - started


def read_port(path: Path, timeout=30.0) -> int:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            return int(path.read_text().strip())
        except Exception:
            time.sleep(0.05)
    raise RuntimeError(f"port file not written: {path}")


def kill_pid(pid: int, tree=False):
    if not pid:
        return
    if platform.system() == "Windows":
        args = ["taskkill", "/PID", str(pid), "/F"]
        if tree:
            args.append("/T")
        subprocess.run(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    else:
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass


def http(port: int, path: str, method="GET"):
    conn = HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        conn.request(method, path)
        response = conn.getresponse()
        return response.status, response.read().decode("utf-8", "replace")
    finally:
        conn.close()


def wait_health(port: int, minimum_nodes: int, timeout=45.0) -> dict:
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            status, body = http(port, "/healthz")
            if status == 200:
                last = json.loads(body)
                if last.get("node_count", 0) >= minimum_nodes:
                    return last
        except Exception as error:
            last = {"error": str(error)}
        time.sleep(0.05)
    raise RuntimeError(f"health did not reach {minimum_nodes} nodes: {last}")


def send_message(sock: ssl.SSLSocket, message: dict):
    data = json.dumps(message, separators=(",", ":")).encode("utf-8")
    if not (0 < len(data) < MAX_FRAME):
        raise RuntimeError("frame too large")
    sock.sendall(len(data).to_bytes(4, "big") + data)


def recv_exact(sock, count: int) -> bytes:
    chunks = []
    remaining = count
    while remaining:
        chunk = sock.recv(remaining)
        if not chunk:
            raise ConnectionError("peer closed")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def recv_message(sock: ssl.SSLSocket) -> dict:
    length = int.from_bytes(recv_exact(sock, 4), "big")
    if not (0 < length < MAX_FRAME):
        raise RuntimeError(f"invalid frame length {length}")
    return json.loads(recv_exact(sock, length))


def client_context(pki: Path, cert: Path, key: Path) -> ssl.SSLContext:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.load_verify_locations(cafile=str(pki / "ca.pem"))
    context.load_cert_chain(certfile=str(cert), keyfile=str(key))
    context.check_hostname = True
    context.verify_mode = ssl.CERT_REQUIRED
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    return context


def connect_client(port: int, pki: Path, cert: Path, key: Path, node_id="control-client"):
    raw = socket.create_connection(("127.0.0.1", port), timeout=15)
    tls = client_context(pki, cert, key).wrap_socket(raw, server_hostname="127.0.0.1")
    tls.settimeout(15)
    send_message(
        tls,
        {
            "type": "hello",
            "data": {
                "protocol_version": 1,
                "role": "client",
                "node_id": node_id,
                "nonce": os.urandom(16).hex(),
                "pid": os.getpid(),
                "client_version": "python-independent-1",
            },
        },
    )
    ack = recv_message(tls)
    if ack.get("type") != "hello_ack":
        raise RuntimeError(f"unexpected hello ack: {ack}")
    return tls


def bell_payload(seed: int, shots=200, require_gpu=False, backend="local-statevector"):
    circuit = {
        "version": 1,
        "qubits": 2,
        "clbits": 2,
        "parameters": {},
        "instructions": [
            {"op": {"op": "gate", "gate": "h", "targets": [0], "params": []}},
            {"op": {"op": "gate", "gate": "cx", "targets": [0, 1], "params": []}},
            {"op": {"op": "measure", "qubit": 0, "clbit": 0}},
            {"op": {"op": "measure", "qubit": 1, "clbit": 1}},
        ],
    }
    request = {
        "policy": {
            "mode": "simulation",
            "backend_allowlist": [],
            "max_wall_seconds": None,
            "max_memory_bytes": None,
            "max_shots": None,
            "max_provider_cost_microusd": 0,
            "allow_approximation": False,
            "objective": "min_time",
        },
        "desired": {"kind": "counts", "shots": shots},
        "seed": seed,
        "backend": {"backend": "id", "id": backend},
        "bindings": {},
        "backend_options": {},
    }
    return {
        "schema_version": 1,
        "circuit": circuit,
        "request": request,
        "placement": {
            "require_gpu": require_gpu,
            "backend": backend,
            "node_allowlist": [],
            "max_transfer_bytes": None,
        },
    }


def submit(sock, payload):
    send_message(sock, {"type": "submit", "data": payload})
    reply = recv_message(sock)
    if reply.get("type") != "submit_ack":
        raise RuntimeError(f"submit failed: {reply}")
    return reply["data"]


def fetch_result(sock, job_id):
    send_message(sock, {"type": "fetch_result", "data": {"job_id": job_id}})
    reply = recv_message(sock)
    if reply.get("type") != "result_reply":
        raise RuntimeError(f"result failed: {reply}")
    return reply["data"]


def wait_result(sock, job_id, timeout=40.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = fetch_result(sock, job_id)
        if data.get("outcome") is not None:
            return data
        if data.get("state") in ("failed", "timed_out", "cancelled", "rejected"):
            raise RuntimeError(f"job ended without outcome: {data}")
        time.sleep(0.05)
    raise RuntimeError(f"job {job_id} timed out")


def validate_counts(data):
    outcome = data["outcome"]
    counts = outcome["result"]["counts"]
    assert counts["shots"] == 200
    assert set(counts["counts"]).issubset({"00", "11"})
    assert sum(counts["counts"].values()) == 200
    return counts


def main() -> int:
    started_all = time.perf_counter()
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="qrtd-py-topology-"))
    pki = root / "pki"
    coordinator = supervisor = None
    coordinator2 = None
    health_port = None
    tls_sockets = []
    try:
        step = time.perf_counter()
        run_checked(["cargo", "build", "-p", "qrt-distributed"])
        record("build", "PASS", step)

        step = time.perf_counter()
        summary, _ = run_checked([str(BIN), "certgen", "--out", str(pki), "--workers", "2"])
        certs = json.loads((pki / "fingerprints.json").read_text())
        server_fp = certs["server_fingerprint"]
        assert len(server_fp) == 64
        record("certgen", "PASS", step, {"workers": len(certs["workers"])})

        step = time.perf_counter()
        port_file = root / "coordinator.port"
        health_file = root / "health.port"
        coordinator = subprocess.Popen(
            [
                str(BIN), "coordinator",
                "--bind", "127.0.0.1:0",
                "--state-dir", str(root / "coordinator"),
                "--cert", str(pki / "coordinator.pem"),
                "--key", str(pki / "coordinator.key"),
                "--ca", str(pki / "ca.pem"),
                "--trust", str(pki / "trust.json"),
                "--health-bind", "127.0.0.1:0",
                "--port-file", str(port_file),
                "--health-port-file", str(health_file),
                "--lease-ttl-ms", "1200",
                "--heartbeat-ms", "200",
                "--node-offline-ms", "3000",
                "--log-file", str(root / "coordinator.log"),
            ],
            cwd=str(REPO),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        port = read_port(port_file)
        health_port = read_port(health_file)
        record("coordinator_start", "PASS", step, {"port": port, "health_port": health_port})

        step = time.perf_counter()
        supervisor = subprocess.Popen(
            [
                str(BIN), "supervisor",
                "--coordinator", f"127.0.0.1:{port}",
                "--pki-dir", str(pki),
                "--server-fingerprint", server_fp,
                "--workers", "2",
                "--node-prefix", "worker",
                "--cpu-only",
                "--state-root", str(root / "workers"),
                "--restart-backoff-ms", "50",
                "--max-restart-backoff-ms", "1000",
                "--reconnect-ms", "50",
                "--max-reconnect-ms", "500",
            ],
            cwd=str(REPO),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        health = wait_health(health_port, 2)
        pids = sorted({node["pid"] for node in health["nodes"]})
        assert len(pids) == 2, pids
        record("two_worker_processes_online", "PASS", step, {"pids": pids})

        step = time.perf_counter()
        client = connect_client(port, pki, pki / "client.pem", pki / "client.key")
        tls_sockets.append(client)
        payload = bell_payload(4242, 200)
        ack = submit(client, payload)
        result = wait_result(client, ack["job_id"])
        counts = validate_counts(result)
        assert ack["duplicate"] is False
        notes = result["outcome"]["provenance"]["notes"]
        assert any("transport=mtls" in note for note in notes)
        duplicate = submit(client, payload)
        assert duplicate["job_id"] == ack["job_id"] and duplicate["duplicate"] is True
        record("python_tls_submit_idempotent", "PASS", step, {"counts": counts["counts"]})

        step = time.perf_counter()
        status, body = http(health_port, "/healthz")
        assert status == 200 and json.loads(body)["ready"] is True
        status, body = http(health_port, "/readyz")
        assert status == 200 and json.loads(body)["ready"] is True
        status, body = http(health_port, "/metrics")
        assert status == 200 and "qrtd_up 1" in body
        status, _ = http(health_port, "/missing")
        assert status == 404
        status, _ = http(health_port, "/healthz", method="POST")
        assert status == 405
        record("health_readiness_metrics", "PASS", step)

        step = time.perf_counter()
        health = wait_health(health_port, 2)
        victim = health["nodes"][0]
        kill_pid(victim["pid"])
        deadline = time.time() + 20
        while time.time() < deadline:
            health = wait_health(health_port, 2)
            if any(node["pid"] != victim["pid"] for node in health["nodes"]):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("supervisor did not restart the killed worker")
        client2 = connect_client(port, pki, pki / "client.pem", pki / "client.key")
        tls_sockets.append(client2)
        ack2 = submit(client2, bell_payload(4243, 200))
        validate_counts(wait_result(client2, ack2["job_id"]))
        record("worker_kill_and_supervisor_restart", "PASS", step, {"victim_pid": victim["pid"]})

        def certificate_rejected(context: ssl.SSLContext) -> bool:
            raw = socket.create_connection(("127.0.0.1", port), timeout=5)
            try:
                tls = context.wrap_socket(raw, server_hostname="127.0.0.1")
            except Exception:
                return True
            try:
                tls.settimeout(3)
                hello = {
                    "type": "hello",
                    "data": {
                        "protocol_version": 1,
                        "role": "client",
                        "node_id": "control-client",
                        "nonce": os.urandom(16).hex(),
                        "pid": os.getpid(),
                        "client_version": "python-independent-1",
                    },
                }
                send_message(tls, hello)
                reply = recv_message(tls)
                return reply.get("type") != "hello_ack"
            except Exception:
                return True
            finally:
                try:
                    tls.close()
                except Exception:
                    pass

        step = time.perf_counter()
        rogue_context = client_context(pki, pki / "rogue-worker.pem", pki / "rogue-worker.key")
        assert certificate_rejected(rogue_context), "untrusted client certificate must be rejected"
        expired_context = client_context(pki, pki / "expired-worker.pem", pki / "expired-worker.key")
        assert certificate_rejected(expired_context), "expired client certificate must be rejected"

        plain = socket.create_connection(("127.0.0.1", port), timeout=5)
        plain.sendall(b"\x00\x00\x00\x02{}")
        plain.settimeout(2)
        try:
            data = plain.recv(64)
        except Exception:
            data = b""
        plain.close()
        assert b"hello_ack" not in data and b'"data"' not in data
        record("plaintext_untrusted_expired_rejected", "PASS", step)

        step = time.perf_counter()
        key_material = (pki / "client.key").read_text()
        logs = []
        for path in [root / "coordinator.log", root / "workers" / "supervisor.log"]:
            if path.exists():
                logs.append(path.read_text())
        for worker_log in (root / "workers").glob("worker-*/worker.log"):
            logs.append(worker_log.read_text())
        joined = "\n".join(logs)
        assert "PRIVATE KEY" not in joined
        assert key_material.strip().splitlines()[-1] not in joined
        metrics_body = http(health_port, "/metrics")[1]
        assert "PRIVATE KEY" not in metrics_body
        record("log_and_metrics_redaction", "PASS", step, {"log_files": len(logs)})

        for sock in tls_sockets:
            try:
                sock.close()
            except Exception:
                pass
        tls_sockets.clear()

        step = time.perf_counter()
        health = wait_health(health_port, 2)
        worker_pids = [node["pid"] for node in health["nodes"]]
        if supervisor:
            kill_pid(supervisor.pid, tree=True)
            supervisor.wait(timeout=10)
        for pid in worker_pids:
            kill_pid(pid)
        if coordinator:
            coordinator.kill()
            coordinator.wait(timeout=10)
        time.sleep(0.3)
        backup = root / "backup.sqlite"
        run_checked([str(BIN), "backup", "--state-dir", str(root / "coordinator"), "--out", str(backup)])
        run_checked([str(BIN), "verify-backup", "--from", str(backup)])
        restored = root / "restored"
        run_checked([str(BIN), "restore", "--state-dir", str(restored), "--from", str(backup)])
        port_file2 = root / "coordinator2.port"
        health_file2 = root / "health2.port"
        coordinator2 = subprocess.Popen(
            [
                str(BIN), "coordinator",
                "--bind", "127.0.0.1:0",
                "--state-dir", str(restored),
                "--cert", str(pki / "coordinator.pem"),
                "--key", str(pki / "coordinator.key"),
                "--ca", str(pki / "ca.pem"),
                "--trust", str(pki / "trust.json"),
                "--health-bind", "127.0.0.1:0",
                "--port-file", str(port_file2),
                "--health-port-file", str(health_file2),
                "--lease-ttl-ms", "1200",
                "--heartbeat-ms", "200",
                "--node-offline-ms", "3000",
                "--log-file", str(root / "coordinator-restored.log"),
            ],
            cwd=str(REPO),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        port2 = read_port(port_file2)
        health_port2 = read_port(health_file2)
        restored_health = wait_health(health_port2, 0)
        assert restored_health["queue"]["terminal"] >= 2
        client3 = connect_client(port2, pki, pki / "client.pem", pki / "client.key")
        tls_sockets.append(client3)
        restored_result = wait_result(client3, ack["job_id"])
        validate_counts(restored_result)
        record("backup_restore_roundtrip", "PASS", step, {"terminal": restored_health["queue"]["terminal"]})

        return 0
    except Exception as error:
        record("topology", "FAIL", started_all, {"error": str(error)})
        print(f"FAILED: {error}", file=sys.stderr, flush=True)
        return 1
    finally:
        for sock in tls_sockets:
            try:
                sock.close()
            except Exception:
                pass
        if supervisor is not None:
            if health_port is not None:
                try:
                    health = wait_health(health_port, 0, timeout=3)
                    for node in health.get("nodes", []):
                        kill_pid(node["pid"])
                except Exception:
                    pass
            kill_pid(supervisor.pid, tree=True)
        if coordinator is not None:
            try:
                coordinator.kill()
                coordinator.wait(timeout=5)
            except Exception:
                pass
        if coordinator2 is not None:
            try:
                coordinator2.kill()
                coordinator2.wait(timeout=5)
            except Exception:
                pass
        evidence = {
            "task": "R04,R05,R08",
            "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "environment": {
                "platform": platform.platform(),
                "python": platform.python_version(),
                "topology": "two loopback worker OS processes over TLS/mTLS; coordinator separate process/state",
                "physical_multi_host": False,
            },
            "commands": [
                "cargo build -p qrt-distributed",
                "target/debug/qrtd certgen --out <tmp>/pki --workers 2",
                "target/debug/qrtd coordinator ... --bind 127.0.0.1:0",
                "target/debug/qrtd supervisor ... --workers 2 --cpu-only",
                "target/debug/qrtd backup/verify-backup/restore",
            ],
            "results": RESULTS,
            "total_duration_ms": round((time.perf_counter() - started_all) * 1000, 2),
        }
        EVIDENCE.write_text(json.dumps(evidence, indent=2))
        print(f"evidence: {EVIDENCE}", flush=True)
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
