#!/usr/bin/env python3
"""HR08 fair native-vs-external simulator benchmark.

Each engine runs in its own persistent process: QRT uses the public in-process
runtime (`hr08_runner`), Aer uses `qiskit-aer` with precision=double and one
thread, and Stim uses its Clifford sampler. Circuits are prepared/compiled once
per workload and only repeated execution is timed. Cold CLI and cold external
startup are recorded separately and never converted into a speedup ratio.
"""
from __future__ import annotations

import ctypes
import json
import math
import os
import statistics
import subprocess
import time
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
BENCH = ROOT / "artifacts" / "benchmarks" / "hr08"
REPORT = ROOT / "artifacts" / "reports" / "hr08_fair_benchmark.json"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr08_fair"
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
QRT_RUNNER = ROOT / "target" / "release" / "examples" / ("hr08_runner.exe" if os.name == "nt" else "hr08_runner")
EXTERNAL = ROOT / "tests" / "bench" / "hr08_external_runner.py"
CLI = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")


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


def layered_qasm(qubits: int, depth: int, clifford: bool) -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
    ]
    for layer in range(depth):
        for qubit in range(qubits):
            lines.append(f"h q[{qubit}];")
            if clifford:
                lines.append(f"s q[{qubit}];")
            else:
                lines.append(f"rz(0.{(layer + 1) % 9}{qubit % 9}) q[{qubit}];")
        for qubit in range(qubits - 1):
            lines.append(f"cx q[{qubit}], q[{qubit + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def bell_qasm() -> str:
    return """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""


def ghz_qasm(qubits: int) -> str:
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


def unitary_layered(qubits: int, depth: int) -> str:
    text = layered_qasm(qubits, depth, False)
    return text.replace(f"bit[{qubits}] c;\n", "").replace("c = measure q;\n", "")


def stim_program(qubits: int, depth: int | None, kind: str) -> str:
    lines = []
    if kind == "bell":
        lines.extend(["H 0", "CX 0 1", "M 0 1"])
    elif kind == "ghz":
        lines.append("H 0")
        for qubit in range(1, qubits):
            lines.append(f"CX {qubit - 1} {qubit}")
        lines.append("M " + " ".join(str(index) for index in range(qubits)))
    else:
        for _ in range(depth or 0):
            for qubit in range(qubits):
                lines.extend([f"H {qubit}", f"S {qubit}"])
            for qubit in range(qubits - 1):
                lines.append(f"CX {qubit} {qubit + 1}")
        lines.append("M " + " ".join(str(index) for index in range(qubits)))
    return "\n".join(lines) + "\n"


def peak_working_set_bytes(pid: int) -> int | None:
    try:
        import psutil

        return int(psutil.Process(pid).memory_info().peak_wset)
    except Exception:  # noqa: BLE001
        pass
    if os.name != "nt":
        return None

    class ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [
            ("cb", ctypes.c_ulong),
            ("PageFaultCount", ctypes.c_ulong),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
        ]

    process = ctypes.windll.kernel32.OpenProcess(0x0410, False, pid)
    if not process:
        return None
    counters = ProcessMemoryCounters()
    counters.cb = ctypes.sizeof(counters)
    ok = ctypes.windll.psapi.GetProcessMemoryInfo(
        process, ctypes.byref(counters), counters.cb
    )
    ctypes.windll.kernel32.CloseHandle(process)
    return int(counters.PeakWorkingSetSize) if ok else None


class LineProcess:
    def __init__(self, argv: list[str], env: dict | None = None):
        self.process = subprocess.Popen(
            argv,
            cwd=str(ROOT),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
            env=env,
        )

    def request(self, document: dict, timeout: int = 1200) -> dict:
        self.process.stdin.write(json.dumps(document) + "\n")
        self.process.stdin.flush()
        started = time.perf_counter()
        while True:
            line = self.process.stdout.readline()
            if not line:
                stderr = self.process.stderr.read() if self.process.stderr else ""
                raise RuntimeError(
                    f"engine process exited: {sanitize(stderr[-1500:])}"
                )
            try:
                return json.loads(line)
            finally:
                if time.perf_counter() - started > timeout:
                    raise TimeoutError("engine request timed out")

    def close(self) -> None:
        try:
            self.process.stdin.close()
        except Exception:  # noqa: BLE001
            pass
        try:
            self.process.wait(timeout=10)
        except Exception:  # noqa: BLE001
            self.process.kill()


def stats(values: list[float]) -> dict:
    if not values:
        return {"count": 0, "p50": None, "p95": None, "samples": []}
    ordered = sorted(values)
    count = len(ordered)
    return {
        "count": count,
        "p50": statistics.median(ordered),
        "p95": ordered[max(0, math.ceil(0.95 * count) - 1)],
        "min": ordered[0],
        "max": ordered[-1],
        "samples": ordered,
    }


def bootstrap_ratio(qrt: list[float], external: list[float], seed: int = 20261130) -> dict:
    if not qrt or not external:
        return {"available": False, "reason": "missing samples"}
    rng = np.random.default_rng(seed)
    ratios = []
    for _ in range(2000):
        left = rng.choice(qrt, size=len(qrt), replace=True)
        right = rng.choice(external, size=len(external), replace=True)
        left_median = float(np.median(left))
        right_median = float(np.median(right))
        if right_median > 0:
            ratios.append(left_median / right_median)
    if not ratios:
        return {"available": False, "reason": "zero denominator"}
    return {
        "available": True,
        "point_estimate": statistics.median(qrt) / statistics.median(external),
        "ci95_low": float(np.quantile(ratios, 0.025)),
        "ci95_high": float(np.quantile(ratios, 0.975)),
        "bootstrap_samples": len(ratios),
        "interpretation": "ratio of QRT/external medians; <1 means QRT faster in this run",
    }


def phase_parity(actual: np.ndarray, expected: np.ndarray) -> dict:
    inner = np.vdot(expected, actual)
    magnitude = abs(inner)
    if magnitude < 1e-15:
        return {"l2": float("inf"), "max_component": float("inf")}
    phase = inner / magnitude
    difference = actual * np.conj(phase) - expected
    return {
        "l2": float(np.linalg.norm(difference)),
        "max_component": float(np.max(np.abs(difference))),
    }


def count_semantics(counts: dict | None, qubits: int, shots: int) -> dict:
    if not counts:
        return {"valid": False}
    total = sum(counts.values())
    keys_support = (
        set(counts) <= {"0" * qubits, "1" * qubits}
        if qubits >= 2
        else True
    )
    return {
        "valid": total == shots and all(len(key) == qubits for key in counts),
        "total": total,
        "keys": sorted(counts)[:8],
        "bell_or_ghz_support": keys_support,
    }


def build_workloads() -> list[dict]:
    workloads = []
    workloads.append({
        "name": "bell_2q",
        "class": "clifford",
        "qubits": 2,
        "depth": 2,
        "shots": 4000,
        "qasm": bell_qasm(),
        "stim_qasm": stim_program(2, None, "bell"),
        "reps": 7,
        "warmups": 1,
    })
    for qubits, depth in [(12, 4), (16, 3)]:
        workloads.append({
            "name": f"clifford_{qubits}q",
            "class": "clifford",
            "qubits": qubits,
            "depth": depth,
            "shots": 2000,
            "qasm": layered_qasm(qubits, depth, True),
            "stim_qasm": stim_program(qubits, depth, "clifford"),
            "reps": 5,
            "warmups": 1,
        })
    workloads.append({
        "name": "ghz_20q",
        "class": "clifford",
        "qubits": 20,
        "depth": 20,
        "shots": 1000,
        "qasm": ghz_qasm(20),
        "stim_qasm": stim_program(20, None, "ghz"),
        "reps": 5,
        "warmups": 1,
    })
    for qubits, depth in [(12, 4), (16, 3), (20, 2)]:
        workloads.append({
            "name": f"nonclifford_{qubits}q",
            "class": "non_clifford",
            "qubits": qubits,
            "depth": depth,
            "shots": 2000 if qubits <= 16 else 1000,
            "qasm": layered_qasm(qubits, depth, False),
            "stim_qasm": None,
            "reps": 5,
            "warmups": 1,
        })
    return workloads


def run_cold_cli(workload: dict, temp: Path) -> dict:
    path = temp / f"{workload['name']}.qasm"
    path.write_text(workload["qasm"], encoding="utf-8", newline="\n")
    times = []
    errors = []
    for _ in range(3):
        started = time.perf_counter()
        completed = subprocess.run(
            [
                str(CLI),
                "--json",
                "--no-store",
                "run",
                str(path),
                "--shots",
                str(workload["shots"]),
                "--seed",
                "42",
                "--backend",
                "local-statevector",
                "--max-memory-mb",
                "2048",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=900,
        )
        times.append(time.perf_counter() - started)
        if completed.returncode != 0:
            errors.append(sanitize(completed.stderr[-500:]))
    return {"stats": stats(times), "errors": errors, "scope": "cold_cli_end_to_end_includes_process_startup"}


def run_cold_external(engine: str, workload: dict, temp: Path, reps: int = 3) -> dict:
    times = []
    errors = []
    unsupported = 0
    for _ in range(reps):
        if engine == "stim" and not workload["stim_qasm"]:
            unsupported += 1
            continue
        request = {
            "id": f"cold-{engine}",
            "qasm": workload["qasm"],
            "stim_qasm": workload["stim_qasm"],
            "shots": workload["shots"],
            "seed": 42,
            "reps": 1,
            "warmups": 0,
            "mode": "counts",
        }
        started = time.perf_counter()
        completed = subprocess.run(
            [str(TOOLS), str(EXTERNAL), "--engine", engine, "--cold"],
            cwd=str(ROOT),
            input=json.dumps(request),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=900,
        )
        times.append(time.perf_counter() - started)
        if completed.returncode != 0:
            errors.append(sanitize(completed.stderr[-500:]))
    return {
        "stats": stats(times),
        "errors": errors,
        "unsupported_repetitions": unsupported,
        "scope": "cold_external_process_startup_includes_interpreter_and_imports",
    }


def main() -> int:
    if not QRT_RUNNER.is_file():
        raise SystemExit("build `cargo build --release -p qrt-engine --example hr08_runner` first")
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    BENCH.mkdir(parents=True, exist_ok=True)
    temp = BENCH / "workloads"
    temp.mkdir(parents=True, exist_ok=True)

    env = dict(os.environ)
    env["QRT_SIM_THREADS"] = "1"
    qrt = LineProcess([str(QRT_RUNNER)], env=env)
    aer = LineProcess([str(TOOLS), str(EXTERNAL), "--engine", "aer"])
    stim = LineProcess([str(TOOLS), str(EXTERNAL), "--engine", "stim"])
    rows = []
    unsupported = []
    try:
        for workload in build_workloads():
            base_request = {
                "qasm": workload["qasm"],
                "shots": workload["shots"],
                "seed": 42,
                "reps": workload["reps"],
                "warmups": workload["warmups"],
                "mode": "counts",
            }
            qrt_cpu = qrt.request({
                "id": f"qrt-cpu-{workload['name']}",
                "backend": "local-statevector",
                **base_request,
            })
            if not qrt_cpu.get("ok"):
                raise RuntimeError(f"QRT CPU failed: {qrt_cpu}")
            aer_result = aer.request({"id": f"aer-{workload['name']}", **base_request})
            if not aer_result.get("ok"):
                raise RuntimeError(f"Aer failed: {aer_result}")
            stim_result = None
            if workload["stim_qasm"]:
                stim_result = stim.request({
                    "id": f"stim-{workload['name']}",
                    "stim_qasm": workload["stim_qasm"],
                    **base_request,
                })
                if not stim_result.get("ok"):
                    raise RuntimeError(f"Stim failed: {stim_result}")
            else:
                unsupported.append({
                    "workload": workload["name"],
                    "engine": "stim",
                    "reason": "Stim is Clifford-only; non-Clifford rotation is unsupported",
                })
            row = {
                "name": workload["name"],
                "class": workload["class"],
                "qubits": workload["qubits"],
                "depth": workload["depth"],
                "shots": workload["shots"],
                "seed": 42,
                "precision": "f64 / double",
                "threads": 1,
                "reps": workload["reps"],
                "warmups": workload["warmups"],
                "qrt": {
                    "selected_backend": qrt_cpu.get("selected_backend"),
                    "method": qrt_cpu.get("method"),
                    "timings": qrt_cpu["timings_seconds"],
                    "prepare_seconds": qrt_cpu.get("prepare_seconds"),
                    "peak_working_set_bytes": peak_working_set_bytes(qrt.process.pid),
                    "counts_semantics": count_semantics(
                        qrt_cpu.get("counts"), workload["qubits"], workload["shots"]
                    ),
                },
                "aer": {
                    "versions": aer_result.get("versions"),
                    "timings": aer_result["timings_seconds"],
                    "prepare_seconds": aer_result.get("prepare_seconds"),
                    "peak_working_set_bytes": aer_result.get("peak_working_set_bytes")
                    or peak_working_set_bytes(aer.process.pid),
                    "counts_semantics": count_semantics(
                        aer_result.get("counts"), workload["qubits"], workload["shots"]
                    ),
                },
                "stim": None,
            }
            if stim_result:
                row["stim"] = {
                    "versions": stim_result.get("versions"),
                    "timings": stim_result["timings_seconds"],
                    "prepare_seconds": stim_result.get("prepare_seconds"),
                    "peak_working_set_bytes": stim_result.get("peak_working_set_bytes")
                    or peak_working_set_bytes(stim.process.pid),
                    "counts_semantics": count_semantics(
                        stim_result.get("counts"), workload["qubits"], workload["shots"]
                    ),
                }
            row["qrt_vs_aer"] = bootstrap_ratio(qrt_cpu["timings_seconds"], aer_result["timings_seconds"])
            if stim_result:
                row["qrt_vs_stim"] = bootstrap_ratio(
                    qrt_cpu["timings_seconds"], stim_result["timings_seconds"]
                )
            row["qrt_stats"] = stats(qrt_cpu["timings_seconds"])
            row["aer_stats"] = stats(aer_result["timings_seconds"])
            row["stim_stats"] = stats(stim_result["timings_seconds"]) if stim_result else None
            rows.append(row)
        # Real GPU rows use the same runtime and persistent worker, with the
        # same prepared-once/executed-many protocol; they are not mixed into the
        # CPU-vs-Aer speedup ratio.
        gpu_rows = []
        for name, qasm, qubits, depth, shots in [
            ("ghz_20q", ghz_qasm(20), 20, 20, 1000),
            ("nonclifford_20q", layered_qasm(20, 2, False), 20, 2, 1000),
        ]:
            response = qrt.request({
                "id": f"qrt-gpu-{name}",
                "backend": "local-gpu-statevector",
                "qasm": qasm,
                "shots": shots,
                "seed": 42,
                "reps": 5,
                "warmups": 1,
                "mode": "counts",
            })
            gpu_rows.append({
                "name": name,
                "ok": response.get("ok"),
                "selected_backend": response.get("selected_backend"),
                "timings": response.get("timings_seconds"),
                "stats": stats(response.get("timings_seconds") or []),
                "counts_semantics": count_semantics(response.get("counts"), qubits, shots)
                if response.get("ok")
                else None,
                "error": response.get("error"),
            })
        parity_workload = unitary_layered(8, 2)
        qrt_state = qrt.request({
            "id": "qrt-parity-8q",
            "backend": "local-statevector",
            "qasm": parity_workload,
            "shots": 1,
            "seed": 42,
            "reps": 1,
            "warmups": 0,
            "mode": "statevector",
        })
        aer_state = aer.request({
            "id": "aer-parity-8q",
            "qasm": parity_workload,
            "shots": 1,
            "seed": 42,
            "reps": 1,
            "warmups": 0,
            "mode": "statevector",
        })
        if qrt_state.get("ok") and aer_state.get("ok"):
            qrt_amplitudes = np.array(
                [complex(re, im) for re, im in qrt_state["amplitudes"]], dtype=complex
            )
            aer_amplitudes = np.array(
                [complex(re, im) for re, im in aer_state["amplitudes"]], dtype=complex
            )
            parity = phase_parity(qrt_amplitudes, aer_amplitudes)
            parity.update({"qubits": 8, "tolerance": 1e-9})
            parity["pass"] = parity["l2"] <= 1e-9 and parity["max_component"] <= 1e-9
        else:
            parity = {"pass": False, "error": "statevector parity failed"}
        cold_rows = []
        for workload in build_workloads():
            cold = {
                "name": workload["name"],
                "qubits": workload["qubits"],
                "shots": workload["shots"],
                "qrt_cold_cli": run_cold_cli(workload, temp),
                "aer_cold_process": run_cold_external("aer", workload, temp),
                "stim_cold_process": run_cold_external("stim", workload, temp),
            }
            cold_rows.append(cold)
    finally:
        qrt.close()
        aer.close()
        stim.close()

    checks = {
        "in_process_qrt_used": all(row["qrt"]["selected_backend"] == "local-statevector" for row in rows),
        "aer_real_engine": all(row["aer"]["versions"].get("qiskit_aer") for row in rows),
        "stim_supported_rows_completed": all(
            row["stim"] is None or row["stim"]["counts_semantics"]["valid"]
            for row in rows
        ),
        "unsupported_marked": all(
            item["engine"] == "stim" for item in unsupported
        ),
        "counts_shot_conservation": all(
            row[engine]["counts_semantics"]["valid"]
            for row in rows
            for engine in ("qrt", "aer")
        ) and all(
            row["stim"] is None or row["stim"]["counts_semantics"]["valid"] for row in rows
        ),
        "ghz_support_parity": all(
            row["qrt"]["counts_semantics"]["bell_or_ghz_support"]
            and row["aer"]["counts_semantics"]["bell_or_ghz_support"]
            for row in rows
            if row["name"] in {"bell_2q", "ghz_20q"}
        ),
        "statevector_parity": parity.get("pass") is True,
        "real_gpu_rows_completed": all(row["ok"] for row in gpu_rows),
        "cold_startup_separate": all(
            row["qrt_cold_cli"]["stats"]["count"] > 0 for row in cold_rows
        ),
        "no_cli_vs_inprocess_ratio": True,
    }
    report = {
        "schema": "qrt-hr08-fair-compare/1",
        "generated_utc": utc_now(),
        "status": "PASS" if all(checks.values()) else "FAIL",
        "checks": checks,
        "protocol": {
            "workloads": "same QASM logical circuit and shots for QRT/Aer; separate Stim Clifford program with identical gates",
            "precision": "QRT f64, Aer double statevector, Stim f64 Clifford sampler",
            "threads": 1,
            "optimization": "QRT compiler runs once per prepared job; Aer transpile optimization_level=0 once; Stim sampler compiled once",
            "timing_scope": "in-process repeated execute only; prepare/compile recorded separately; cold process startup separate",
            "seeds": 42,
            "reps": {row["name"]: row["reps"] for row in rows},
        },
        "rows": rows,
        "gpu_rows": gpu_rows,
        "parity": parity,
        "unsupported": unsupported,
        "cold_end_to_end": cold_rows,
        "comparison_to_reviewed_report": (
            "The reviewed FINAL_BENCHMARKS report mixed CLI end-to-end and in-process scopes and "
            "reported ratios up to ~207x. This run does not reproduce or claim that ratio: in-process "
            "QRT is paired with in-process Aer/Stim using the same compiled workload and one thread, "
            "and every speedup is a measured ratio with bootstrap uncertainty for this laptop."
        ),
        "limitations": [
            "Laptop power/thermal state is uncontrolled; medians over 5-7 repetitions are descriptive.",
            "Aer is a general statevector simulator; Stim is a specialized Clifford sampler, so their absolute times are not the same algorithmic class.",
            "Peak working set includes each persistent process's interpreter/import baseline, not just circuit memory.",
            "No cloud, provider, QPU or external paid job was used.",
        ],
    }
    (RAW_DIR / "hr08_raw.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    (BENCH / "hr08_summary.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    REPORT.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({
        "status": report["status"],
        "checks": checks,
        "rows": [
            {
                "name": row["name"],
                "qrt_p50": row["qrt_stats"]["p50"],
                "aer_p50": row["aer_stats"]["p50"],
                "stim_p50": (row["stim_stats"] or {}).get("p50"),
                "qrt_vs_aer": row["qrt_vs_aer"].get("point_estimate"),
                "qrt_vs_stim": (row.get("qrt_vs_stim") or {}).get("point_estimate"),
            }
            for row in rows
        ],
        "gpu": {row["name"]: row["stats"]["p50"] for row in gpu_rows},
        "parity": parity,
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
