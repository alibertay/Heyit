#!/usr/bin/env python3
"""Small framed-IPC client used by GPU evidence scripts and protocol tests."""
from __future__ import annotations

import json
import os
import queue
import struct
import subprocess
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
DAEMON = ROOT / "python" / "qrt_gpu" / "gpu_daemon.py"
MAX_FRAME_BYTES = 64 * 1024 * 1024


class IpcError(RuntimeError):
    pass


class FrameWorker:
    def __init__(self, script: Path | None = None, idle_timeout: float = 0.0):
        script = script or DAEMON
        self.process = subprocess.Popen(
            [str(TOOLS), str(script), "--idle-timeout", str(idle_timeout)],
            cwd=str(ROOT),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self._frames: queue.Queue = queue.Queue()
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()
        self._counter = 0

    def _read_loop(self) -> None:
        stream = self.process.stdout
        while True:
            header = stream.read(4)
            if len(header) < 4:
                self._frames.put(("eof", None))
                return
            length = struct.unpack(">I", header)[0]
            if length > MAX_FRAME_BYTES:
                self._frames.put(("error", f"oversized frame {length}"))
                return
            payload = stream.read(length)
            if len(payload) < length:
                self._frames.put(("error", "truncated frame"))
                return
            try:
                self._frames.put(("frame", json.loads(payload)))
            except json.JSONDecodeError as error:
                self._frames.put(("error", f"invalid JSON: {error}"))
                return

    def send(self, document: dict) -> None:
        payload = json.dumps(document, separators=(",", ":")).encode()
        self.process.stdin.write(struct.pack(">I", len(payload)) + payload)
        self.process.stdin.flush()

    def send_raw(self, payload: bytes) -> None:
        self.process.stdin.write(struct.pack(">I", len(payload)) + payload)
        self.process.stdin.flush()

    def send_header(self, length: int) -> None:
        self.process.stdin.write(struct.pack(">I", length))
        self.process.stdin.flush()

    def recv(self, timeout: float = 30.0):
        try:
            kind, value = self._frames.get(timeout=timeout)
        except queue.Empty as error:
            raise IpcError("timed out waiting for a worker frame") from error
        if kind == "eof":
            raise IpcError("worker closed stdout")
        if kind == "error":
            raise IpcError(value)
        return value

    def request(self, op: str, timeout: float = 60.0, **fields):
        self._counter += 1
        request_id = f"ipc-{os.getpid()}-{self._counter}"
        self.send({"protocol": 1, "id": request_id, "op": op, **fields})
        response = self.recv(timeout=timeout)
        if response.get("id") != request_id:
            raise IpcError(f"response id mismatch: {response.get('id')!r} != {request_id!r}")
        if response.get("protocol") != 1:
            raise IpcError("response protocol mismatch")
        return response

    def close(self) -> None:
        try:
            if self.process.poll() is None:
                self.process.kill()
        except Exception:  # noqa: BLE001
            pass
        try:
            self.process.wait(timeout=10)
        except Exception:  # noqa: BLE001
            pass

    def wait(self, timeout: float) -> int | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            code = self.process.poll()
            if code is not None:
                return code
            time.sleep(0.02)
        return self.process.poll()
