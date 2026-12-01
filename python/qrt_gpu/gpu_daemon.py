#!/usr/bin/env python3
"""Persistent framed-IPC CUDA state-vector worker.

Wire format: a 4-byte big-endian unsigned payload length followed by one UTF-8
JSON document. Every request carries ``protocol``, ``id`` and ``op``. The daemon
owns exactly one CUDA context for its lifetime and allocates a fresh device
state vector per job; no amplitudes, RNG state or logical results persist
between independent requests.

Bounded resources:
- frames larger than ``MAX_FRAME_BYTES`` are rejected before decoding;
- QASM, shot and qubit counts are bounded by ``gpu_engine``;
- at most one job executes at a time, so the parent queue is the concurrency
  boundary; a request deadline is checked between gates and before sampling;
- duplicate request ids within the session are rejected instead of re-executed.

Shutdown is deterministic: an explicit ``shutdown`` frame or EOF exits 0. An
optional idle timeout exits 0 after the configured quiet period.
"""
from __future__ import annotations

import argparse
import json
import os
import queue
import sys
import threading
import time

from gpu_engine import (
    MAX_FRAME_BYTES,
    PROTOCOL_VERSION,
    GpuError,
    device_snapshot,
    encode_frame,
    error_document,
    run,
)

SEEN_ID_LIMIT = 2048


def _read_exact(fd: int, length: int) -> bytes:
    chunks = []
    remaining = length
    while remaining > 0:
        chunk = os.read(fd, remaining)
        if not chunk:
            raise EOFError("unexpected end of frame")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _reader(fd: int, frames: queue.Queue, max_frame_bytes: int) -> None:
    while True:
        try:
            header = _read_exact(fd, 4)
        except EOFError:
            frames.put(("eof", None))
            return
        except Exception as error:  # noqa: BLE001
            frames.put(("error", f"header read failed: {error}"))
            return
        length = int.from_bytes(header, "big")
        if length == 0:
            frames.put(("malformed", "empty frame"))
            continue
        if length > max_frame_bytes:
            frames.put(("fatal", f"frame length {length} exceeds {max_frame_bytes} bytes"))
            return
        try:
            payload = _read_exact(fd, length)
        except EOFError:
            frames.put(("fatal", "truncated frame payload"))
            return
        except Exception as error:  # noqa: BLE001
            frames.put(("fatal", f"payload read failed: {error}"))
            return
        try:
            document = json.loads(payload.decode("utf-8"))
        except Exception as error:  # noqa: BLE001
            frames.put(("malformed", f"invalid JSON frame: {error}"))
            continue
        frames.put(("frame", document))


def _write(stream, document: dict) -> None:
    stream.write(encode_frame(document, MAX_FRAME_BYTES))
    stream.flush()


def _validate_envelope(document: object) -> tuple[str, str]:
    if not isinstance(document, dict):
        raise GpuError("invalid_input", "request frame must be a JSON object")
    protocol = document.get("protocol")
    if protocol != PROTOCOL_VERSION:
        raise GpuError(
            "unsupported",
            f"unsupported IPC protocol {protocol!r}; expected {PROTOCOL_VERSION}",
        )
    request_id = document.get("id")
    if not isinstance(request_id, str) or not request_id or len(request_id) > 128:
        raise GpuError("invalid_input", "request id must be a non-empty string of at most 128 chars")
    op = document.get("op")
    if not isinstance(op, str) or not op:
        raise GpuError("invalid_input", "request op must be a non-empty string")
    return request_id, op


