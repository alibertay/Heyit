#!/usr/bin/env python3
"""Deterministic fake daemon for GPU IPC fault-injection tests.

It implements only the framed envelope and returns counts without touching
CUDA. ``FAKE_GPU_MODE`` selects a fault:
- ``duplicate``: send every run response twice
- ``exit``: exit after the readiness ``info`` response
- ``exit_once``: exit after info once, controlled by ``FAKE_GPU_MARKER``
- ``malformed``: send a non-JSON payload for a run request
- ``wrong_id``: respond with an unexpected request id
"""
from __future__ import annotations

import argparse
import json
import os
import struct
import sys


def read_exact(length: int) -> bytes:
    data = b""
    while len(data) < length:
        chunk = sys.stdin.buffer.read(length - len(data))
        if not chunk:
            raise EOFError
        data += chunk
    return data


def read_frame():
    header = read_exact(4)
    length = struct.unpack(">I", header)[0]
    return json.loads(read_exact(length))


def write_frame(document) -> None:
    payload = json.dumps(document).encode()
    sys.stdout.buffer.write(struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()


def write_raw(payload: bytes) -> None:
    sys.stdout.buffer.write(struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()


def metadata() -> dict:
    return {
        "device_index": 0,
        "device": "QRT Fake CUDA Device",
        "compute_capability": "0.0",
        "total_memory_bytes": 8 * 1024**3,
        "free_memory_bytes": 8 * 1024**3,
        "driver_version": 0,
        "runtime_version": 0,
        "cupy_version": "fake",
        "pid": os.getpid(),
        "context_id": f"{os.getpid()}:fake:context",
        "context_init_count": 1,
        "context_init_seconds": 0.0,
        "probe_unix_ms": 0,
        "timings": {},
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--idle-timeout", type=float, default=0)
    parser.parse_args()
    mode = os.environ.get("FAKE_GPU_MODE", "normal")
    marker = os.environ.get("FAKE_GPU_MARKER")
    first_spawn = True
    if mode == "exit_once" and marker and os.path.exists(marker):
        first_spawn = False
    while True:
        try:
            request = read_frame()
        except EOFError:
            return 0
        request_id = request.get("id")
        op = request.get("op")
        if op == "info":
            write_frame({"protocol": 1, "id": request_id, "ok": True, "metadata": metadata()})
            if mode == "exit" or (mode == "exit_once" and first_spawn):
                if marker:
                    with open(marker, "w", encoding="utf-8") as handle:
                        handle.write("exited")
                return 0
            continue
        if op == "shutdown":
            write_frame({"protocol": 1, "id": request_id, "ok": True, "shutdown": True})
            return 0
        if op == "ping":
            write_frame({"protocol": 1, "id": request_id, "ok": True, "ready": True})
            continue
        if mode == "exit":
            return 0
        if mode == "exit_once" and first_spawn:
            return 0
        if mode == "malformed":
            write_raw(b"{not-json")
            continue
        shots = int(request.get("shots", 1))
        response_id = request_id
        if mode == "wrong_id":
            response_id = "bogus-id"
        result = {
            "ok": True,
            "counts": {"0" * 8: shots},
            "shots": shots,
            "metadata": metadata(),
        }
        response = {"protocol": 1, "id": response_id, "ok": True, "result": result}
        write_frame(response)
        if mode == "duplicate":
            write_frame(response)


if __name__ == "__main__":
    raise SystemExit(main())
