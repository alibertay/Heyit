#!/usr/bin/env python3
"""CUDA-Q bridge entry point.

On Linux this runs the pinned CUDA-Q interpreter directly. On Windows it
forwards the bounded JSON request to an explicitly configured WSL2 Python
environment. The bridge is opt-in: without QRT_CUDAQ_PYTHON (Linux/direct) or
QRT_CUDAQ_WSL_DISTRO + QRT_CUDAQ_WSL_PYTHON (Windows/WSL2) it fails closed with
a typed error. No network, credentials or arbitrary code execution is used.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LINUX_WORKER = Path(__file__).with_name("cudaq_linux.py")


class BridgeError(RuntimeError):
    pass


def fail(message: str) -> int:
    print(json.dumps({"ok": False, "error": message}))
    return 1


def wsl_path(path: Path) -> str:
    resolved = path.resolve()
    drive = resolved.drive
    if not drive:
        raise BridgeError("cannot map a path without a drive to WSL")
    parts = resolved.parts[1:]
    return "/mnt/" + drive.rstrip(":").lower() + "/" + "/".join(parts)


def linux_command() -> list[str]:
    if os.name == "nt":
        distro = os.environ.get("QRT_CUDAQ_WSL_DISTRO", "").strip()
        python = os.environ.get("QRT_CUDAQ_WSL_PYTHON", "").strip()
        if not distro or not python:
            raise BridgeError(
                "CUDA-Q bridge is not configured; set QRT_CUDAQ_WSL_DISTRO and "
                "QRT_CUDAQ_WSL_PYTHON after installing cudaq in an isolated WSL2 venv"
            )
        if not python.startswith("/"):
            raise BridgeError("QRT_CUDAQ_WSL_PYTHON must be an absolute Linux path")
        if not LINUX_WORKER.exists():
            raise BridgeError("CUDA-Q Linux worker script is missing")
        return ["wsl.exe", "-d", distro, "--", python, wsl_path(LINUX_WORKER)]
    python = os.environ.get("QRT_CUDAQ_PYTHON", "").strip()
    if not python:
        python = sys.executable
    return [python, str(LINUX_WORKER)]


def main() -> int:
    payload = sys.stdin.read()
    try:
        document = json.loads(payload)
        if not isinstance(document, dict):
            raise BridgeError("request must be a JSON object")
        if document.get("mode") not in {"cudaq_status", "cudaq_counts"}:
            raise BridgeError("unsupported CUDA-Q mode")
    except (ValueError, BridgeError) as error:
        return fail(f"CUDA-Q bridge input error: {error}")
    try:
        command = linux_command()
    except BridgeError as error:
        return fail(str(error))
    timeout = float(os.environ.get("QRT_CUDAQ_TIMEOUT_SECONDS", "600"))
    try:
        completed = subprocess.run(
            command,
            input=payload,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return fail(f"CUDA-Q bridge failed to start or timed out: {error}")
    stdout = completed.stdout.strip()
    document = None
    if stdout:
        try:
            document = json.loads(stdout.splitlines()[-1])
        except ValueError:
            document = None
    if document is None:
        detail = (completed.stderr or completed.stdout or "no output").strip()[-1200:]
        return fail(f"CUDA-Q worker returned malformed output (exit {completed.returncode}): {detail}")
    print(json.dumps(document))
    return 0 if document.get("ok") is True else 1


if __name__ == "__main__":
    raise SystemExit(main())
