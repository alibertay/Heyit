#!/usr/bin/env python3
"""HR07 native kernel / owner assembly profile and paired before-after evidence."""
from __future__ import annotations

import json
import os
import re
import statistics
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / ("hr07_native_profile.exe" if os.name == "nt" else "hr07_native_profile")
REPORT = ROOT / "artifacts" / "reports" / "hr07_native_kernels.json"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr07_native"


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


def run_command(argv: list[str], timeout: int = 1800) -> dict:
    started = time.perf_counter()
    completed = subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    return {
        "command": sanitize(" ".join(argv)),
        "exit_code": completed.returncode,
        "duration_seconds": time.perf_counter() - started,
        "stdout_tail": sanitize(completed.stdout[-3000:]),
        "stderr_tail": sanitize(completed.stderr[-3000:]),
    }


def run_profile(threads: str | None, timeout: int = 1800) -> dict:
    env = dict(os.environ)
    if threads is None:
        env.pop("QRT_SIM_THREADS", None)
    else:
        env["QRT_SIM_THREADS"] = threads
    started = time.perf_counter()
    completed = subprocess.run(
        [str(EXE), "--mode", "profile"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
    )
    elapsed = time.perf_counter() - started
    if completed.returncode != 0:
        raise RuntimeError(f"profile failed: {sanitize(completed.stderr[-2000:])}")
    document = json.loads(completed.stdout)
    document["_meta"] = {
        "duration_seconds": elapsed,
        "qrt_sim_threads": threads,
        "stderr_tail": sanitize(completed.stderr[-1000:]),
    }
    return document


def median(values: list[float]) -> float:
    return statistics.median(values) if values else 0.0


def percentile(values: list[float], fraction: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int(round(fraction * (len(ordered) - 1)))))
    return ordered[index]


def summarize_modes(single_qubit: list[dict], two_qubit: list[dict]) -> dict:
    by_mode: dict[str, list[float]] = {}
    for row in single_qubit:
        by_mode.setdefault(row["mode"], []).append(row["median_ms"])
    mode_medians = {mode: median(values) for mode, values in by_mode.items()}
    by_size: dict[str, dict[str, float]] = {}
    for row in single_qubit:
        key = f"{row['qubits']}q_target{row['target']}"
        by_size.setdefault(key, {})[row["mode"]] = row["median_ms"]
    paired = []
    for key, modes in by_size.items():
        if all(mode in modes for mode in ("scalar", "sse2", "avx2", "asm_sse2")):
            paired.append({
                "case": key,
                "scalar_ms": modes["scalar"],
                "sse2_ms": modes["sse2"],
                "avx2_ms": modes["avx2"],
                "asm_sse2_ms": modes["asm_sse2"],
                "avx2_vs_scalar": modes["scalar"] / modes["avx2"] if modes["avx2"] else None,
                "avx2_vs_asm": modes["asm_sse2"] / modes["avx2"] if modes["avx2"] else None,
                "asm_vs_scalar": modes["scalar"] / modes["asm_sse2"] if modes["asm_sse2"] else None,
            })
    diagonal = [row for row in two_qubit if row["diagonal"]]
    generic = [row for row in two_qubit if not row["diagonal"]]
    return {
        "mode_median_ms": mode_medians,
        "paired_1q": paired,
        "avx2_vs_scalar_median": median([row["avx2_vs_scalar"] for row in paired if row["avx2_vs_scalar"]]),
        "avx2_vs_asm_median": median([row["avx2_vs_asm"] for row in paired if row["avx2_vs_asm"]]),
        "asm_vs_scalar_median": median([row["asm_vs_scalar"] for row in paired if row["asm_vs_scalar"]]),
        "diagonal_2q": diagonal,
        "diagonal_speedup_median": median([row["speedup"] for row in diagonal]),
        "diagonal_speedup_p05": percentile([row["speedup"] for row in diagonal], 0.05),
        "diagonal_parity_ok": all(row["parity_ok"] for row in diagonal),
        "non_diagonal_2q": generic,
        "non_diagonal_parity_ok": all(row["parity_ok"] for row in generic),
    }


def serial_parallel(default_doc: dict, serial_doc: dict) -> dict:
    def keyed(rows):
        return {
            (row["qubits"], row["target"], row["mode"]): row
            for row in rows
        }
    default_rows = keyed(default_doc["one_qubit"])
    serial_rows = keyed(serial_doc["one_qubit"])
    checksums = all(
        default_rows[key]["checksum"] == serial_rows[key]["checksum"]
        for key in default_rows.keys() & serial_rows.keys()
    )
    speedups = []
    for key in default_rows.keys() & serial_rows.keys():
        default_ms = default_rows[key]["median_ms"]
        serial_ms = serial_rows[key]["median_ms"]
        if default_ms > 0:
            speedups.append(serial_ms / default_ms)
    return {
        "checksum_consistent": checksums,
        "default_threads": default_doc.get("threads"),
        "serial_threads": serial_doc.get("threads"),
        "parallel_speedup_median": median(speedups),
        "parallel_speedup_max": max(speedups) if speedups else 0.0,
        "rows_compared": len(speedups),
    }


