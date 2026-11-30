#!/usr/bin/env python3
"""N03 evidence: bounded state-vector thread scaling and peak RSS.

Each child process is one thread setting. The example reports in-process gate
timings; this script also records wall time and sampled peak working set. The
state checksum must be identical across serial and parallel runs.
"""
from __future__ import annotations

import json
import os
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path

import psutil

ROOT = Path(__file__).resolve().parent.parent.parent
EXAMPLE = ROOT / "target" / "release" / "examples" / "cpu_bench.exe"
if not EXAMPLE.exists():
    EXAMPLE = ROOT / "target" / "release" / "examples" / "cpu_bench"


def run(command: list[str], env: dict[str, str] | None = None, timeout: int = 900) -> dict:
    start = time.perf_counter()
    proc = subprocess.Popen(
        command,
        cwd=str(ROOT),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
    )
    peak = 0
    while proc.poll() is None:
        try:
            info = psutil.Process(proc.pid).memory_info()
            peak = max(peak, getattr(info, "peak_wset", info.rss))
        except psutil.Error:
            pass
        time.sleep(0.002)
    stdout, stderr = proc.communicate()
    return {
        "command": command,
        "exit_code": proc.returncode,
        "wall_seconds": round(time.perf_counter() - start, 6),
        "peak_rss_bytes": peak,
        "stdout_tail": stdout[-4000:],
        "stderr_tail": stderr[-4000:],
    }


def parse_json(result: dict) -> dict | None:
    lines = [line for line in result["stdout_tail"].splitlines() if line.strip()]
    if not lines:
        return None
    try:
        return json.loads(lines[-1])
    except json.JSONDecodeError:
        return None


def main() -> int:
    report: dict = {
        "schema": "qrt-cpu-scaling-evidence/1",
        "generated_unix": int(time.time()),
        "platform": {
            "machine": platform.machine(),
            "processor": platform.processor(),
            "os": platform.platform(),
            "logical_cpus": psutil.cpu_count(logical=True),
        },
        "threads_env": "QRT_SIM_THREADS",
        "runs": [],
        "override_checks": [],
        "checksums": {},
    }

    build = run(
        ["cargo", "build", "--release", "-p", "qrt-sim", "--example", "cpu_bench"],
        timeout=600,
    )
    report["build"] = build
    if build["exit_code"] != 0:
        report["pass"] = False
        out = ROOT / "artifacts" / "reports" / "cpu_scaling.json"
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))
        return 1

    available = max(1, psutil.cpu_count(logical=True) or 1)
    thread_counts = sorted({1, 2, 4, available})
    sizes = [18, 20, 21, 22, 24]
    repeats = {18: 9, 20: 7, 21: 7, 22: 7, 24: 5}
    gates = ["1q", "2q"]
    environment = os.environ.copy()

    for qubits in sizes:
        for gate in gates:
            for threads in thread_counts:
                env = dict(environment)
                env["QRT_SIM_THREADS"] = str(threads)
                args = [
                    str(EXAMPLE),
                    "--mode",
                    "bench",
                    "--qubits",
                    str(qubits),
                    "--repeats",
                    str(repeats[qubits]),
                    "--gate",
                    gate,
                    "--kernel",
                    "optimized",
                ]
                result = run(args, env=env)
                payload = parse_json(result)
                threshold_key = f"parallel_min_amplitudes_{gate}"
                parallel_active = bool(
                    payload
                    and threads > 1
                    and payload["amplitudes"] >= payload[threshold_key]
                )
                entry = {
                    "qubits": qubits,
                    "gate": gate,
                    "requested_threads": threads,
                    "parallel_active": parallel_active,
                    "exit_code": result["exit_code"],
                    "wall_seconds": result["wall_seconds"],
                    "peak_rss_bytes": result["peak_rss_bytes"],
                    "payload": payload,
                }
                report["runs"].append(entry)
                if payload is not None:
                    key = f"{qubits}:{gate}"
                    report["checksums"].setdefault(key, set()).add(payload["checksum"])

    for qubits in sizes:
        for gate in gates:
            serial = [
                entry
                for entry in report["runs"]
                if entry["qubits"] == qubits
                and entry["gate"] == gate
                and entry["requested_threads"] == 1
                and entry.get("payload")
            ]
            parallel = [
                entry
                for entry in report["runs"]
                if entry["qubits"] == qubits
                and entry["gate"] == gate
                and entry["parallel_active"]
                and entry.get("payload")
            ]
            if not serial:
                continue
            baseline = serial[0]["payload"]["median_ms"]
            entry = {
                "qubits": qubits,
                "gate": gate,
                "serial_median_ms": baseline,
                "serial_peak_rss_bytes": serial[0]["peak_rss_bytes"],
            }
            if not parallel:
                entry.update(
                    {
                        "best_parallel_threads": None,
                        "best_parallel_median_ms": None,
                        "speedup": None,
                        "parallel_beneficial": None,
                        "parallel_path_active": False,
                    }
                )
            else:
                best = min(parallel, key=lambda item: item["payload"]["median_ms"])
                best_ms = best["payload"]["median_ms"]
                entry.update(
                    {
                        "best_parallel_threads": best["requested_threads"],
                        "best_parallel_median_ms": best_ms,
                        "speedup": baseline / best_ms if best_ms > 0 else None,
                        "parallel_beneficial": best_ms * 1.05 < baseline,
                        "parallel_path_active": True,
                        "best_parallel_peak_rss_bytes": best["peak_rss_bytes"],
                    }
                )
            report.setdefault("scaling", []).append(entry)

    base_env = dict(environment)
    base_env["QRT_SIM_THREADS"] = str(available * 8)
    capped = run(
        [
            str(EXAMPLE),
            "--mode",
            "bench",
            "--qubits",
            "18",
            "--repeats",
            "1",
            "--gate",
            "1q",
        ],
        env=base_env,
    )
    capped_payload = parse_json(capped)
    report["override_checks"].append(
        {
            "case": "capped",
            "exit_code": capped["exit_code"],
            "settings": capped_payload.get("thread_settings") if capped_payload else None,
            "ok": bool(
                capped["exit_code"] == 0
                and capped_payload
                and capped_payload["thread_settings"]["effective_limit"] == available
                and capped_payload["thread_settings"]["status"] == "capped"
            ),
        }
    )
    for value in ("0", "garbage", "  "):
        env = dict(environment)
        env["QRT_SIM_THREADS"] = value
        invalid = run(
            [
                str(EXAMPLE),
                "--mode",
                "bench",
                "--qubits",
                "18",
                "--repeats",
                "1",
                "--gate",
                "1q",
            ],
            env=env,
        )
        report["override_checks"].append(
            {
                "case": f"invalid:{value!r}",
                "exit_code": invalid["exit_code"],
                "stdout_tail": invalid["stdout_tail"],
                "ok": invalid["exit_code"] != 0,
            }
        )

    checksum_ok = all(len(values) == 1 for values in report["checksums"].values())
    runs_ok = all(entry["exit_code"] == 0 for entry in report["runs"])
    overrides_ok = all(check["ok"] for check in report["override_checks"])
    report["checksum_consistent_across_threads"] = checksum_ok
    report["pass"] = runs_ok and checksum_ok and overrides_ok
    report["checksums"] = {key: sorted(values) for key, values in report["checksums"].items()}

    out = ROOT / "artifacts" / "reports" / "cpu_scaling.json"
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
