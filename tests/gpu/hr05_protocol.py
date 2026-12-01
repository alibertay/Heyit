#!/usr/bin/env python3
"""HR05 framed-IPC protocol and real-GPU semantics tests.

Covers: readiness/info, sequential different circuits, duplicate request ids,
malformed frames, oversized frames, parent-observed deadlines, idle timeout,
deterministic shutdown, state isolation and same PID/context reuse.
"""
from __future__ import annotations

import json
import os
import time
from pathlib import Path

from gpu_ipc import FrameWorker, IpcError

ROOT = Path(__file__).resolve().parents[2]
RAW_DIR = ROOT / "artifacts" / "runs" / "hr05_persistent_gpu"
REPORT = ROOT / "artifacts" / "reports" / "hr05_persistent_gpu.json"


def bell(qubits: int = 2) -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
        "h q[0];",
    ]
    for qubit in range(1, qubits):
        lines.append(f"cx q[{qubit - 1}], q[{qubit}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def layered(qubits: int, depth: int) -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
    ]
    for layer in range(depth):
        for qubit in range(qubits):
            lines.append(f"h q[{qubit}];")
            lines.append(f"rz(0.{(layer + 3) % 9}{qubit % 9}) q[{qubit}];")
        for qubit in range(qubits - 1):
            lines.append(f"cx q[{qubit}], q[{qubit + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def main() -> int:
    checks = []
    failures = []
    raw = {"checks": checks, "failures": failures}
    worker = FrameWorker(idle_timeout=60)
    try:
        info = worker.request("info")
        if not info.get("ok"):
            failures.append({"id": "info", "response": info})
        metadata = info.get("metadata", {})
        checks.append({
            "id": "readiness-info",
            "ok": bool(metadata.get("device")),
            "device": metadata.get("device"),
            "pid": metadata.get("pid"),
            "context_id": metadata.get("context_id"),
            "cupy_version": metadata.get("cupy_version"),
        })
        pid = metadata.get("pid")
        context_id = metadata.get("context_id")

        first = worker.request(
            "run", mode="counts", qasm=bell(2), shots=256, seed=7
        )
        second = worker.request(
            "run", mode="counts", qasm=layered(8, 3), shots=256, seed=7
        )
        third = worker.request(
            "run", mode="counts", qasm=bell(2), shots=256, seed=7
        )
        first_counts = first["result"]["counts"]
        third_counts = third["result"]["counts"]
        second_counts = second["result"]["counts"]
        same_pid = all(
            response["result"]["metadata"]["pid"] == pid for response in (first, second, third)
        )
        same_context = all(
            response["result"]["metadata"]["context_id"] == context_id
            for response in (first, second, third)
        )
        checks.append({
            "id": "sequential-different-circuits",
            "ok": bool(first_counts)
            and bool(second_counts)
            and first_counts == third_counts
            and second_counts != first_counts
            and sum(first_counts.values()) == 256
            and same_pid
            and same_context,
            "same_pid": same_pid,
            "same_context": same_context,
            "first_total": sum(first_counts.values()),
            "repeat_equal": first_counts == third_counts,
            "different_circuit_differs": second_counts != first_counts,
        })

        duplicate_id = "duplicate-id-fixed"
        worker.send({
            "protocol": 1,
            "id": duplicate_id,
            "op": "run",
            "mode": "counts",
            "qasm": bell(2),
            "shots": 16,
            "seed": 1,
        })
        duplicate_first = worker.recv()
        worker.send({
            "protocol": 1,
            "id": duplicate_id,
            "op": "run",
            "mode": "counts",
            "qasm": bell(2),
            "shots": 16,
            "seed": 1,
        })
        duplicate_second = worker.recv()
        checks.append({
            "id": "duplicate-request-id",
            "ok": duplicate_first.get("ok") is True
            and duplicate_second.get("ok") is False
            and duplicate_second.get("error", {}).get("kind") == "duplicate_request_id",
            "second_error": duplicate_second.get("error"),
        })

        worker.send_raw(b"{not-json")
        malformed = worker.recv()
        pong = worker.request("ping")
        checks.append({
            "id": "malformed-frame-recovers",
            "ok": malformed.get("ok") is False
            and malformed.get("error", {}).get("kind") == "invalid_input"
            and pong.get("ok") is True,
            "error": malformed.get("error"),
        })

        deadline = worker.request(
            "run",
            mode="counts",
            qasm=bell(2),
            shots=8,
            seed=1,
            deadline_unix_ms=int(time.time() * 1000) - 1000,
        )
        checks.append({
            "id": "deadline-refusal",
            "ok": deadline.get("ok") is False
            and deadline.get("error", {}).get("kind") == "timeout",
            "error": deadline.get("error"),
        })

        shooter = FrameWorker(idle_timeout=60)
        shooter.send_header(64 * 1024 * 1024 + 1)
        oversized = None
        try:
            oversized = shooter.recv(timeout=10)
        except IpcError as error:
            oversized = {"transport_error": str(error)}
        code = shooter.wait(10)
        shooter.close()
        checks.append({
            "id": "oversized-frame-rejected",
            "ok": (isinstance(oversized, dict) and oversized.get("ok") is False)
            or "error" in str(oversized),
            "response": oversized,
            "exit_code": code,
        })

        truncated = FrameWorker(idle_timeout=60)
        truncated.process.stdin.write(b"\x00\x00\x00\x10short")
        truncated.process.stdin.flush()
        truncated.process.stdin.close()
        code = truncated.wait(10)
        truncated.close()
        checks.append({
            "id": "truncated-frame-exits",
            "ok": code not in (None, 0),
            "exit_code": code,
        })

        idle = FrameWorker(idle_timeout=1)
        idle.request("info")
        exit_code = idle.wait(10)
        idle.close()
        checks.append({
            "id": "idle-timeout-exit",
            "ok": exit_code == 0,
            "exit_code": exit_code,
        })

        shutdown_request = worker.request("shutdown")
        shutdown_exit = worker.wait(15)
        checks.append({
            "id": "deterministic-shutdown",
            "ok": shutdown_request.get("ok") is True and shutdown_exit == 0,
            "response": shutdown_request.get("shutdown"),
            "exit_code": shutdown_exit,
        })
    except Exception as error:  # noqa: BLE001
        failures.append({"id": "protocol-exception", "error": f"{type(error).__name__}: {error}"})
        import traceback

        failures[-1]["traceback"] = traceback.format_exc()
    finally:
        worker.close()

    report = {
        "schema": "qrt-hr05-protocol/1",
        "ok": not failures and all(check.get("ok") for check in checks),
        "checks": checks,
        "failures": failures,
    }
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    (RAW_DIR / "protocol_raw.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    REPORT.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