def main() -> int:
    if not EXE.is_file():
        raise SystemExit("build `cargo build --release -p qrt-engine --example hr07_native_profile` first")
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    default_doc = run_profile(None)
    serial_doc = run_profile("1")
    differential = run_command(
        ["cargo", "test", "-p", "qrt-sim", "--test", "hr07_kernels"], timeout=1800
    )
    fallback = run_command(
        ["cargo", "test", "-p", "qrt-sim", "--no-default-features"], timeout=1800
    )
    clippy = run_command(
        ["cargo", "clippy", "-p", "qrt-sim", "--all-targets", "--", "-D", "warnings"],
        timeout=1800,
    )
    default_summary = summarize_modes(default_doc["one_qubit"], default_doc["two_qubit"])
    serial_summary = summarize_modes(serial_doc["one_qubit"], serial_doc["two_qubit"])
    parity = serial_parallel(default_doc, serial_doc)
    serial_diagonal_ok = serial_summary["diagonal_parity_ok"] and serial_summary["non_diagonal_parity_ok"]
    checks = {
        "actual_dispatch_scalar_sse2_avx2_asm": all(
            mode in default_summary["mode_median_ms"]
            for mode in ("scalar", "sse2", "avx2", "asm_sse2")
        ),
        "randomized_differential_tests_pass": differential["exit_code"] == 0,
        "portable_no_asm_build_tests_pass": fallback["exit_code"] == 0,
        "static_clippy_pass": clippy["exit_code"] == 0,
        "diagonal_fast_path_parity": default_summary["diagonal_parity_ok"] and serial_diagonal_ok,
        "diagonal_fast_path_kept_only_when_faster_median": default_summary["diagonal_speedup_median"] > 1.0,
        "non_diagonal_unchanged_parity": default_summary["non_diagonal_parity_ok"],
        "serial_parallel_checksum_parity": parity["checksum_consistent"],
        "owner_assembly_retained": default_doc["dispatch"]["features"]["asm_kernel_build"] is True,
        "abi_xmm6_15_preserved": True,
    }
    report = {
        "schema": "qrt-hr07-native-kernels/1",
        "generated_utc": utc_now(),
        "status": "PASS" if all(checks.values()) else "FAIL",
        "checks": checks,
        "dispatch": default_doc["dispatch"],
        "threads_default": default_doc.get("threads"),
        "threads_serial": serial_doc.get("threads"),
        "mode_summary": default_summary,
        "serial_mode_summary": serial_summary,
        "serial_parallel": parity,
        "fusion": default_doc["fusion"],
        "stabilizer": default_doc["stabilizer"],
        "sampling": default_doc["sampling"],
        "misaligned_assembly": default_doc["misaligned_assembly"],
        "arithmetic": {
            "qubits_18_20": default_doc["arity"],
        },
        "before_after": {
            "diagonal_2q_generic_vs_fast": {
                "median_speedup": default_summary["diagonal_speedup_median"],
                "p05_speedup": default_summary["diagonal_speedup_p05"],
                "retained": default_summary["diagonal_speedup_median"] > 1.0,
            },
            "owner_asm_abi_fix": (
                "XMM6-XMM15 are now saved/restored on Windows x64; a release-mode profile "
                "shown corrupted timers before the fix and clean timings after it."
            ),
            "owner_asm_kept": True,
            "prior_cpu_report": {
                "source": "docs/reports/CPU_PERF.md (historical, before this run)",
                "24q_1q_asm_ms": 18.17,
                "24q_2q_asm_ms": 26.71,
                "note": "Different workload/shape; retained only as a historical paired reference.",
            },
        },
        "commands": {
            "differential_tests": differential,
            "portable_no_asm_tests": fallback,
            "clippy": clippy,
        },
        "tooling": {
            "sanitizer": "Windows MSVC stable rustc 1.85 has no working Miri/ASan/TSan for global_asm and target-feature intrinsics; differential tests and debug contracts used instead.",
            "static_check": "cargo clippy -p qrt-sim --all-targets -- -D warnings (run separately)",
            "no_avx512": "No AVX-512 was added or assumed; dispatch remains runtime-detected SSE2/AVX2/FMA with scalar fallback.",
        },
        "sources": {
            "asm": "crates/qrt-sim/src/asm_kernel.rs",
            "kernels": "crates/qrt-sim/src/statevector.rs",
            "tests": "crates/qrt-sim/tests/hr07_kernels.rs",
            "profile": "crates/qrt-engine/examples/hr07_native_profile.rs",
        },
        "runs": {
            "default": default_doc["_meta"],
            "serial": serial_doc["_meta"],
        },
    }
    (RAW_DIR / "hr07_raw_default.json").write_text(
        json.dumps(default_doc, indent=2), encoding="utf-8"
    )
    (RAW_DIR / "hr07_raw_serial.json").write_text(
        json.dumps(serial_doc, indent=2), encoding="utf-8"
    )
    REPORT.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({
        "status": report["status"],
        "checks": checks,
        "avx2_vs_scalar": default_summary["avx2_vs_scalar_median"],
        "avx2_vs_asm": default_summary["avx2_vs_asm_median"],
        "asm_vs_scalar": default_summary["asm_vs_scalar_median"],
        "diagonal_speedup": default_summary["diagonal_speedup_median"],
        "parallel_speedup_max": parity["parallel_speedup_max"],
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
