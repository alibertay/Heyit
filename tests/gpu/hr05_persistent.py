#!/usr/bin/env python3
"""HR05 actual-GPU persistent worker acceptance suite.

Runs the framed protocol tests, the real-GPU lifecycle scenarios and injected
child faults. The injected worker is used only for malformed/duplicate/exit
paths; all PID/context/parity/cancellation/idle/shutdown evidence comes from the
real CuPy worker on the local RTX device.
"""
from __future__ import annotations

import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / (
    "hr05_worker_probe.exe" if os.name == "nt" else "hr05_worker_probe"
)
PROTOCOL = ROOT / "tests" / "gpu" / "hr05_protocol.py"
FAKE = ROOT / "tests" / "gpu" / "fake_gpu_daemon.py"
REPORT = ROOT / "artifacts" / "reports" / "hr05_persistent_gpu.json"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr05_persistent_gpu"
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def utc_now() -> str:
    from datetime import datetime, timezone

    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    value = str(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
    return value


def sanitize_value(value):
    if isinstance(value, str):
        return sanitize(value)
    if isinstance(value, list):
        return [sanitize_value(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize_value(item) for key, item in value.items()}
    return value


def run(argv: list[str], env_extra: dict | None = None, timeout: int = 900) -> dict:
    env = dict(os.environ)
    env.update(env_extra or {})
    started = time.perf_counter()
    completed = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
    )
    duration = time.perf_counter() - started
    document = None
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError:
        document = None
    return {
        "command": sanitize(" ".join(argv)),
        "exit_code": completed.returncode,
        "duration_seconds": duration,
        "document": document,
        "stdout_tail": sanitize(completed.stdout[-2000:]),
        "stderr_tail": sanitize(completed.stderr[-2000:]),
    }


def scenario(name: str, env_extra: dict | None = None) -> dict:
    result = run([str(EXE), "--scenario", name], env_extra)
    result["scenario"] = name
    if result["document"] is None:
        result["document"] = {"ok": False, "parse_error": result["stdout_tail"]}
    return result


def main() -> int:
    if not EXE.is_file():
        raise SystemExit(
            "build `cargo build --release -p qrt-engine --example hr05_worker_probe` first"
        )
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    protocol = run([str(TOOLS), str(PROTOCOL)], timeout=900)
    real = {
        "sequential": scenario("sequential"),
        "concurrent": scenario("concurrent"),
        "cancellation": scenario("cancellation"),
        "kill_restart": scenario("kill_restart"),
        "idle_restart": scenario("idle_restart", {"QRT_GPU_IDLE_SECS": "1"}),
        "shutdown": scenario("shutdown"),
    }
    marker = Path(tempfile.gettempdir()) / f"qrt_fake_gpu_{os.getpid()}.marker"
    if marker.exists():
        marker.unlink()
    fake_env = {
        "QRT_GPU_WORKER": str(FAKE),
        "FAKE_GPU_MARKER": str(marker),
    }
    faults = {
        "duplicate_response": scenario("two_runs", {**fake_env, "FAKE_GPU_MODE": "duplicate"}),
        "malformed_response": scenario("single_run", {**fake_env, "FAKE_GPU_MODE": "malformed"}),
        "wrong_response_id": scenario("single_run", {**fake_env, "FAKE_GPU_MODE": "wrong_id"}),
        "child_exit_restart": scenario("two_runs", {**fake_env, "FAKE_GPU_MODE": "exit_once"}),
    }
    if marker.exists():
        marker.unlink()

    protocol_ok = (
        protocol["document"] is not None
        and protocol["document"].get("ok") is True
        and protocol["exit_code"] == 0
    )
    real_ok = {
        name: result["document"].get("ok") is True and result["exit_code"] == 0
        for name, result in real.items()
    }
    duplicate_doc = faults["duplicate_response"]["document"]["result"]
    malformed_doc = faults["malformed_response"]["document"]["result"]
    wrong_id_doc = faults["wrong_response_id"]["document"]["result"]
    exit_doc = faults["child_exit_restart"]["document"]["result"]
    fake_ok = {
        "duplicate_response": duplicate_doc.get("first", {}).get("ok") is True
        and duplicate_doc.get("second", {}).get("ok") is False
        and duplicate_doc.get("second", {}).get("kind") == "BackendUnavailable",
        "malformed_response": malformed_doc.get("pass") is False
        and malformed_doc.get("error_kind") == "BackendUnavailable",
        "wrong_response_id": wrong_id_doc.get("pass") is False
        and wrong_id_doc.get("error_kind") == "BackendUnavailable",
        "child_exit_restart": exit_doc.get("first", {}).get("ok") is False
        and exit_doc.get("first", {}).get("kind") == "BackendUnavailable"
        and exit_doc.get("second", {}).get("ok") is True,
    }
    sequential = real["sequential"]["document"]["result"]
    concurrent = real["concurrent"]["document"]["result"]
    checks = {
        "protocol_suite": protocol_ok,
        "real_sequential_same_pid_context": real_ok["sequential"]
        and len(set(sequential.get("pids", []))) == 1
        and len(set(sequential.get("contexts", []))) == 1,
        "real_no_state_leakage": real_ok["sequential"]
        and sequential.get("same_circuit_repeat_l2", 1.0) < 1e-12
        and sequential.get("different_circuit_l2", 0.0) > 1e-6,
        "real_cpu_parity": real_ok["sequential"]
        and sequential.get("cpu_parity_l2", 1.0) <= 1e-9,
        "real_concurrent_requests": real_ok["concurrent"]
        and len(set(concurrent.get("pids", []))) == 1
        and not concurrent.get("errors"),
        "real_cancellation_reclaims_worker": real_ok["cancellation"],
        "real_child_exit_restart": real_ok["kill_restart"],
        "real_idle_timeout_restart": real_ok["idle_restart"],
        "real_clean_shutdown": real_ok["shutdown"],
        "duplicate_response_rejected": fake_ok["duplicate_response"],
        "malformed_response_rejected": fake_ok["malformed_response"],
        "wrong_response_id_rejected": fake_ok["wrong_response_id"],
        "child_exit_then_restart": fake_ok["child_exit_restart"],
    }
    report = {
        "schema": "qrt-hr05-persistent-gpu/1",
        "generated_utc": utc_now(),
        "status": "PASS" if all(checks.values()) else "FAIL",
        "checks": checks,
        "device": sequential.get("device"),
        "sequential": sequential,
        "concurrent": concurrent,
        "real_runs": {
            name: {
                "exit_code": result["exit_code"],
                "duration_seconds": result["duration_seconds"],
                "document": result["document"],
            }
            for name, result in real.items()
        },
        "fault_injection": {
            name: {
                "exit_code": result["exit_code"],
                "document": result["document"],
            }
            for name, result in faults.items()
        },
        "protocol": {
            "exit_code": protocol["exit_code"],
            "document": protocol["document"],
        },
        "notes": [
            "Fake daemon injection is used only for malformed/duplicate/wrong-id/exit paths; it never supplies GPU parity or performance evidence.",
            "Cancellation is cooperative at gate boundaries and parent-side worker reclamation; CUDA kernels are not preempted instantaneously.",
            "Bounded queue admission is covered by Rust unit tests; the real concurrent scenario uses the default bounded queue.",
        ],
    }
    report = sanitize_value(report)
    (RAW_DIR / "hr05_raw.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    for name, result in real.items():
        (RAW_DIR / f"real_{name}.json").write_text(
            json.dumps(result["document"], indent=2), encoding="utf-8"
        )
    REPORT.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({
        "status": report["status"],
        "checks": checks,
        "device": report["device"],
        "pids": sequential.get("pids"),
        "contexts": sequential.get("contexts"),
        "report": str(REPORT.relative_to(ROOT)).replace(os.sep, "/"),
    }, indent=2))
    return 0 if report["status"] == "PASS" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