def serve(stdin_fd: int, stdout, idle_timeout_seconds: float, max_frame_bytes: int) -> int:
    frames: queue.Queue = queue.Queue()
    reader = threading.Thread(
        target=_reader, args=(stdin_fd, frames, max_frame_bytes), name="qrt-gpu-reader", daemon=True
    )
    reader.start()
    seen: dict[str, None] = {}
    last_activity = time.monotonic()
    initialized = False
    while True:
        timeout = None
        if idle_timeout_seconds > 0:
            timeout = max(0.0, idle_timeout_seconds - (time.monotonic() - last_activity))
        try:
            kind, value = frames.get(timeout=timeout)
        except queue.Empty:
            return 0
        last_activity = time.monotonic()
        if kind == "eof":
            return 0
        if kind == "fatal":
            try:
                _write(stdout, error_document(GpuError("invalid_input", value)))
            except Exception:  # noqa: BLE001
                pass
            return 1
        if kind == "error":
            try:
                _write(stdout, error_document(GpuError("io", value)))
            except Exception:  # noqa: BLE001
                pass
            return 1
        if kind == "malformed":
            _write(stdout, error_document(GpuError("invalid_input", value)))
            continue
        document = value
        request_id = None
        try:
            request_id, op = _validate_envelope(document)
            if request_id in seen:
                raise GpuError("duplicate_request_id", f"request id {request_id!r} was already used")
            seen[request_id] = None
            if len(seen) > SEEN_ID_LIMIT:
                seen.pop(next(iter(seen)))
            if op == "ping":
                response = {
                    "protocol": PROTOCOL_VERSION,
                    "id": request_id,
                    "ok": True,
                    "ready": True,
                    "cuda_initialized": initialized,
                    "pid": __import__("os").getpid(),
                }
            elif op == "info":
                info = device_snapshot()
                initialized = True
                response = {
                    "protocol": PROTOCOL_VERSION,
                    "id": request_id,
                    "ok": True,
                    "metadata": info,
                }
            elif op == "run":
                deadline = document.get("deadline_unix_ms")
                if deadline is not None:
                    try:
                        deadline = int(deadline)
                    except (TypeError, ValueError) as error:
                        raise GpuError("invalid_input", f"deadline_unix_ms is invalid: {error}") from error
                    if int(time.time() * 1000) > deadline:
                        raise GpuError("timeout", "request deadline expired before dispatch")
                result = run(document)
                initialized = True
                response = {
                    "protocol": PROTOCOL_VERSION,
                    "id": request_id,
                    "ok": True,
                    "pid": __import__("os").getpid(),
                    "result": result,
                }
            elif op == "shutdown":
                _write(
                    stdout,
                    {
                        "protocol": PROTOCOL_VERSION,
                        "id": request_id,
                        "ok": True,
                        "shutdown": True,
                    },
                )
                return 0
            else:
                raise GpuError("unsupported", f"unknown IPC op {op!r}")
        except Exception as error:  # noqa: BLE001
            try:
                _write(stdout, error_document(error, request_id))
            except Exception:  # noqa: BLE001
                return 1
            continue
        try:
            _write(stdout, response)
        except Exception:  # noqa: BLE001
            return 1


def main() -> int:
    parser = argparse.ArgumentParser(description="QRT persistent GPU worker")
    parser.add_argument("--idle-timeout", type=float, default=0.0, help="seconds; 0 disables")
    parser.add_argument("--max-frame-bytes", type=int, default=MAX_FRAME_BYTES)
    parser.add_argument("--device", type=int, default=0)
    args = parser.parse_args()
    if args.max_frame_bytes < 1024 or args.max_frame_bytes > MAX_FRAME_BYTES:
        print("max-frame-bytes outside supported range", file=sys.stderr)
        return 2
    try:
        # Select the explicit device before serving. Context creation itself is
        # performed on the first info/run request so ping remains lightweight.
        import cupy as cp

        cp.cuda.Device(args.device).use()
    except Exception as error:  # noqa: BLE001
        print(json.dumps(error_document(error)), file=sys.stderr)
        return 3
    return serve(
        sys.stdin.buffer.fileno(), sys.stdout.buffer, args.idle_timeout, args.max_frame_bytes
    )


if __name__ == "__main__":
    raise SystemExit(main())
