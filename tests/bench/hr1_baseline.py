#!/usr/bin/env python3
"""HR03 fair baseline and workload protocol.

Measures cold CLI, warm in-process, kernel-only and loopback service scopes
separately. Every run is bounded, warmed up, interleaved where meaningful, and
recorded with circuit hashes, seeds, shots, precision, thread policy, versions,
memory caps, p50/p95 and sample counts. Historical evidence is guarded by
before/after hashes and never overwritten.
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
BENCH = ROOT / "artifacts" / "benchmarks" / "hr1_baseline"
RAW_DIR = BENCH / "raw"
LOG_DIR = BENCH / "logs"
RAW_PATH = RAW_DIR / "hr03_raw.json"
CURATED_PATH = REPORTS / "hr03_baseline.json"
REPORT_PATH = REPORTS / "hr03_baseline.md"
CLI = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
CPU_BENCH = ROOT / "target" / "release" / "examples" / ("cpu_bench.exe" if os.name == "nt" else "cpu_bench")
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
PERSONAL_PATH = re.compile(r"[A-Za-z]:\\Users\\|/home/[^/\s]+|/Users/[^/\s]+")
HISTORICAL_GUARD = [
    "artifacts/benchmarks/raw/gpu_v2.json",
    "artifacts/benchmarks/raw/quick.json",
    "artifacts/benchmarks/summary/quick.json",
    "artifacts/benchmarks/summary/gpu_v2.json",
    "artifacts/benchmarks/final_v2/summary/final_summary.json",
    "artifacts/reports/e05_final_benchmarks.json",
    "docs/reports/FINAL_BENCHMARKS.md",
    "docs/reports/BASELINE.md",
]
CODE_ROOTS = ("crates", "python", "tests", "harness", "scripts", "examples", "docs/spec")
CODE_FILES = (
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "pyproject.toml",
    "requirements-tools.lock",
)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    value = str(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
        value = value.replace(absolute.replace("\\", "\\\\"), replacement)
    value = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", value)
    value = re.sub(r"/home/[^/\s\"']+", "<home>", value)
    value = re.sub(r"/Users/[^/\s\"']+", "<home>", value)
    return value


def sanitize_value(value):
    if isinstance(value, str):
        return sanitize(value)
    if isinstance(value, list):
        return [sanitize_value(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize_value(item) for key, item in value.items()}
    return value


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8", errors="replace")).hexdigest()


def sha256_file(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(argv: list[str], timeout: int = 3600, env: dict[str, str] | None = None, cwd: Path | None = None) -> dict:
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            argv,
            cwd=str(cwd or ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            env=env,
        )
        return {
            "argv": [str(part) for part in argv],
            "command": sanitize(" ".join(str(part) for part in argv)),
            "exit_code": completed.returncode,
            "duration_seconds": time.perf_counter() - started,
            "stdout": sanitize(completed.stdout),
            "stderr": sanitize(completed.stderr),
            "timed_out": False,
        }
    except subprocess.TimeoutExpired as error:
        return {
            "argv": [str(part) for part in argv],
            "command": sanitize(" ".join(str(part) for part in argv)),
            "exit_code": None,
            "duration_seconds": time.perf_counter() - started,
            "stdout": sanitize(error.stdout if isinstance(error.stdout, str) else ""),
            "stderr": sanitize((error.stderr if isinstance(error.stderr, str) else "") + "\n[timeout]"),
            "timed_out": True,
        }


def write_log(name: str, result: dict) -> dict:
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    safe_name = re.sub(r"[^A-Za-z0-9_.-]+", "_", name)
    path = LOG_DIR / f"{safe_name}.log"
    path.write_text(
        f"$ {result['command']}\nexit={result['exit_code']} duration={result['duration_seconds']:.6f}s\n"
        f"[stdout]\n{result['stdout']}\n[stderr]\n{result['stderr']}\n",
        encoding="utf-8",
        newline="\n",
    )
    return {
        "log": str(path.relative_to(ROOT)).replace(os.sep, "/"),
        "log_sha256": sha256_file(path),
    }


def parse_json_output(result: dict):
    text = result["stdout"].strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        for line in reversed(text.splitlines()):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue
    return None


def median(values: list[float]) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    middle = len(ordered) // 2
    if len(ordered) % 2:
        return ordered[middle]
    return (ordered[middle - 1] + ordered[middle]) / 2.0


def percentile(values: list[float], fraction: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int((len(ordered) * fraction) + 0.999999) - 1))
    return ordered[index]


def stats(values: list[float]) -> dict:
    return {
        "samples": len(values),
        "samples_seconds": values,
        "p50_seconds": median(values),
        "p95_seconds": percentile(values, 0.95),
        "min_seconds": min(values) if values else None,
        "max_seconds": max(values) if values else None,
    }


def memory_facts() -> dict:
    facts = {}
    try:
        if os.name == "nt":
            class MEMORYSTATUSEX(ctypes.Structure):
                _fields_ = [
                    ("dwLength", ctypes.c_ulong),
                    ("dwMemoryLoad", ctypes.c_ulong),
                    ("ullTotalPhys", ctypes.c_ulonglong),
                    ("ullAvailPhys", ctypes.c_ulonglong),
                    ("ullTotalPageFile", ctypes.c_ulonglong),
                    ("ullAvailPageFile", ctypes.c_ulonglong),
                    ("ullTotalVirtual", ctypes.c_ulonglong),
                    ("ullAvailVirtual", ctypes.c_ulonglong),
                    ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
                ]

            status = MEMORYSTATUSEX()
            status.dwLength = ctypes.sizeof(MEMORYSTATUSEX)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
                facts["total_bytes"] = int(status.ullTotalPhys)
                facts["available_bytes"] = int(status.ullAvailPhys)
    except Exception as error:  # noqa: BLE001
        facts["error"] = f"{type(error).__name__}: {error}"
    return facts


def tool_versions() -> dict:
    versions = {}
    for name, argv in (
        ("rustc", ["rustc", "--version"]),
        ("cargo", ["cargo", "--version"]),
        ("python", ["python", "--version"]),
        ("git", ["git", "--version"]),
    ):
        result = run(argv, timeout=30)
        versions[name] = (result["stdout"] or result["stderr"]).strip() or None
    if TOOLS.exists():
        probe = run([str(TOOLS), "-c", (
            "import importlib.metadata as m, json\n"
            "names=['numpy','scipy','qiskit','qiskit-aer','qiskit-ibm-runtime',"
            "'amazon-braket-sdk','amazon-braket-default-simulator','stim','cupy-cuda13x','pyqir']\n"
            "out={}\n"
            "for n in names:\n"
            "    try: out[n]=m.version(n)\n"
            "    except Exception: out[n]=None\n"
            "print(json.dumps(out, sort_keys=True))\n"
        )], timeout=30)
        try:
            versions["python_packages"] = json.loads(probe["stdout"])
        except Exception:
            versions["python_packages"] = {"probe_error": probe["stderr"][-500:]}
    return versions


def cpu_name() -> str | None:
    if os.name == "nt":
        result = run(["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name"], timeout=30)
        return result["stdout"].strip() or None
    return platform.processor() or None


def gpu_facts() -> dict:
    nvidia = shutil.which("nvidia-smi")
    if not nvidia:
        return {"available": False, "detail": "nvidia-smi not found"}
    result = run([nvidia, "--query-gpu=name,driver_version,memory.total,memory.free", "--format=csv,noheader"], timeout=30)
    if result["exit_code"] != 0:
        return {"available": False, "detail": result["stderr"][-500:]}
    return {"available": True, "nvidia_smi": result["stdout"].strip(), "exit_code": 0}


def code_tree_hash() -> tuple[str, int]:
    digest = hashlib.sha256()
    count = 0
    for current, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(
            directory for directory in dirs
            if directory not in {"target", ".git", ".venv-tools", "artifacts", "dist", ".harness", "__pycache__", ".mypy_cache"}
        )
        current_path = Path(current)
        relative_dir = current_path.relative_to(ROOT)
        if relative_dir.parts and relative_dir.parts[0] not in CODE_ROOTS:
            continue
        for filename in sorted(files):
            if filename.endswith((".pyc", ".pyo")):
                continue
            if relative_dir.parts[:1] == ("harness",) and filename in {
                "tasks.json", "tasks_v1.json", "tasks_v2.json", "tasks_hr1.json",
            }:
                continue
            path = current_path / filename
            relative = path.relative_to(ROOT)
            digest.update(relative.as_posix().encode())
            digest.update(b"\0")
            digest.update((sha256_file(path) or "").encode())
            digest.update(b"\n")
            count += 1
    for filename in CODE_FILES:
        path = ROOT / filename
        if path.is_file():
            digest.update(filename.encode())
            digest.update(b"\0")
            digest.update((sha256_file(path) or "").encode())
            digest.update(b"\n")
            count += 1
    return digest.hexdigest(), count


def historical_hashes() -> dict:
    return {
        relative: sha256_file(ROOT / relative)
        for relative in HISTORICAL_GUARD
    }


def ensure_builds() -> list[dict]:
    builds = []
    for name, argv in (
        ("build-release-cli", ["cargo", "build", "--release", "-p", "qrt-cli"]),
        ("build-release-cpu-bench", ["cargo", "build", "--release", "-p", "qrt-sim", "--examples"]),
    ):
        result = run(argv, timeout=1800)
        record = {
            "name": name,
            "command": result["command"],
            "exit_code": result["exit_code"],
            "duration_seconds": round(result["duration_seconds"], 3),
        }
        if result["exit_code"] != 0:
            record.update(write_log(name, result))
            builds.append(record)
            raise SystemExit(f"build failed: {name}: {result['stderr'][-800:]}")
        builds.append(record)
    return builds


def layered_qasm(qubits: int, depth: int) -> str:
    lines = [
        "OPENQASM 3.0;",
        'include "stdgates.inc";',
        f"qubit[{qubits}] q;",
        f"bit[{qubits}] c;",
    ]
    for layer in range(depth):
        for qubit in range(qubits):
            lines.append(f"h q[{qubit}];")
            lines.append(f"rz(0.{(layer + 1) % 9}{qubit % 9}) q[{qubit}];")
        for qubit in range(qubits - 1):
            lines.append(f"cx q[{qubit}], q[{qubit + 1}];")
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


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


def plan_metadata(path: Path, shots: int, cap_mb: int) -> dict:
    result = run([
        str(CLI), "--json", "--no-store", "plan", str(path),
        "--shots", str(shots), "--seed", "42", "--max-memory-mb", str(cap_mb),
    ], timeout=120)
    document = parse_json_output(result)
    if result["exit_code"] != 0 or not document or not document.get("ok"):
        return {"ok": False, "exit_code": result["exit_code"], "stderr": result["stderr"][-800:]}
    data = document.get("data", {})
    plan = data.get("plan", {})
    return {
        "ok": True,
        "input_hash": plan.get("input_hash"),
        "compiled_hash": plan.get("compiled_hash"),
        "plan_hash": plan.get("plan_hash") or data.get("plan_hash"),
        "backend": plan.get("backend"),
        "method": plan.get("method"),
        "reservation": plan.get("reservation"),
        "objective": "MinTime/default",
    }


def build_workloads(workdir: Path, profile: str) -> list[dict]:
    sizes = [8, 12, 16, 20, 23, 24]
    workloads = []
    for qubits in sizes:
        if qubits == 24:
            depth = 2
            shots = 100
            cap_mb = 1024
            repeats = 1
        elif qubits == 23:
            depth = 2
            shots = 100
            cap_mb = 512
            repeats = 1
        elif qubits >= 16:
            depth = 4
            shots = 1000
            cap_mb = 512
            repeats = 3 if qubits == 16 else 2
        else:
            depth = 8
            shots = 1000
            cap_mb = 256
            repeats = 5
        if profile == "full":
            repeats = max(repeats, 5 if qubits <= 12 else 3)
        qasm = layered_qasm(qubits, depth)
        path = workdir / f"layered_{qubits}q.qasm"
        path.write_text(qasm, encoding="utf-8", newline="\n")
        workloads.append({
            "name": f"layered_{qubits}q",
            "family": "cpu_statevector",
            "qubits": qubits,
            "depth": depth,
            "shots": shots,
            "seed": 42,
            "precision": "f64",
            "memory_cap_mb": cap_mb,
            "warmups": 1,
            "repeats": repeats,
            "path": path,
            "qasm_sha256": sha256_text(qasm),
            "circuit_class": "layered_non_clifford",
            "output_semantics": "terminal counts; bit_order char_at_len_minus_1_minus_k_is_clbit_k",
            "required_for_cpu_cold": qubits <= 23,
            "plan": plan_metadata(path, shots, cap_mb),
        })
    bell_path = workdir / "bell_2q.qasm"
    bell_path.write_text(ghz_qasm(2), encoding="utf-8", newline="\n")
    workloads.append({
        "name": "planner_bell_2q",
        "family": "planner",
        "qubits": 2,
        "depth": 2,
        "shots": 1000,
        "seed": 42,
        "precision": "f64",
        "memory_cap_mb": 128,
        "warmups": 1,
        "repeats": 5,
        "path": bell_path,
        "qasm_sha256": sha256_text(ghz_qasm(2)),
        "circuit_class": "clifford_bell",
        "output_semantics": "terminal counts",
        "plan": plan_metadata(bell_path, 1000, 128),
    })
    return workloads


def run_cli_sample(workload: dict, backend: str = "local-statevector", shots: int | None = None) -> dict:
    shot_count = workload["shots"] if shots is None else shots
    result = run([
        str(CLI), "--json", "--no-store", "run", str(workload["path"]),
        "--shots", str(shot_count), "--seed", str(workload["seed"]),
        "--backend", backend, "--max-memory-mb", str(workload["memory_cap_mb"]),
        "--max-wall-seconds", "180",
    ], timeout=300)
    document = parse_json_output(result)
    sample = {
        "seconds": result["duration_seconds"],
        "exit_code": result["exit_code"],
        "timed_out": result["timed_out"],
        "stdout_sha256": sha256_text(result["stdout"]),
        "stderr_tail": result["stderr"][-400:],
    }
    if document and document.get("ok"):
        data = document.get("data", {})
        outcome = data.get("outcome", {})
        provenance = outcome.get("provenance", {})
        counts_doc = (outcome.get("result") or {}).get("counts") or {}
        counts = counts_doc.get("counts") or {}
        sample.update({
            "ok": True,
            "selected_backend": provenance.get("selected_backend"),
            "input_hash": provenance.get("input_hash"),
            "plan_hash": provenance.get("plan_hash"),
            "completed_shots": provenance.get("completed_shots"),
            "counts": counts,
            "counts_total": sum(counts.values()),
            "counts_signature": sha256_text(json.dumps(counts, sort_keys=True)),
        })
    else:
        sample.update({"ok": False, "error": (document or {}).get("error") or result["stderr"][-400:]})
    return sample


def measure_cold_cli(workloads: list[dict]) -> dict:
    selected = [workload for workload in workloads if workload["name"] != "planner_bell_2q"]
    warmups = {}
    samples_by_name: dict[str, list[dict]] = {workload["name"]: [] for workload in selected}
    errors: dict[str, list[str]] = {workload["name"]: [] for workload in selected}
    for workload in selected:
        sample = run_cli_sample(workload)
        warmups[workload["name"]] = {
            key: sample.get(key) for key in ("ok", "seconds", "selected_backend", "counts_total")
        }
    max_repeats = max(workload["repeats"] for workload in selected)
    for round_index in range(max_repeats):
        for workload in selected:
            if round_index >= workload["repeats"]:
                continue
            sample = run_cli_sample(workload)
            if not sample.get("ok"):
                errors[workload["name"]].append(sample.get("error"))
            samples_by_name[workload["name"]].append(sample)
    measured = []
    for workload in selected:
        samples = samples_by_name[workload["name"]]
        signatures = {sample.get("counts_signature") for sample in samples if sample.get("ok")}
        valid = all(
            sample.get("ok")
            and sample.get("counts_total") == workload["shots"]
            and sample.get("selected_backend") == "local-statevector"
            for sample in samples
        )
        typed_refusal = bool(samples) and all(
            not sample.get("ok")
            and isinstance(sample.get("error"), dict)
            and sample["error"].get("kind") == "backend_unavailable"
            for sample in samples
        )
        measured.append({
            "name": workload["name"],
            "scope": "cold_cli_process_wall",
            "required_for_cpu_cold": workload.get("required_for_cpu_cold", True),
            "typed_refusal": typed_refusal,
            "qubits": workload["qubits"],
            "depth": workload["depth"],
            "shots": workload["shots"],
            "seed": workload["seed"],
            "precision": workload["precision"],
            "threads": "QRT_SIM_THREADS unset; runtime default",
            "memory_cap_mb": workload["memory_cap_mb"],
            "circuit_hash": workload["plan"].get("input_hash"),
            "circuit_hash_sha256": workload["qasm_sha256"],
            "plan_hash": workload["plan"].get("plan_hash"),
            "warmup": warmups[workload["name"]],
            "stats": stats([sample["seconds"] for sample in samples]),
            "deterministic_counts": len(signatures) == 1 and bool(signatures),
            "counts_signature": next(iter(signatures)) if len(signatures) == 1 else None,
            "counts_valid": valid,
            "errors": errors[workload["name"]],
            "samples": samples,
        })
    return {
        "scope": "cold_cli",
        "description": "Each sample is a fresh OS process; wall time includes startup, parse, plan, execute and JSON serialization.",
        "interleaved_rounds": True,
        "rounds": max_repeats,
        "workloads": measured,
    }


def measure_cli_startup(repeats: int = 8) -> dict:
    run([str(CLI), "--version"], timeout=30)
    samples = []
    for _ in range(repeats):
        result = run([str(CLI), "--version"], timeout=30)
        samples.append(result["duration_seconds"])
    return {
        "scope": "cold_cli_startup",
        "command": "qrt --version",
        "stats": stats(samples),
    }


def measure_warm_inprocess(workdir: Path) -> dict:
    output = RAW_DIR / "inprocess_quick.json"
    cwd = workdir / "inprocess_cwd"
    cwd.mkdir(parents=True, exist_ok=True)
    result = run([
        str(CLI), "--json", "benchmark", "--suite", "quick", "--output", str(output),
    ], timeout=1800, cwd=cwd)
    record = {
        "scope": "warm_in_process",
        "description": "One release process runs the built-in suite with its own warmups; includes in-process planner, kernels, sampling and Bell/adaptive paths.",
        "command": result["command"],
        "exit_code": result["exit_code"],
        "duration_seconds": result["duration_seconds"],
    }
    if result["exit_code"] != 0:
        record.update(write_log("inprocess_benchmark", result))
        record["ok"] = False
        return record
    document = json.loads(output.read_text(encoding="utf-8"))
    summary = {}
    for run_record in document.get("runs", []):
        summary[run_record["name"]] = {
            "median_seconds": run_record.get("median_seconds"),
            "p95_seconds": run_record.get("p95_seconds"),
            "samples_seconds": run_record.get("samples_seconds"),
            "config": run_record.get("config"),
            "category": run_record.get("category"),
        }
    record.update({
        "ok": True,
        "artifact": str(output.relative_to(ROOT)).replace(os.sep, "/"),
        "artifact_sha256": sha256_file(output),
        "environment": document.get("environment"),
        "runs": summary,
    })
    return record


def measure_kernels(workdir: Path, profile: str) -> dict:
    env = os.environ.copy()
    env["QRT_SIM_THREADS"] = "1"
    features = run([str(CPU_BENCH), "--mode", "features"], timeout=60, env=env)
    features_doc = parse_json_output(features)
    qubits = [20, 24] if profile == "quick" else [16, 20, 24]
    repeats = 5 if profile == "quick" else 7
    rows = []
    repeat_checks: dict[str, bool] = {}
    checksums: dict[str, dict[str, str]] = {}
    for qubit_count in qubits:
        for gate in ("1q", "2q"):
            key = f"{qubit_count}q_{gate}"
            checksums[key] = {}
            for kernel in ("scalar", "sse2", "avx2", "asm_sse2", "optimized"):
                result = run([
                    str(CPU_BENCH), "--mode", "bench", "--qubits", str(qubit_count),
                    "--gate", gate, "--kernel", kernel, "--repeats", str(repeats), "--seed", "42",
                ], timeout=300, env=env)
                document = parse_json_output(result)
                row = {
                    "scope": "kernel_only",
                    "qubits": qubit_count,
                    "gate": gate,
                    "kernel": kernel,
                    "threads": 1,
                    "repeats": repeats,
                    "exit_code": result["exit_code"],
                }
                if result["exit_code"] == 0 and document:
                    row.update({
                        "ok": True,
                        "median_ms": document.get("median_ms"),
                        "min_ms": document.get("min_ms"),
                        "timings_ms": document.get("timings_ms"),
                        "checksum": str(document.get("checksum")),
                        "dispatch": document.get("dispatch"),
                    })
                    checksums[key][kernel] = str(document.get("checksum"))
                else:
                    row.update({"ok": False, "error": result["stderr"][-500:]})
                rows.append(row)
            repeated = run([
                str(CPU_BENCH), "--mode", "bench", "--qubits", str(qubit_count),
                "--gate", gate, "--kernel", "optimized", "--repeats", str(repeats), "--seed", "42",
            ], timeout=300, env=env)
            repeated_doc = parse_json_output(repeated)
            repeat_checks[key] = bool(
                repeated_doc
                and repeated_doc.get("checksum") is not None
                and str(repeated_doc.get("checksum")) == checksums[key].get("optimized")
            )
    consistency = repeat_checks
    return {
        "scope": "kernel_only",
        "description": "Release cpu_bench example; timings are internal single-thread gate-application regions with one built-in warmup.",
        "thread_env": "QRT_SIM_THREADS=1",
        "features": features_doc,
        "checksum_consistent": consistency,
        "rows": rows,
    }


def measure_planner(workloads: list[dict]) -> dict:
    selected = [workload for workload in workloads if workload["name"] in {"planner_bell_2q", "layered_8q"}]
    rows = []
    for workload in selected:
        run([
            str(CLI), "--json", "--no-store", "plan", str(workload["path"]),
            "--shots", str(workload["shots"]), "--seed", "42",
        ], timeout=120)
        samples = []
        for _ in range(workload["repeats"]):
            result = run([
                str(CLI), "--json", "--no-store", "plan", str(workload["path"]),
                "--shots", str(workload["shots"]), "--seed", "42",
            ], timeout=120)
            document = parse_json_output(result)
            plan = ((document or {}).get("data") or {}).get("plan") or {}
            ok = bool(document and document.get("ok"))
            samples.append({
                "seconds": result["duration_seconds"],
                "ok": ok,
                "plan_hash": ((document or {}).get("data", {}).get("plan_hash")),
                "input_hash": plan.get("input_hash"),
                "request_fingerprint": plan.get("request_fingerprint"),
                "created_unix": plan.get("created_unix"),
            })
        identities = {
            (sample["input_hash"], sample["request_fingerprint"])
            for sample in samples if sample["ok"]
        }
        rows.append({
            "name": workload["name"],
            "scope": "cold_cli_plan",
            "shots": workload["shots"],
            "seed": 42,
            "circuit_hash": workload["plan"].get("input_hash"),
            "plan_hash_is_time_bound": True,
            "identity_stable": len(identities) == 1 and bool(identities),
            "plan_hashes": [sample["plan_hash"] for sample in samples],
            "identity_hashes": [
                {"input_hash": sample["input_hash"], "request_fingerprint": sample["request_fingerprint"]}
                for sample in samples
            ],
            "all_ok": all(sample["ok"] for sample in samples),
            "stats": stats([sample["seconds"] for sample in samples]),
        })
    return {
        "scope": "planner",
        "description": "Cold CLI plan wall time; pure planning, no jobs or provider calls.",
        "workloads": rows,
    }


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def request(port: int, method: str, path: str, body: dict | None = None):
    data = None if body is None else json.dumps(body).encode()
    request_object = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    try:
        with urllib.request.urlopen(request_object, timeout=10) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        payload = error.read()
        try:
            return error.code, json.loads(payload)
        except Exception:  # noqa: BLE001
            return error.code, {"raw": payload[:300].decode("utf-8", "replace")}


def wait_ready(port: int, process: subprocess.Popen, timeout: float = 30) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            raise RuntimeError("service exited before readiness")
        try:
            status, document = request(port, "GET", "/healthz")
            if status == 200 and document.get("ok"):
                return
        except (urllib.error.URLError, ConnectionError, TimeoutError, json.JSONDecodeError):
            pass
        time.sleep(0.1)
    raise RuntimeError("service readiness timeout")


def measure_service(workdir: Path, bell_path: Path, repeats: int = 5) -> dict:
    port = free_port()
    store = workdir / "service_jobs.sqlite"
    started = time.perf_counter()
    process = subprocess.Popen(
        [
            str(CLI), "--store", str(store), "serve", "--listen", f"127.0.0.1:{port}",
            "--workers", "2", "--json",
        ],
        cwd=str(ROOT), stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8", errors="replace",
    )
    samples = []
    try:
        wait_ready(port, process)
        cold_start = time.perf_counter() - started
        bell = bell_path.read_text(encoding="utf-8")

        def one_job() -> dict:
            begin = time.perf_counter()
            status, submitted = request(
                port, "POST", "/v1/jobs",
                {"qasm": bell, "shots": 1000, "seed": 42},
            )
            if status != 202 or not submitted.get("ok"):
                return {"ok": False, "error": submitted, "seconds": time.perf_counter() - begin}
            job_id = submitted["data"]["job_id"]
            deadline = time.time() + 30
            record = None
            while time.time() < deadline:
                status, fetched = request(port, "GET", f"/v1/jobs/{job_id}")
                if status == 200 and fetched.get("ok"):
                    record = fetched["data"]
                    if record.get("state") in {"succeeded", "failed", "cancelled", "timed_out", "reconciled"}:
                        break
                time.sleep(0.02)
            elapsed = time.perf_counter() - begin
            if not record or record.get("state") != "succeeded":
                return {"ok": False, "state": (record or {}).get("state"), "seconds": elapsed}
            counts = ((record.get("result") or {}).get("counts") or {}).get("counts") or {}
            return {
                "ok": True,
                "seconds": elapsed,
                "job_id": job_id,
                "counts_total": sum(counts.values()),
                "counts": counts,
            }

        one_job()
        for _ in range(repeats):
            samples.append(one_job())
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
    good = [sample["seconds"] for sample in samples if sample.get("ok")]
    return {
        "scope": "loopback_service",
        "description": "Release qrt serve; warm server submit-to-terminal wall time, 2q Bell, durable SQLite store.",
        "cold_start_seconds": cold_start if "cold_start" in locals() else None,
        "workers": 2,
        "shots": 1000,
        "seed": 42,
        "stats": stats(good),
        "valid_jobs": len(good),
        "total_jobs": len(samples),
        "samples": samples,
        "ok": len(good) == len(samples) and bool(samples),
    }


def gpu_available() -> bool:
    return CLI.is_file() and gpu_facts().get("available", False) and TOOLS.exists()


def measure_gpu_bridge(workloads: list[dict], profile: str) -> dict:
    facts = gpu_facts()
    if not facts.get("available") or not TOOLS.exists():
        return {
            "scope": "gpu_bridge_end_to_end",
            "available": False,
            "detail": facts.get("detail") or "GPU tool environment unavailable",
            "ok": False,
        }
    selected = [workload for workload in workloads if workload["name"] in {"layered_8q", "layered_12q", "layered_16q", "layered_20q", "layered_23q"}]
    repeats = {"layered_8q": 2, "layered_12q": 2, "layered_16q": 1, "layered_20q": 1, "layered_23q": 1}
    rows = []
    for workload in selected:
        if workload["qubits"] >= 23:
            shots = 10
            cap = 512
        else:
            shots = 100
            cap = 2048
        gpu_workload = dict(workload)
        gpu_workload["memory_cap_mb"] = cap
        warm_gpu = run_cli_sample(gpu_workload, backend="local-gpu-statevector", shots=shots)
        warm_cpu = run_cli_sample(gpu_workload, backend="local-statevector", shots=shots)
        gpu_runs = []
        for _ in range(repeats.get(workload["name"], 1)):
            gpu_runs.append(run_cli_sample(gpu_workload, backend="local-gpu-statevector", shots=shots))
        cpu_runs = []
        for _ in range(repeats.get(workload["name"], 1)):
            cpu_runs.append(run_cli_sample(gpu_workload, backend="local-statevector", shots=shots))
        gpu_good = [sample["seconds"] for sample in gpu_runs if sample.get("ok")]
        cpu_good = [sample["seconds"] for sample in cpu_runs if sample.get("ok")]
        rows.append({
            "name": workload["name"],
            "scope": "gpu_bridge_end_to_end",
            "qubits": workload["qubits"],
            "depth": workload["depth"],
            "shots": shots,
            "seed": 42,
            "precision": "f64",
            "memory_cap_mb": cap,
            "circuit_hash": workload["plan"].get("input_hash"),
            "warmup": {
                "gpu": {key: warm_gpu.get(key) for key in ("ok", "seconds", "selected_backend")},
                "cpu": {key: warm_cpu.get(key) for key in ("ok", "seconds", "selected_backend")},
            },
            "gpu": stats(gpu_good),
            "cpu_companion": stats(cpu_good),
            "gpu_selected_backend": [sample.get("selected_backend") for sample in gpu_runs],
            "cpu_selected_backend": [sample.get("selected_backend") for sample in cpu_runs],
            "counts_valid": all(
                sample.get("counts_total") == shots
                and sample.get("selected_backend") == "local-gpu-statevector"
                for sample in gpu_runs if sample.get("ok")
            ) and len(gpu_good) == len(gpu_runs),
            "samples": {"gpu": gpu_runs, "cpu": cpu_runs},
        })
    refusals = []
    workload_24 = next((workload for workload in workloads if workload["name"] == "layered_24q"), None)
    if workload_24 is not None:
        refusal_workload = dict(workload_24)
        refusal_workload["memory_cap_mb"] = 512
        refusal = run_cli_sample(refusal_workload, backend="local-gpu-statevector", shots=10)
        refusals.append({
            "name": "layered_24q",
            "qubits": 24,
            "shots": 10,
            "typed_refusal": bool(
                not refusal.get("ok")
                and isinstance(refusal.get("error"), dict)
                and refusal["error"].get("kind") == "backend_unavailable"
            ),
            "error": refusal.get("error"),
        })
    return {
        "scope": "gpu_bridge_end_to_end",
        "available": True,
        "device": facts.get("nvidia_smi"),
        "description": "Explicit local-gpu-statevector; each CLI sample starts a new CuPy worker process and includes bridge startup/transfer.",
        "rows": rows,
        "refusals": refusals,
        "ok": bool(rows) and all(row["counts_valid"] for row in rows) and all(item["typed_refusal"] for item in refusals),
    }


def protocol_document(workloads: list[dict], profile: str) -> dict:
    return {
        "schema": "qrt-hr03-protocol/1",
        "profile": profile,
        "seed": 42,
        "seed_sets": [42, 1234, 20261128],
        "precision": "f64",
        "shots": {"cold_cpu": 1000, "cold_24q": 100, "gpu_bridge": 100, "gpu_24q": 10, "service": 1000},
        "warmups": "one per cold workload and one service job",
        "repeats": {workload["name"]: workload["repeats"] for workload in workloads},
        "interleaving": "cold CLI rounds execute one sample per workload per round; planner samples are repeated per workload",
        "threads": {
            "cold_cli": "runtime default; QRT_SIM_THREADS unset",
            "kernel_only": "QRT_SIM_THREADS=1",
            "service": "server workers=2",
        },
        "memory_caps_mb": {
            "statevector_8_12q": 256,
            "statevector_16q": 512,
            "statevector_20q": 512,
            "statevector_24q": 1024,
            "gpu_bridge": 2048,
            "gpu_24q": 4096,
        },
        "timeouts_seconds": {"cli_run": 300, "cold_plan": 120, "service_job": 30, "kernel": 300},
        "circuit_hash_method": "semantic qrt plan input_hash plus SHA256 of canonical QASM text",
        "workload_families": {
            "calibration": ["cli_startup", "kernel_modes_scalar_sse2_avx2_asm"],
            "train": ["layered_8q", "layered_12q", "gpu_layered_8q", "gpu_layered_12q"],
            "validation": ["layered_16q", "layered_20q", "planner_bell_2q", "service_bell_2q"],
            "holdout": ["layered_24q", "stabilizer_ghz_100q", "gpu_layered_16q", "gpu_layered_20q"],
            "cpu": ["layered_8q", "layered_12q", "layered_16q", "layered_20q", "layered_24q", "kernel_modes"],
            "gpu": ["gpu_layered_8q", "gpu_layered_12q", "gpu_layered_16q", "gpu_layered_20q"],
            "planner": ["planner_bell_2q", "planner_20_plans_warm"],
            "service": ["service_bell_2q"],
        },
        "bounded_resources": True,
        "oom_preflight": "state bytes = 16 * 2^n compared with explicit CLI memory caps before each run",
        "no_host_tuning": True,
    }


def summarize(curated: dict) -> dict:
    cold = {}
    for row in curated["cold_cli"]["workloads"]:
        cold[row["name"]] = {
            "p50_seconds": row["stats"]["p50_seconds"],
            "p95_seconds": row["stats"]["p95_seconds"],
            "samples": row["stats"]["samples"],
        }
    warm = {}
    for name, value in curated["warm_inprocess"].get("runs", {}).items():
        warm[name] = {
            "median_seconds": value.get("median_seconds"),
            "p95_seconds": value.get("p95_seconds"),
        }
    kernel = {}
    for row in curated["kernel_only"]["rows"]:
        if row.get("ok"):
            kernel[f"{row['qubits']}q_{row['gate']}_{row['kernel']}"] = row.get("median_ms")
    planner = {}
    for row in curated["planner"]["workloads"]:
        planner[row["name"]] = {
            "p50_seconds": row["stats"]["p50_seconds"],
            "p95_seconds": row["stats"]["p95_seconds"],
        }
    gpu = {}
    for row in curated["gpu_bridge"].get("rows", []):
        gpu[row["name"]] = {
            "gpu_p50_seconds": row["gpu"]["p50_seconds"],
            "gpu_p95_seconds": row["gpu"]["p95_seconds"],
            "cpu_companion_p50_seconds": row["cpu_companion"]["p50_seconds"],
        }
    return {
        "cold_cli": cold,
        "cli_startup": curated["cli_startup"]["stats"],
        "warm_inprocess": warm,
        "kernel_modes": kernel,
        "planner": planner,
        "service": curated["service"]["stats"],
        "gpu_bridge": gpu,
    }


def checks_document(curated: dict, historical_unchanged: bool) -> dict:
    cold_rows = [
        row for row in curated["cold_cli"]["workloads"]
        if row.get("required_for_cpu_cold", True)
    ]
    cold_ok = all(
        row["counts_valid"] and row["deterministic_counts"]
        for row in cold_rows
    )
    cold_refusal_ok = any(
        row.get("typed_refusal") for row in curated["cold_cli"]["workloads"]
        if not row.get("required_for_cpu_cold", True)
    ) or not any(
        not row.get("required_for_cpu_cold", True)
        for row in curated["cold_cli"]["workloads"]
    )
    kernel_ok = all(curated["kernel_only"]["checksum_consistent"].values())
    planner_ok = all(row["all_ok"] and row["identity_stable"] for row in curated["planner"]["workloads"])
    service_ok = bool(curated["service"]["ok"])
    gpu_ok = bool(curated["gpu_bridge"].get("ok"))
    gpu_required = bool(curated["gpu_bridge"].get("available"))
    return {
        "cold_cli_counts_valid_and_deterministic": cold_ok,
        "cold_cli_24q_typed_refusal": cold_refusal_ok,
        "kernel_checksums_consistent": kernel_ok,
        "planner_identity_stable": planner_ok,
        "warm_benchmark_completed": bool(curated["warm_inprocess"].get("ok")),
        "service_jobs_succeeded": service_ok,
        "gpu_executed_without_fallback": gpu_ok if gpu_required else None,
        "historical_reports_unchanged": historical_unchanged,
        "scopes_present": sorted([
            "cold_cli", "warm_inprocess", "kernel_only", "service", "gpu_bridge", "planner",
        ]),
    }


def fmt(value, digits: int = 6, suffix: str = " s") -> str:
    if value is None:
        return "n/a"
    try:
        return f"{float(value):.{digits}f}{suffix}"
    except (TypeError, ValueError):
        return "n/a"


def render_markdown(curated: dict) -> str:
    env = curated["environment"]
    checks = curated["checks"]
    lines = [
        "# HR03 Baseline and Workload Protocol",
        "",
        f"Generated (UTC): {curated['generated_utc']}",
        f"Status: **{curated['status']}**",
        "",
        "This is a current-tree foundation baseline. It does not optimize code and does not",
        "replace or rewrite historical reports.",
        "",
        "## Environment and provenance",
        "",
        "| Item | Value |",
        "|---|---|",
        f"| Git HEAD | `{env['source']['git_commit']}` (dirty={env['source']['git_dirty']}) |",
        f"| Code tree hash | `{env['source']['code_tree_hash']}` ({env['source']['code_tree_files']} files) |",
        f"| OS / arch | {env['host']['platform']} / {env['host']['machine']} |",
        f"| CPU | {env['host'].get('cpu_model') or 'unknown'}; {env['host']['logical_cpus']} logical CPUs |",
        f"| Memory | {env['host'].get('memory_bytes')} bytes total |",
        f"| GPU | {env['host'].get('gpu', {}).get('nvidia_smi') or 'not available'} |",
        f"| Rust | {env['toolchain']['rustc']} |",
        f"| Python | {env['toolchain']['python']} |",
        "",
        "## Protocol",
        "",
        f"- Protocol hash: `{curated['protocol_hash']}`",
        f"- Seed: {curated['protocol']['seed']}; precision: {curated['protocol']['precision']}",
        f"- Historical guard unchanged: {checks['historical_reports_unchanged']}",
        f"- Circuit hash method: {curated['protocol']['circuit_hash_method']}",
        f"- Interleaving: {curated['protocol']['interleaving']}",
        "",
        "## Cold CLI (fresh process, wall time)",
        "",
        "| Workload | Qubits | Shots | p50 | p95 | n | Deterministic |",
        "|---|---:|---:|---:|---:|---:|---|",
    ]
    for row in curated["cold_cli"]["workloads"]:
        lines.append(
            f"| {row['name']} | {row['qubits']} | {row['shots']} | "
            f"{fmt(row['stats']['p50_seconds'])} | {fmt(row['stats']['p95_seconds'])} | "
            f"{row['stats']['samples']} | {row['deterministic_counts']} |"
        )
    startup = curated["cli_startup"]["stats"]
    lines += [
        "",
        f"CLI startup (`qrt --version`): p50 {fmt(startup['p50_seconds'])}, p95 {fmt(startup['p95_seconds'])} (n={startup['samples']}).",
        "",
        "## Warm in-process release suite",
        "",
        "| Workload | Median | p95 |",
        "|---|---:|---:|",
    ]
    for name, value in curated["warm_inprocess"].get("runs", {}).items():
        lines.append(
            f"| {name} | {fmt(value.get('median_seconds'))} | {fmt(value.get('p95_seconds'))} |"
        )
    lines += [
        "",
        "## Kernel-only (single thread, release example)",
        "",
        "| Qubits | Gate | Kernel | Median |",
        "|---:|---|---|---:|",
    ]
    for row in curated["kernel_only"]["rows"]:
        if row.get("ok"):
            lines.append(f"| {row['qubits']} | {row['gate']} | {row['kernel']} | {fmt(row['median_ms'], suffix=' ms')} |")
    lines += [
        "",
        "Optimized-kernel repeat checksum stable: " + json.dumps(curated["kernel_only"]["checksum_consistent"], sort_keys=True),
        "",
        "## Planner",
        "",
        "| Workload | p50 | p95 | Stable identity |",
        "|---|---:|---:|---|",
    ]
    for row in curated["planner"]["workloads"]:
        lines.append(
            f"| {row['name']} | {fmt(row['stats']['p50_seconds'])} | "
            f"{fmt(row['stats']['p95_seconds'])} | {row['identity_stable']} |"
        )
    lines.append(
        "\nPlan hashes include `created_unix` and are intentionally time-bound; stability is checked on "
        "the semantic input hash and request fingerprint instead."
    )
    planner_warm = curated["warm_inprocess"].get("runs", {}).get("planner_20_plans")
    if planner_warm:
        lines.append(
            f"\nWarm in-process `planner_20_plans`: median {fmt(planner_warm.get('median_seconds'))}, "
            f"p95 {fmt(planner_warm.get('p95_seconds'))}."
        )
    lines += [
        "",
        "## Loopback service",
        "",
        f"- Cold server start: {fmt(curated['service'].get('cold_start_seconds'))}",
        f"- Warm Bell job submit-to-terminal: p50 {fmt(curated['service']['stats']['p50_seconds'])}, "
        f"p95 {fmt(curated['service']['stats']['p95_seconds'])}, n={curated['service']['stats']['samples']}, "
        f"valid={curated['service']['valid_jobs']}/{curated['service']['total_jobs']}.",
        "",
        "## GPU bridge baseline",
        "",
    ]
    if curated["gpu_bridge"].get("available"):
        lines += [
            f"Device: {curated['gpu_bridge'].get('device')}",
            "",
            "| Workload | Shots | GPU p50 | GPU p95 | CPU companion p50 | Counts valid |",
            "|---|---:|---:|---:|---:|---|",
        ]
        for row in curated["gpu_bridge"].get("rows", []):
            lines.append(
                f"| {row['name']} | {row['shots']} | {fmt(row['gpu']['p50_seconds'])} | "
                f"{fmt(row['gpu']['p95_seconds'])} | {fmt(row['cpu_companion']['p50_seconds'])} | "
                f"{row['counts_valid']} |"
            )
        lines.append(
            "\nThe GPU scope includes process startup, CUDA context, transfer and serialization. "
            "24q non-Clifford state-vector requests are refused before allocation by the default "
            "512 MiB local state cap; the warm suite covers 100q Clifford stabilizer separately."
        )
    else:
        lines.append(f"GPU unavailable: {curated['gpu_bridge'].get('detail')}")
    lines += [
        "",
        "## Checks",
        "",
        "| Check | Result |",
        "|---|---|",
    ]
    for name, value in checks.items():
        if name == "scopes_present":
            continue
        lines.append(f"| {name} | {value} |")
    lines += [
        "",
        "## Limitations",
        "",
        "- One physical Windows laptop host; no host power/frequency pinning or global tuning.",
        "- Sample counts are bounded and p95 is descriptive, not a high-confidence tail estimate.",
        "- Cold CLI includes process startup; kernel-only timings exclude process startup but include the example's own overhead.",
        "- GPU bridge evidence is actual local CuPy execution, not a persistent-worker or kernel-only claim.",
        "- Historical v1/E05 reports remain byte-preserved and are not used as the HR03 baseline.",
        "",
        "## Reproduction",
        "",
        "```powershell",
        "python tests/bench/hr1_baseline.py --profile quick",
        "```",
        "",
        "Raw evidence: `artifacts/benchmarks/hr1_baseline/raw/hr03_raw.json`.",
        "",
    ]
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--profile", choices=["quick", "full"], default="quick")
    args = parser.parse_args()
    REPORTS.mkdir(parents=True, exist_ok=True)
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    history_before = historical_hashes()
    started = time.perf_counter()
    builds = ensure_builds()
    if not CLI.is_file() or not CPU_BENCH.is_file():
        raise SystemExit("release binaries are missing after build")
    code_hash, code_files = code_tree_hash()
    git_head = run(["git", "rev-parse", "HEAD"], timeout=30)["stdout"].strip() or None
    git_status = run(["git", "status", "--porcelain"], timeout=30)["stdout"]
    environment = {
        "generated_utc": utc_now(),
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "processor": platform.processor(),
            "cpu_model": cpu_name(),
            "logical_cpus": os.cpu_count(),
            "memory_bytes": memory_facts().get("total_bytes"),
            "available_memory_bytes": memory_facts().get("available_bytes"),
            "gpu": gpu_facts(),
        },
        "toolchain": tool_versions(),
        "source": {
            "git_commit": git_head,
            "git_dirty": bool(git_status.strip()),
            "git_status_entries": len([line for line in git_status.splitlines() if line.strip()]),
            "code_tree_hash": code_hash,
            "code_tree_files": code_files,
            "script_sha256": sha256_file(Path(__file__)),
            "harness_ledger_sha256": sha256_file(ROOT / "harness" / "tasks_hr1.json"),
        },
        "builds": builds,
    }
    with tempfile.TemporaryDirectory(prefix="hr1-baseline-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        workdir = Path(temp)
        workloads = build_workloads(workdir, args.profile)
        cold = measure_cold_cli(workloads)
        startup = measure_cli_startup()
        warm = measure_warm_inprocess(workdir)
        kernels = measure_kernels(workdir, args.profile)
        planner = measure_planner(workloads)
        bell_path = next(workload["path"] for workload in workloads if workload["name"] == "planner_bell_2q")
        service = measure_service(workdir, bell_path)
        gpu = measure_gpu_bridge(workloads, args.profile)
        protocol = protocol_document(workloads, args.profile)
        curated = {
            "schema": "qrt-hr03-baseline/1",
            "generated_utc": utc_now(),
            "status": "IN_PROGRESS",
            "profile": args.profile,
            "environment": environment,
            "protocol": protocol,
            "protocol_hash": sha256_text(json.dumps(protocol, sort_keys=True, separators=(",", ":"))),
            "workloads": [
                {
                    key: value for key, value in workload.items() if key != "path"
                }
                for workload in workloads
            ],
            "cold_cli": cold,
            "cli_startup": startup,
            "warm_inprocess": warm,
            "kernel_only": kernels,
            "planner": planner,
            "service": service,
            "gpu_bridge": gpu,
            "historical_guard": {"before": history_before, "after": historical_hashes()},
            "duration_seconds": round(time.perf_counter() - started, 3),
        }
        curated["historical_guard"]["unchanged"] = (
            curated["historical_guard"]["before"] == curated["historical_guard"]["after"]
        )
        curated["checks"] = checks_document(curated, curated["historical_guard"]["unchanged"])
        curated["summary_metrics"] = summarize(curated)
        required = [
            curated["checks"]["cold_cli_counts_valid_and_deterministic"],
            curated["checks"]["cold_cli_24q_typed_refusal"],
            curated["checks"]["kernel_checksums_consistent"],
            curated["checks"]["planner_identity_stable"],
            curated["checks"]["warm_benchmark_completed"],
            curated["checks"]["service_jobs_succeeded"],
            curated["checks"]["historical_reports_unchanged"],
        ]
        if curated["gpu_bridge"].get("available"):
            required.append(bool(curated["gpu_bridge"].get("ok")))
        curated["status"] = "PASS" if all(required) else (
            "ENV_BLOCKED" if curated["gpu_bridge"].get("available") is False else "FAIL"
        )
        curated["blockers"] = [] if curated["status"] == "PASS" else [
            "GPU bridge unavailable" if curated["gpu_bridge"].get("available") is False else
            "one or more required baseline checks failed"
        ]
        curated = sanitize_value(curated)
        raw = sanitize_value({
            "schema": "qrt-hr03-raw/1",
            "generated_utc": curated["generated_utc"],
            "profile": args.profile,
            "environment": curated["environment"],
            "protocol": curated["protocol"],
            "protocol_hash": curated["protocol_hash"],
            "workloads": curated["workloads"],
            "cold_cli": curated["cold_cli"],
            "cli_startup": curated["cli_startup"],
            "warm_inprocess": curated["warm_inprocess"],
            "kernel_only": curated["kernel_only"],
            "planner": curated["planner"],
            "service": curated["service"],
            "gpu_bridge": curated["gpu_bridge"],
            "historical_guard": curated["historical_guard"],
            "checks": curated["checks"],
            "status": curated["status"],
        })
        RAW_PATH.write_text(json.dumps(raw, indent=2) + "\n", encoding="utf-8")
        CURATED_PATH.write_text(json.dumps(curated, indent=2) + "\n", encoding="utf-8")
        REPORT_PATH.write_text(render_markdown(curated), encoding="utf-8", newline="\n")
    print(json.dumps({
        "ok": curated["status"] == "PASS",
        "status": curated["status"],
        "artifact": str(CURATED_PATH.relative_to(ROOT)),
        "raw": str(RAW_PATH.relative_to(ROOT)),
        "report": str(REPORT_PATH.relative_to(ROOT)),
        "checks": curated["checks"],
        "blockers": curated["blockers"],
    }, indent=2, sort_keys=True))
    return 0 if curated["status"] == "PASS" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except SystemExit:
        raise
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
