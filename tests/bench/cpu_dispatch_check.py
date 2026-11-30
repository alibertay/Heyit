#!/usr/bin/env python3
"""N02 evidence: runtime CPU feature report, differential kernels, forced refusal.

Runs the real release example plus focused qrt-sim tests, records raw command
outcomes and writes `artifacts/reports/cpu_dispatch.json`. No test result is
synthesized; failures are preserved in the artifact.
"""
from __future__ import annotations

import json
import os
import platform
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
EXAMPLE = ROOT / "target" / "release" / "examples" / "cpu_bench.exe"
if not EXAMPLE.exists():
    EXAMPLE = ROOT / "target" / "release" / "examples" / "cpu_bench"


def run(command: list[str], timeout: int = 600, env: dict[str, str] | None = None) -> dict:
    start = time.perf_counter()
    completed = subprocess.run(
        command,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
    )
    return {
        "command": command,
        "exit_code": completed.returncode,
        "duration_ms": round((time.perf_counter() - start) * 1000.0, 3),
        "stdout_tail": completed.stdout[-4000:],
        "stderr_tail": completed.stderr[-4000:],
    }


def rust_versions() -> dict[str, str]:
    values: dict[str, str] = {}
    for name, command in {
        "rustc": ["rustc", "--version"],
        "cargo": ["cargo", "--version"],
        "python": [sys.executable, "--version"],
    }.items():
        try:
            completed = subprocess.run(
                command, cwd=str(ROOT), capture_output=True, text=True, timeout=30
            )
            values[name] = (completed.stdout or completed.stderr).strip()
        except Exception as error:  # noqa: BLE001
            values[name] = f"unavailable: {type(error).__name__}: {error}"
    return values


def main() -> int:
    report: dict = {
        "schema": "qrt-cpu-dispatch-evidence/1",
        "generated_unix": int(time.time()),
        "platform": {
            "machine": platform.machine(),
            "processor": platform.processor(),
            "os": platform.platform(),
            "logical_cpus": os.cpu_count(),
        },
        "versions": rust_versions(),
        "commands": [],
        "differential": None,
        "miri": None,
        "sanitizer_note": (
            "MSVC rustc 1.85 on Windows does not provide stable AddressSanitizer/"
            "ThreadSanitizer for this target; Miri cannot execute global_asm! or "
            "target-feature intrinsics. The unsafe boundary is therefore reviewed "
            "and covered by release differential tests against the scalar "
            "reference, plus a scalar fallback on every architecture."
        ),
    }

    build = run(["cargo", "build", "--release", "-p", "qrt-sim", "--example", "cpu_bench"])
    report["commands"].append(build)
    if build["exit_code"] != 0:
        report["pass"] = False
        out = ROOT / "artifacts" / "reports" / "cpu_dispatch.json"
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))
        return 1

    dispatch = run([str(EXAMPLE), "--mode", "dispatch"])
    report["commands"].append(dispatch)
    if dispatch["exit_code"] != 0:
        report["pass"] = False
    else:
        lines = [line for line in dispatch["stdout_tail"].splitlines() if line.strip()]
        report["differential"] = json.loads(lines[-1]) if lines else None

    tests = [
        (
            "dispatch_report",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::dispatch_report_is_runtime_and_self_consistent",
            ],
        ),
        (
            "forced_refusal",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::forced_dispatch_refuses_unsupported_kernels",
            ],
        ),
        (
            "stride_target_differential",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::dispatch_kernels_match_reference_across_strides_and_targets",
            ],
        ),
        (
            "two_three_four_qubit_differential",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::two_three_and_four_qubit_gates_match_composed_reference",
            ],
        ),
        (
            "generic_two_qubit",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::generic_two_qubit_matches_specialized_kernel",
            ],
        ),
        (
            "thread_override",
            [
                "cargo",
                "test",
                "-p",
                "qrt-sim",
                "--release",
                "statevector::tests::thread_override_is_checked_and_bounded",
            ],
        ),
    ]
    report["tests"] = []
    for name, command in tests:
        result = run(command)
        result["name"] = name
        report["tests"].append(result)
    report["miri"] = run(["cargo", "miri", "--version"], timeout=120)

    checks = [
        report["differential"] is not None and report["differential"].get("pass") is True,
        all(result["exit_code"] == 0 for result in report["tests"]),
    ]
    report["pass"] = all(checks)
    out = ROOT / "artifacts" / "reports" / "cpu_dispatch.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["pass"] else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
