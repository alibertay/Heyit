#!/usr/bin/env python3
"""E05 final benchmark and scientific-certification runner.

This script executes real local workloads on the working tree, preserves the
historical v1 measurements separately, validates declared thresholds, compares
the current release build with the historical baseline, and writes raw JSON plus
a generated report. Nothing is uploaded, no provider credential is read and no
live/paid resource is used.
"""
from __future__ import annotations

import hashlib
import importlib.metadata as metadata
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
FINAL = ROOT / "artifacts" / "benchmarks" / "final_v2"
RAW = FINAL / "raw"
SUMMARY = FINAL / "summary"
LOGS = FINAL / "logs"
HIST = FINAL / "historical"
REPORTS = ROOT / "artifacts" / "reports"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
CLI_REL = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
CLI_DBG = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
QRTD_REL = ROOT / "target" / "release" / ("qrtd.exe" if os.name == "nt" else "qrtd")
THRESHOLDS = ROOT / "tests" / "bench" / "thresholds_v2.json"
REPORT_PATH = ROOT / "docs" / "reports" / "FINAL_BENCHMARKS.md"
EVIDENCE_PATH = REPORTS / "e05_final_benchmarks.json"

EXCLUDED_DIRS = {
    ".git",
    "target",
    ".venv-tools",
    "artifacts",
    "dist",
    ".harness",
    ".mypy_cache",
    "__pycache__",
    ".pytest_cache",
    ".qrt",
    "node_modules",
}
CODE_ROOTS = {"crates", "python", "tests", "scripts", "harness", "examples", ".github"}
CODE_ROOT_FILES = {
    "Cargo.toml",
    "Cargo.lock",
    "pyproject.toml",
    "rust-toolchain.toml",
    "requirements-tools.lock",
    "LICENSE",
    "NOTICE",
    "README.md",
    "SECURITY.md",
    "CONTRIBUTING.md",
    "CODE_OF_CONDUCT.md",
    "AGENTS.md",
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def public_sanitize(value):
    """Neutralize owner-specific absolute paths in curated output."""
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ]
    if isinstance(value, str):
        text = value
        for old, new in replacements:
            text = text.replace(old, new)
        text = re.sub(r"[A-Za-z]:\\\\Users\\\\[^\\\\\s\"']+", "<home>", text)
        text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
        text = re.sub(
            r"(?:qrt|tmp)-(?:clean|parity|sdk|docs|hr\d*|release|security|mixture|qaoa|scenarios|advanced|product|cudaq)[A-Za-z0-9_-]*-[A-Za-z0-9]{6,}",
            "<tmp>",
            text,
        )
        return text
    if isinstance(value, list):
        return [public_sanitize(item) for item in value]
    if isinstance(value, dict):
        return {public_sanitize(str(key)): public_sanitize(item) for key, item in value.items()}
    return value


def canonical_tree_hash(include_docs: bool) -> tuple[str, int]:
    digest = hashlib.sha256()
    count = 0
    for current, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(directory for directory in dirs if directory not in EXCLUDED_DIRS)
        current_path = Path(current)
        relative_dir = current_path.relative_to(ROOT)
        if not include_docs and relative_dir.parts:
            if relative_dir.parts[0] not in CODE_ROOTS:
                continue
        for filename in sorted(files):
            if filename.endswith((".pyc", ".pyo")):
                continue
            path = current_path / filename
            relative = path.relative_to(ROOT)
            if not include_docs:
                if len(relative.parts) == 1 and relative.name not in CODE_ROOT_FILES:
                    continue
                if len(relative.parts) > 1 and relative.parts[0] not in CODE_ROOTS:
                    continue
            digest.update(relative.as_posix().encode("utf-8", errors="replace"))
            digest.update(b"\0")
            digest.update(sha256_file(path).encode("ascii"))
            digest.update(b"\n")
            count += 1
    return digest.hexdigest(), count


def runtime_tree_hash() -> tuple[str, int]:
    """Hash only runtime/product sources; test/tooling-only additions do not
    invalidate the measured runtime evidence."""
    roots = {"crates", "python", "examples", "benches"}
    root_files = {
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "pyproject.toml",
    }
    digest = hashlib.sha256()
    count = 0
    for current, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(directory for directory in dirs if directory not in EXCLUDED_DIRS)
        current_path = Path(current)
        relative_dir = current_path.relative_to(ROOT)
        if relative_dir.parts and relative_dir.parts[0] not in roots:
            continue
        for filename in sorted(files):
            if filename.endswith((".pyc", ".pyo")):
                continue
            path = current_path / filename
            relative = path.relative_to(ROOT)
            if len(relative.parts) == 1 and relative.name not in root_files:
                continue
            digest.update(relative.as_posix().encode("utf-8", errors="replace"))
            digest.update(b"\0")
            digest.update(sha256_file(path).encode("ascii"))
            digest.update(b"\n")
            count += 1
    return digest.hexdigest(), count


def run_capture(argv: list[str], timeout: int = 60) -> dict:
    try:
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
            "command": argv,
            "exit_code": completed.returncode,
            "stdout": completed.stdout,
            "stderr": completed.stderr,
        }
    except Exception as error:  # noqa: BLE001
        return {"command": argv, "exit_code": None, "stdout": "", "stderr": f"{type(error).__name__}: {error}"}


def package_version(name: str) -> str | None:
    try:
        return metadata.version(name)
    except metadata.PackageNotFoundError:
        return None


def environment_snapshot() -> dict:
    code_hash, code_count = canonical_tree_hash(include_docs=False)
    full_hash, full_count = canonical_tree_hash(include_docs=True)
    runtime_hash, runtime_count = runtime_tree_hash()
    git_head = run_capture(["git", "rev-parse", "HEAD"])
    git_status = run_capture(["git", "status", "--porcelain"])
    cpu_name = run_capture(
        ["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name"]
    ).get("stdout", "").strip()
    total_memory = run_capture(
        ["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory"]
    ).get("stdout", "").strip()
    try:
        import psutil

        memory_bytes = int(total_memory) if total_memory.isdigit() else psutil.virtual_memory().total
    except Exception:  # noqa: BLE001
        memory_bytes = int(total_memory) if total_memory.isdigit() else None
    nvidia = run_capture(
        ["nvidia-smi", "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader"],
        timeout=30,
    )
    status_lines = [line for line in git_status.get("stdout", "").splitlines() if line.strip()]
    return {
        "schema": "qrt-final-environment/1",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "processor": platform.processor(),
            "cpu_model": cpu_name or None,
            "logical_cpus": os.cpu_count(),
            "memory_bytes": memory_bytes,
            "gpu": {
                "nvidia_smi": nvidia.get("stdout", "").strip() or None,
                "exit_code": nvidia.get("exit_code"),
                "error": nvidia.get("stderr", "").strip() or None,
            },
        },
        "toolchain": {
            "python": sys.version,
            "python_executable": sys.executable,
            "rustc": run_capture(["rustc", "--version"]).get("stdout", "").strip(),
            "cargo": run_capture(["cargo", "--version"]).get("stdout", "").strip(),
            "packages": {
                name: package_version(name)
                for name in (
                    "numpy",
                    "scipy",
                    "psutil",
                    "qiskit",
                    "qiskit-aer",
                    "qiskit-ibm-runtime",
                    "amazon-braket-sdk",
                    "amazon-braket-default-simulator",
                    "boto3",
                    "botocore",
                    "stim",
                    "cupy-cuda13x",
                    "pyqir",
                )
            },
        },
        "source": {
            "git_head": git_head.get("stdout", "").strip() or None,
            "git_exit_code": git_head.get("exit_code"),
            "git_status_entries": len(status_lines),
            "git_status_porcelain": status_lines,
            "git_status_sha256": sha256_bytes(git_status.get("stdout", "").encode("utf-8")),
            "code_tree_hash_pre": code_hash,
            "code_tree_files_pre": code_count,
            "full_source_tree_hash_pre": full_hash,
            "full_source_tree_files_pre": full_count,
            "runtime_tree_hash_pre": runtime_hash,
            "runtime_tree_files_pre": runtime_count,
        },
        "notes": [
            "The working tree is uncommitted; the tree hashes above bind this run to the actual files.",
            "Laptop power/thermal state is uncontrolled and no host tuning or privilege change was made.",
            "No provider, cloud, paid job, credential or public network service was used.",
        ],
    }


def snapshot_history(environment: dict) -> dict:
    HIST.mkdir(parents=True, exist_ok=True)
    candidates = {
        "v1_quick.json": ROOT / "artifacts" / "benchmarks" / "raw" / "quick.json",
        "v1_oracle_full.json": REPORTS / "oracle_full.json",
        "v1_oracle_quick.json": REPORTS / "oracle_quick.json",
        "v1_certification.json": REPORTS / "certification.json",
        "pre_e05_oracle_v2.json": REPORTS / "oracle_v2.json",
        "pre_e05_cpu_competitive_v2.json": ROOT / "artifacts" / "benchmarks" / "raw" / "cpu_competitive_v2.json",
        "pre_e05_gpu_v2.json": ROOT / "artifacts" / "benchmarks" / "raw" / "gpu_v2.json",
        "pre_e05_cpu_dispatch.json": REPORTS / "cpu_dispatch.json",
        "pre_e05_cpu_scaling.json": REPORTS / "cpu_scaling.json",
        "pre_e05_stabilizer_perf.json": REPORTS / "stabilizer_perf.json",
        "pre_e05_distributed_tls_topology.json": REPORTS / "distributed_tls_topology.json",
        "pre_e05_gpu_parity.json": REPORTS / "gpu_parity.json",
        "pre_e05_adaptive_research_summary.json": REPORTS / "adaptive_research_summary.json",
    }
    copied = []
    skipped = []
    for name, source in candidates.items():
        target = HIST / name
        if not source.exists():
            skipped.append({"name": name, "reason": "source missing", "source": str(source.relative_to(ROOT))})
            continue
        if target.exists():
            skipped.append({"name": name, "reason": "already preserved", "source": str(source.relative_to(ROOT))})
            continue
        shutil.copy2(source, target)
        copied.append(
            {
                "name": name,
                "source": str(source.relative_to(ROOT)),
                "sha256": sha256_file(target),
                "bytes": target.stat().st_size,
            }
        )
    manifest = {
        "schema": "qrt-final-history/1",
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "policy": "Copy-once snapshot of evidence that predates the E05 final run. Existing snapshots are never overwritten.",
        "copied": copied,
        "skipped": skipped,
        "source_tree_hash": environment["source"]["full_source_tree_hash_pre"],
    }
    (HIST / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    return manifest


class Runner:
    def __init__(self) -> None:
        self.steps: list[dict] = []
        self.commands: list[dict] = []

    def run(
        self,
        name: str,
        argv: list[str],
        timeout: int,
        artifact_specs: list[tuple[Path, str]] | None = None,
        env: dict[str, str] | None = None,
    ) -> dict:
        artifact_specs = artifact_specs or []
        log_path = LOGS / f"{name}.log"
        log_path.parent.mkdir(parents=True, exist_ok=True)
        started = time.perf_counter()
        error = None
        exit_code = None
        try:
            with log_path.open("w", encoding="utf-8", errors="replace") as log:
                completed = subprocess.run(
                    argv,
                    cwd=str(ROOT),
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    timeout=timeout,
                    env=env,
                )
                exit_code = completed.returncode
        except subprocess.TimeoutExpired:
            error = f"timeout after {timeout}s"
        except Exception as caught:  # noqa: BLE001
            error = f"{type(caught).__name__}: {caught}"
        duration = time.perf_counter() - started
        artifacts = []
        missing = []
        for source, target_name in artifact_specs:
            if not source.exists():
                missing.append(str(source.relative_to(ROOT)))
                continue
            target = RAW / target_name
            target.parent.mkdir(parents=True, exist_ok=True)
            if source.resolve() != target.resolve():
                shutil.copy2(source, target)
            artifacts.append(
                {
                    "path": str(target.relative_to(ROOT)),
                    "sha256": sha256_file(target),
                    "bytes": target.stat().st_size,
                }
            )
        record = {
            "name": name,
            "command": argv,
            "exit_code": exit_code,
            "duration_seconds": round(duration, 3),
            "error": error,
            "log": str(log_path.relative_to(ROOT)),
            "log_sha256": sha256_file(log_path) if log_path.exists() else None,
            "artifacts": artifacts,
            "missing_artifacts": missing,
            "status": "PASS" if exit_code == 0 and error is None and not missing else "FAIL",
        }
        self.steps.append(record)
        self.commands.append(
            {
                "name": name,
                "command": " ".join(str(part) for part in argv),
                "exit_code": exit_code,
                "duration_seconds": record["duration_seconds"],
                "log_sha256": record["log_sha256"],
            }
        )
        print(f"[{record['status']}] {name} ({record['duration_seconds']:.1f}s)", flush=True)
        return record

    def capture_json(self, name: str, argv: list[str], timeout: int = 120) -> dict:
        record = run_capture(argv, timeout=timeout)
        target = RAW / f"{name}.json"
        target.parent.mkdir(parents=True, exist_ok=True)
        document = {
            "name": name,
            "command": argv,
            "exit_code": record["exit_code"],
            "stdout": record["stdout"],
            "stderr": record["stderr"],
        }
        target.write_text(json.dumps(document, indent=2), encoding="utf-8")
        return document


def load_json(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:  # noqa: BLE001
        return None


def threshold_checks(thresholds: dict) -> tuple[list[dict], dict]:
    checks: list[dict] = []

    def add(identifier: str, ok: bool, detail) -> None:
        checks.append({"id": identifier, "ok": bool(ok), "detail": detail})

    oracle = load_json(RAW / "oracle_v2.json") or {}
    add(
        "oracle-counts",
        oracle.get("counts", {}).get("unitary", 0) >= thresholds["oracle"]["min_unitary_cases"]
        and oracle.get("counts", {}).get("clifford", 0) >= thresholds["oracle"]["min_clifford_cases"]
        and oracle.get("counts", {}).get("dynamic", 0) >= thresholds["oracle"]["min_dynamic_cases"],
        oracle.get("counts"),
    )
    add(
        "oracle-numpy-qiskit-l2",
        oracle.get("max_phase_l2_numpy", 9e9) <= thresholds["oracle"]["max_phase_l2_numpy_qiskit"]
        and oracle.get("max_phase_l2_qiskit", 9e9) <= thresholds["oracle"]["max_phase_l2_numpy_qiskit"],
        {
            "numpy": oracle.get("max_phase_l2_numpy"),
            "qiskit": oracle.get("max_phase_l2_qiskit"),
            "limit": thresholds["oracle"]["max_phase_l2_numpy_qiskit"],
        },
    )
    add(
        "oracle-stim-l2",
        oracle.get("max_phase_l2_stim_complex64", 9e9) <= thresholds["oracle"]["max_phase_l2_stim_complex64"],
        {"value": oracle.get("max_phase_l2_stim_complex64"), "limit": thresholds["oracle"]["max_phase_l2_stim_complex64"]},
    )
    add(
        "oracle-dynamic-tvd",
        oracle.get("max_dynamic_tvd", 9e9) <= thresholds["oracle"]["max_dynamic_tvd"],
        {"value": oracle.get("max_dynamic_tvd"), "limit": thresholds["oracle"]["max_dynamic_tvd"]},
    )

    cudaq = load_json(RAW / "hr27_cudaq.json") or {}
    if cudaq.get("status") == "PASS":
        targets = cudaq.get("targets") or {}
        add(
            "cudaq-local-target",
            {"qpp-cpu", "nvidia"} <= set(targets)
            and all(
                target.get("fp64_target_notes")
                and target.get("counts_support_matches_native")
                for target in targets.values()
            ),
            {
                "status": cudaq.get("status"),
                "targets": sorted(targets),
                "bridge": cudaq.get("bridge"),
            },
        )
    else:
        add(
            "cudaq-local-target",
            cudaq.get("status") == "SKIPPED_ENV",
            {
                "status": cudaq.get("status", "MISSING"),
                "skipped_env": cudaq.get("status") == "SKIPPED_ENV",
                "reason": cudaq.get("reason"),
            },
        )

    scenarios = load_json(RAW / "hr27_planner_scenarios.json") or {}
    add(
        "planner-scenarios",
        scenarios.get("status") == "PASS"
        and scenarios.get("scenario_count", 0) >= thresholds["planner_scenarios"]["min_count"]
        and not scenarios.get("failure_count"),
        {
            "status": scenarios.get("status"),
            "scenario_count": scenarios.get("scenario_count"),
            "categories": scenarios.get("categories"),
            "failure_count": scenarios.get("failure_count"),
            "limit": thresholds["planner_scenarios"]["min_count"],
        },
    )
    cache = load_json(RAW / "hr10_plan_cache.json") or {}
    add(
        "planner-cache-addressed-regression",
        bool(cache)
        and all(cache.get("checks", {}).values())
        and cache.get("cache_stats", {}).get("after", {}).get("hits", 0) > 0,
        {
            "checks": cache.get("checks"),
            "hits": cache.get("cache_stats", {}).get("after", {}).get("hits"),
            "planner_20_plans": cache.get("comparisons", {}).get("planner_20_plans"),
        },
    )

    dispatch = load_json(RAW / "cpu_dispatch.json") or {}
    differential = dispatch.get("differential") or {}
    add(
        "cpu-dispatch-differential",
        bool(dispatch.get("pass")) and differential.get("max_abs_error", 9e9) <= thresholds["cpu_dispatch"]["max_abs_error_f64"],
        {
            "pass": dispatch.get("pass"),
            "max_abs_error": differential.get("max_abs_error"),
            "cases": differential.get("differential_cases"),
            "limit": thresholds["cpu_dispatch"]["max_abs_error_f64"],
        },
    )

    scaling = load_json(RAW / "cpu_scaling.json") or {}
    add(
        "cpu-scaling-parity",
        bool(scaling.get("pass")) and bool(scaling.get("checksum_consistent_across_threads")),
        {
            "pass": scaling.get("pass"),
            "checksum_consistent_across_threads": scaling.get("checksum_consistent_across_threads"),
            "rows": len(scaling.get("runs", [])),
        },
    )

    stabilizer = load_json(RAW / "stabilizer.json") or {}
    large = {entry.get("qubits"): entry for entry in stabilizer.get("large_cases", [])}
    required_qubits = thresholds["stabilizer"]["large_qubits"]
    large_ok = all(qubits in large and large[qubits].get("exit_code") == 0 for qubits in required_qubits)
    rss_ok = all(
        large.get(qubits, {}).get("peak_rss_bytes", 1 << 60) <= thresholds["stabilizer"]["max_peak_rss_bytes_1000q"]
        for qubits in (100, 1000)
        if qubits in large
    )
    median_1000 = ((large.get(1000) or {}).get("payload") or {}).get("median_ms")
    latency_ok = median_1000 is None or median_1000 <= thresholds["stabilizer"]["max_median_ms_1000q"]
    add(
        "stabilizer-tractable-large",
        bool(stabilizer.get("pass")) and large_ok and rss_ok and latency_ok,
        {
            "pass": stabilizer.get("pass"),
            "required_qubits": required_qubits,
            "qubits_present": sorted(large),
            "median_ms_1000q": median_1000,
            "peak_rss_1000q": (large.get(1000) or {}).get("peak_rss_bytes"),
            "rss_limit": thresholds["stabilizer"]["max_peak_rss_bytes_1000q"],
            "latency_limit_ms": thresholds["stabilizer"]["max_median_ms_1000q"],
        },
    )

    gpu = load_json(RAW / "gpu.json") or {}
    parity = gpu.get("parity") or {}
    device_note = parity.get("device_note") or ""
    add(
        "gpu-real-parity",
        bool(gpu.get("passed"))
        and parity.get("cases", 0) >= thresholds["gpu"]["parity_cases"]
        and parity.get("max_phase_l2", 9e9) <= thresholds["gpu"]["max_phase_l2_f64"]
        and parity.get("max_component_error", 9e9) <= thresholds["gpu"]["max_component_error"]
        and (not thresholds["gpu"]["require_nvidia_device_label"] or "NVIDIA" in device_note),
        {
            "passed": gpu.get("passed"),
            "cases": parity.get("cases"),
            "max_phase_l2": parity.get("max_phase_l2"),
            "max_component_error": parity.get("max_component_error"),
            "device_note": device_note,
        },
    )

    distributed = load_json(RAW / "distributed_tls.json") or {}
    results = distributed.get("results", [])
    add(
        "distributed-two-process-tls",
        bool(results) and all(item.get("status") == "PASS" for item in results),
        {
            "topology": (distributed.get("environment") or {}).get("topology"),
            "results": len(results),
            "physical_multi_host": (distributed.get("environment") or {}).get("physical_multi_host"),
        },
    )
    distributed_gpu = load_json(RAW / "distributed_gpu.json") or {}
    add(
        "distributed-gpu-routing",
        distributed_gpu.get("status") == "PASS"
        and distributed_gpu.get("gpu_available_on_host") is True
        and distributed_gpu.get("gpu_cpu_phase_aligned_l2", 9e9) <= thresholds["gpu"]["max_phase_l2_f64"],
        {
            "status": distributed_gpu.get("status"),
            "gpu_available": distributed_gpu.get("gpu_available_on_host"),
            "phase_l2": distributed_gpu.get("gpu_cpu_phase_aligned_l2"),
        },
    )

    providers = load_json(RAW / "providers_offline.json") or {}
    add(
        "providers-offline",
        bool(providers.get("ok")) and providers.get("failures") == 0 and providers.get("live_calls_made") is False,
        {
            "tests_run": providers.get("tests_run"),
            "failures": providers.get("failures"),
            "live_calls_made": providers.get("live_calls_made"),
        },
    )
    egress = load_json(RAW / "providers_egress.json") or {}
    add(
        "providers-no-egress",
        bool(egress.get("ok")),
        {"ok": egress.get("ok"), "checks": egress.get("checks")},
    )

    qir = load_json(RAW / "qir.json") or {}
    add("qir-subset", bool(qir.get("ok")), {"checks": qir.get("checks"), "failures": qir.get("failures")})

    advanced = load_json(RAW / "advanced_sim.json") or {}
    add(
        "advanced-aer-noise-mps",
        bool(advanced.get("ok")),
        {"checks": advanced.get("checks"), "failures": advanced.get("failures")},
    )

    adaptive = load_json(RAW / "adaptive_research_summary.json") or {}
    floors = adaptive.get("coverage_checks") or {}
    floor = min(floors.values()) if floors else 0.0
    noise_proxy = adaptive.get("noise_proxy") or {}
    add(
        "adaptive-coverage-and-proxy",
        floor >= thresholds["adaptive"]["min_coverage_floor"]
        and (noise_proxy.get("absolute_difference", 9e9) < thresholds["adaptive"]["noise_proxy_tolerance_max"]),
        {
            "coverage_floor": floor,
            "coverage_limit": thresholds["adaptive"]["min_coverage_floor"],
            "noise_proxy_delta": noise_proxy.get("absolute_difference"),
            "noise_proxy_tolerance": thresholds["adaptive"]["noise_proxy_tolerance_max"],
        },
    )

    docs = load_json(RAW / "docs_check.json") or {}
    add(
        "docs-commands-clean-env",
        docs.get("failures") == [] and bool(docs.get("stub", {}).get("ok")),
        {"failures": docs.get("failures"), "duration_seconds": docs.get("duration_seconds")},
    )

    required_steps = {
        step["name"]: step["status"] for step in steps_global if step["name"].startswith(("e2e-", "security-", "quality-"))
    }
    add("e2e-security-quality-steps", all(value == "PASS" for value in required_steps.values()), required_steps)
    return checks, {"required_steps": required_steps}


def historical_comparison() -> dict:
    historical = load_json(HIST / "v1_quick.json")
    current = load_json(RAW / "cli_suite_full.json")
    if not historical or not current:
        return {"status": "UNAVAILABLE", "reason": "historical v1 quick or current full suite missing", "rows": []}
    previous = {run.get("name"): run for run in historical.get("runs", [])}
    rows = []
    for run in current.get("runs", []):
        name = run.get("name")
        if name not in previous:
            continue
        old = previous[name]
        old_median = old.get("median_seconds")
        new_median = run.get("median_seconds")
        if not old_median or not new_median:
            continue
        ratio = new_median / old_median
        classification = "stable"
        if ratio > 1.10:
            classification = "regression"
        elif ratio < 0.90:
            classification = "improvement"
        rows.append(
            {
                "name": name,
                "historical_median_seconds": old_median,
                "current_median_seconds": new_median,
                "ratio": ratio,
                "classification": classification,
                "historical_p95_seconds": old.get("p95_seconds"),
                "current_p95_seconds": run.get("p95_seconds"),
            }
        )
    regressions = [row for row in rows if row["classification"] == "regression"]
    improvements = [row for row in rows if row["classification"] == "improvement"]
    return {
        "status": "MEASURED",
        "historical_artifact": str((HIST / "v1_quick.json").relative_to(ROOT)),
        "current_artifact": str((RAW / "cli_suite_full.json").relative_to(ROOT)),
        "rows": rows,
        "regressions": regressions,
        "improvements": improvements,
        "threshold_ratio": 1.10,
        "note": "Same benchmark harness and host family, but different commits, binaries and uncontrolled thermal state; lagged comparison is descriptive.",
    }


def negative_findings() -> list[str]:
    findings = []
    competitive = load_json(RAW / "competitive_cpu.json") or {}
    slower_aer = [
        row
        for row in competitive.get("statevector", [])
        if row.get("qrt_over_aer", 0) > 1.0
    ]
    if slower_aer:
        findings.append(
            "QRT release CLI is slower than in-process Qiskit Aer on "
            + ", ".join(f"{row['qubits']}q ({row['qrt_over_aer']:.2f}x)" for row in slower_aer)
            + "; timing scopes differ (CLI startup included)."
        )
    slower_stim = [
        row
        for row in competitive.get("stabilizer", [])
        if row.get("qrt_over_stim", 0) > 1.0
    ]
    if slower_stim:
        findings.append(
            "QRT stabilizer sampling is slower than in-process Stim on "
            + ", ".join(f"{row['qubits']}q ({row['qrt_over_stim']:.1f}x)" for row in slower_stim)
            + "; this is retained as negative evidence and no Stim-parity claim is made."
        )
    gpu = load_json(RAW / "gpu.json") or {}
    slower_gpu = [
        row for row in gpu.get("benchmark", []) if row.get("measured_gpu_speedup", 0) < 1.0
    ]
    if slower_gpu:
        findings.append(
            "The real local GPU bridge is slower than CPU end-to-end for "
            + ", ".join(f"{row['qubits']}q ({row['measured_gpu_speedup']:.2f}x)" for row in slower_gpu)
            + "; bridge startup/transfer dominates small circuits."
        )
    adaptive = load_json(RAW / "adaptive_research_summary.json") or {}
    holdout = (adaptive.get("cost_calibration") or {}).get("holdout") or {}
    if holdout.get("interval_coverage") is not None and holdout["interval_coverage"] < 0.95:
        findings.append(
            f"Adaptive cost-model holdout interval coverage is {holdout['interval_coverage']}; "
            "below nominal 0.95, so it is a relative local estimator, not a hard guarantee."
        )
    decisions = adaptive.get("variance_aware_decision") or {}
    if decisions.get("decision") == "BASELINE_RETAINED":
        findings.append(
            "Variance-aware adaptive allocation remains feature-flagged because the measured "
            "held-out improvement did not meet the predeclared >=10% promotion gate."
        )
    bandit = adaptive.get("online_bandit") or {}
    if bandit.get("decision", "").startswith("INCONCLUSIVE"):
        findings.append(
            "Online bandit evidence is synthetic offline replay only; the path remains disabled by default."
        )
    return findings


def fmt_seconds(value) -> str:
    if value is None:
        return "n/a"
    if value < 1e-3:
        return f"{value * 1e6:.1f} us"
    if value < 1.0:
        return f"{value * 1e3:.3f} ms"
    return f"{value:.4f} s"


def fmt_bytes(value) -> str:
    if value is None:
        return "n/a"
    return f"{value / (1024 * 1024):.2f} MiB"


def generate_report(
    environment: dict,
    history: dict,
    steps: list[dict],
    checks: list[dict],
    comparison: dict,
    findings: list[str],
    thresholds: dict,
) -> str:
    oracle = load_json(RAW / "oracle_v2.json") or {}
    scenarios = load_json(RAW / "hr27_planner_scenarios.json") or {}
    cache = load_json(RAW / "hr10_plan_cache.json") or {}
    scaling = load_json(RAW / "cpu_scaling.json") or {}
    stabilizer = load_json(RAW / "stabilizer.json") or {}
    competitive = load_json(RAW / "competitive_cpu.json") or {}
    gpu = load_json(RAW / "gpu.json") or {}
    current = load_json(RAW / "cli_suite_full.json") or {}
    adaptive = load_json(RAW / "adaptive_research_summary.json") or {}
    distributed = load_json(RAW / "distributed_tls.json") or {}
    providers = load_json(RAW / "providers_offline.json") or {}
    advanced = load_json(RAW / "advanced_sim.json") or {}
    qir = load_json(RAW / "qir.json") or {}
    docs = load_json(RAW / "docs_check.json") or {}
    stabilizer_1000 = ({entry.get("qubits"): entry for entry in stabilizer.get("large_cases", [])}.get(1000) or {})
    stabilizer_1000_median = (stabilizer_1000.get("payload") or {}).get("median_ms")

    hard_failures = [check for check in checks if not check["ok"]]
    step_failures = [step for step in steps if step["status"] != "PASS"]
    overall = "PASS" if not hard_failures and not step_failures else "FAIL"

    lines: list[str] = []
    lines.append("# Final Benchmarks and Scientific Certification (E05)")
    lines.append("")
    lines.append(f"Status: **{overall}** on the working tree measured below. This report is generated from")
    lines.append("raw JSON in `artifacts/benchmarks/final_v2/`; it does not edit the v2 ledger or promote")
    lines.append("a release state. No provider, QPU, cloud or paid resource was used.")
    lines.append("")
    lines.append("## Environment and provenance")
    lines.append("")
    lines.append("| Item | Value |")
    lines.append("|---|---|")
    lines.append(f"| Host OS | {environment['host']['platform']} |")
    lines.append(f"| CPU | {environment['host'].get('cpu_model') or environment['host']['processor']} |")
    lines.append(f"| Logical CPUs | {environment['host']['logical_cpus']} |")
    lines.append(f"| Memory | {fmt_bytes(environment['host'].get('memory_bytes'))} |")
    lines.append(f"| GPU | {environment['host'].get('gpu', {}).get('nvidia_smi') or 'not detected'} |")
    lines.append(f"| Rust | {environment['toolchain']['rustc']} |")
    lines.append(f"| Python | {environment['toolchain']['python'].splitlines()[0]} |")
    lines.append(f"| Git commit | `{environment['source']['git_head']}` (uncommitted working tree) |")
    lines.append(f"| Code tree hash | `{environment['source']['code_tree_hash_pre']}` |")
    lines.append(f"| Full source tree hash | `{environment['source']['full_source_tree_hash_pre']}` |")
    lines.append(f"| Package versions | " + ", ".join(
        f"{name}={version}" for name, version in environment["toolchain"]["packages"].items() if version
    ) + " |")
    lines.append("")
    lines.append("Historical v1 evidence was copied once to `artifacts/benchmarks/final_v2/historical/`")
    lines.append("before this run (`v1_quick.json` is the preserved baseline). It was not overwritten.")
    lines.append("")
    lines.append("## Methodology")
    lines.append("")
    lines.append("- Release binaries were used for all performance claims; correctness/e2e scripts that")
    lines.append("  hard-code the debug binary were run against the same working tree and are labeled as such.")
    lines.append("- Declared seeds: `42` for performance repetition and `20261128` for randomized correctness.")
    lines.append("- Warmups/repetitions: 1-3 warmups and 3-10 timed repetitions, depending on cost; raw samples")
    lines.append("  and medians/p95 are retained. Tiny-N p95 is descriptive, not high-confidence.")
    lines.append("- Tolerances: CPU f64 differential <= `1e-12`; small-unitary oracle L2 <= `1e-10`; GPU f64")
    lines.append("  phase-aligned L2 <= `1e-9`; Stim complex64 L2 <= `1e-5`; dynamic TVD <= `0.12`.")
    lines.append("- Competitor timings are in-process Aer/Stim; QRT timings include CLI startup and JSON I/O.")
    lines.append("- Laptop power/thermal state is uncontrolled; no frequency pinning or host changes were made.")
    lines.append("")
    lines.append("## Sample sizes, seeds, thread counts and memory")
    lines.append("")
    lines.append("| Family | Sizes / cases | Shots | Warmups | Timed repetitions | Threads |")
    lines.append("|---|---|---:|---:|---:|---|")
    lines.append("| Competitive statevector | 8, 12, 16, 20 qubits | 1,000 | 1 | 5 (5/5/3/3) | QRT defaults; Aer in-process |")
    lines.append("| Competitive stabilizer | 16, 32, 64, 100 qubits GHZ | 10 | 1 | 5 | QRT defaults; Stim in-process |")
    lines.append("| Kernel modes | 20, 24 qubits, 1q/2q | n/a | 1 | 7 | 1 explicit |")
    lines.append("| CPU scaling | 18, 20, 21, 22, 24 qubits | n/a | example warmup | 9/7/7/7/5 | 1, 2, 4, all logical |")
    lines.append("| GPU benchmark | 8, 12, 16, 20 qubits | 100 | 2 | 5 (large: 3) | QRT defaults |")
    lines.append("| GPU parity | 21 cases, 2-8 qubits | exact statevector | 0 | 1 per case | serial |")
    lines.append("| Oracle | 2,000 unitary + 1,000 Clifford + 200 dynamic | 2,000 (dynamic) | n/a | 1 per case | n/a |")
    lines.append("| Adaptive calibration | 2,000 replications per workload | 512 max | n/a | n/a | n/a |")
    threading = sorted({row.get("requested_threads") for row in scaling.get("runs", []) if row.get("requested_threads")})
    scaling_peak = max([row.get("peak_rss_bytes", 0) for row in scaling.get("runs", [])] or [0])
    stabilizer_peak = max([entry.get("peak_rss_bytes", 0) for entry in stabilizer.get("large_cases", [])] or [0])
    adaptive_protocol = adaptive.get("protocol") or {}
    lines.append("")
    lines.append(
        f"Measured thread settings: {threading}; maximum observed scaling peak RSS: "
        f"{fmt_bytes(scaling_peak)}; maximum stabilizer 100/500/1000q peak RSS: {fmt_bytes(stabilizer_peak)}."
    )
    lines.append(
        "Adaptive protocol confidence: "
        f"{adaptive_protocol.get('confidence')} with epsilon {adaptive_protocol.get('epsilon')} and "
        f"max_shots {adaptive_protocol.get('max_shots')}; 99% Wilson coverage bound is retained in the raw JSON."
    )
    lines.append("")
    lines.append("## Correctness and capability gates")
    lines.append("")
    lines.append("| Gate | Result | Evidence |")
    lines.append("|---|---|---|")
    lines.append(
        f"| Independent oracle (NumPy/Qiskit/Stim/Aer) | {oracle.get('counts', {}).get('unitary', 0)} unitary, "
        f"{oracle.get('counts', {}).get('clifford', 0)} Clifford, {oracle.get('counts', {}).get('dynamic', 0)} dynamic; "
        f"max NumPy L2 {oracle.get('max_phase_l2_numpy', float('nan')):.3e} | `raw/oracle_v2.json` |"
    )
    lines.append(
        f"| Seeded planner scenarios | {scenarios.get('scenario_count', 0)} cases "
        f"({scenarios.get('categories')}), failures {scenarios.get('failure_count')} | `raw/hr27_planner_scenarios.json` |"
    )
    cudaq = load_json(RAW / "hr27_cudaq.json") or {}
    lines.append(
        f"| CUDA-Q local targets | status {cudaq.get('status')}; "
        f"targets {sorted((cudaq.get('targets') or {}).keys())}; "
        f"p50 {[(name, (value.get('timing') or {}).get('p50_seconds')) for name, value in (cudaq.get('targets') or {}).items()]} | "
        f"`raw/hr27_cudaq.json` |"
    )
    lines.append(
        f"| Planner cache regression addressed | p50 reduction "
        f"{((cache.get('comparisons') or {}).get('planner_20_plans') or {}).get('p50_reduction')} "
        f"(cache `raw/hr10_plan_cache.json`); cache-off routing overhead is retained as measured |"
    )
    lines.append(
        f"| CPU dispatch scalar/SSE2/AVX2/ASM | differential pass, max error "
        f"{((load_json(RAW / 'cpu_dispatch.json') or {}).get('differential') or {}).get('max_abs_error', float('nan')):.3e} | `raw/cpu_dispatch.json` |"
    )
    lines.append(
        f"| CPU thread scaling | {len(scaling.get('runs', []))} serial/parallel rows, checksum consistent="
        f"{scaling.get('checksum_consistent_across_threads')} | `raw/cpu_scaling.json` |"
    )
    lines.append(
        f"| Stabilizer 100/500/1000q | pass={stabilizer.get('pass')}; 1000q median "
        f"{stabilizer_1000_median if stabilizer_1000_median is not None else float('nan'):.2f} ms | `raw/stabilizer.json` |"
    )
    lines.append(
        f"| Real local GPU parity | {((gpu.get('parity') or {}).get('cases'))} cases, max L2 "
        f"{((gpu.get('parity') or {}).get('max_phase_l2', float('nan'))):.3e}, device "
        f"{((gpu.get('parity') or {}).get('device_note') or 'n/a')} | `raw/gpu.json` |"
    )
    lines.append(
        f"| Distributed two-process TLS | {len(distributed.get('results', []))} checks, topology loopback two workers, "
        f"physical multi-host={((distributed.get('environment') or {}).get('physical_multi_host'))} | `raw/distributed_tls.json` |"
    )
    lines.append(
        f"| Distributed CPU/GPU routing | {((load_json(RAW / 'distributed_gpu.json') or {}).get('status'))}; phase L2 "
        f"{((load_json(RAW / 'distributed_gpu.json') or {}).get('gpu_cpu_phase_aligned_l2', float('nan'))):.3e} | `raw/distributed_gpu.json` |"
    )
    lines.append(
        f"| Offline providers | {providers.get('tests_run')} tests, failures={providers.get('failures')}, "
        f"live calls={providers.get('live_calls_made')} | `raw/providers_offline.json` |"
    )
    lines.append(f"| QIR supported subset | ok={qir.get('ok')}, checks={len(qir.get('checks', []))} | `raw/qir.json` |")
    lines.append(
        f"| Aer noise/MPS | ok={advanced.get('ok')}, checks={len(advanced.get('checks', []))} | `raw/advanced_sim.json` |"
    )
    lines.append(
        f"| Adaptive research | coverage floor {min((adaptive.get('coverage_checks') or {'x': 0}).values()):.4f}, "
        f"noise-proxy delta {((adaptive.get('noise_proxy') or {}).get('absolute_difference', float('nan'))):.4f} | `raw/adaptive_research_summary.json` |"
    )
    lines.append(
        f"| Docs clean-environment commands | failures={len(docs.get('failures', []))}, stub ok={((docs.get('stub') or {}).get('ok'))} | `raw/docs_check.json` |"
    )
    lines.append("")
    lines.append("## CPU benchmark: current release suite")
    lines.append("")
    lines.append("| Workload | Median | p95 |")
    lines.append("|---|---:|---:|")
    for run in current.get("runs", []):
        lines.append(
            f"| {run.get('name')} | {fmt_seconds(run.get('median_seconds'))} | {fmt_seconds(run.get('p95_seconds'))} |"
        )
    lines.append("")
    lines.append("Kernel-mode comparison (single thread, release example; median of 7 timed calls):")
    lines.append("")
    lines.append("| Qubits | Gate | Kernel | Median |")
    lines.append("|---:|---|---|---:|")
    for row in competitive.get("kernel_modes", []):
        median_ms = (row.get("payload") or {}).get("median_ms")
        lines.append(
            f"| {row.get('qubits')} | {row.get('gate')} | {row.get('kernel')} | "
            f"{f'{median_ms:.3f} ms' if median_ms is not None else 'n/a'} |"
        )
    lines.append("")
    lines.append("## Competitive observations (same source semantics, different timing scope)")
    lines.append("")
    lines.append("| Qubits | QRT median | Aer median | QRT/Aer |")
    lines.append("|---:|---:|---:|---:|")
    for row in competitive.get("statevector", []):
        lines.append(
            f"| {row.get('qubits')} | {fmt_seconds((row.get('qrt') or {}).get('median'))} | "
            f"{fmt_seconds((row.get('qiskit_aer') or {}).get('median'))} | {row.get('qrt_over_aer'):.3f}x |"
        )
    lines.append("")
    lines.append("| Qubits | QRT stabilizer median | Stim median | QRT/Stim |")
    lines.append("|---:|---:|---:|---:|")
    for row in competitive.get("stabilizer", []):
        lines.append(
            f"| {row.get('qubits')} | {fmt_seconds((row.get('qrt') or {}).get('median'))} | "
            f"{fmt_seconds((row.get('stim') or {}).get('median'))} | {row.get('qrt_over_stim'):.1f}x |"
        )
    lines.append("")
    lines.append("## CPU vs actual local GPU (end-to-end CLI bridge)")
    lines.append("")
    lines.append("| Qubits | CPU median | GPU median | GPU speedup |")
    lines.append("|---:|---:|---:|---:|")
    for row in gpu.get("benchmark", []):
        lines.append(
            f"| {row.get('qubits')} | {fmt_seconds(row.get('cpu_median_seconds'))} | "
            f"{fmt_seconds(row.get('gpu_median_seconds'))} | {row.get('measured_gpu_speedup'):.2f}x |"
        )
    lines.append("")
    lines.append("## Historical baseline comparison (v1 quick -> current full)")
    lines.append("")
    if comparison.get("status") == "MEASURED":
        lines.append("| Workload | v1 median | Current median | Ratio | Class |")
        lines.append("|---|---:|---:|---:|---|")
        for row in comparison.get("rows", []):
            lines.append(
                f"| {row['name']} | {fmt_seconds(row['historical_median_seconds'])} | "
                f"{fmt_seconds(row['current_median_seconds'])} | {row['ratio']:.3f}x | {row['classification']} |"
            )
        lines.append("")
        lines.append(
            f"Regressions above the predeclared {comparison['threshold_ratio']:.2f}x threshold: "
            f"{len(comparison.get('regressions', []))}."
        )
    else:
        lines.append(f"Not available: {comparison.get('reason')}")
    lines.append("")
    lines.append("## Threshold validation")
    lines.append("")
    lines.append("| Check | Result | Detail |")
    lines.append("|---|---|---|")
    for check in checks:
        detail = json.dumps(check["detail"], sort_keys=True)
        if len(detail) > 220:
            detail = detail[:217] + "..."
        lines.append(f"| {check['id']} | {'PASS' if check['ok'] else 'FAIL'} | `{detail}` |")
    lines.append("")
    lines.append("## Negative, inconclusive and honest observations")
    lines.append("")
    if findings:
        for finding in findings:
            lines.append(f"- {finding}")
    else:
        lines.append("- None recorded by this run.")
    if comparison.get("status") == "MEASURED":
        for row in comparison.get("regressions", []):
            lines.append(
                f"- Historical median regression: `{row['name']}` {row['ratio']:.3f}x slower than v1."
            )
    lines.append("")
    lines.append("## Component commands and status")
    lines.append("")
    lines.append("| Step | Status | Exit | Seconds | Log |")
    lines.append("|---|---|---:|---:|---|")
    for step in steps:
        lines.append(
            f"| {step['name']} | {step['status']} | {step['exit_code']} | {step['duration_seconds']:.1f} | `{step['log']}` |"
        )
    lines.append("")
    lines.append("## Limitations")
    lines.append("")
    lines.append("- One physical Windows host; Linux/macOS and physical multi-host WAN were not executed.")
    lines.append("- GPU data is actual local RTX 4060/CuPy; f32, multi-GPU, mid-kernel cancellation and")
    lines.append("  VRAM-ceiling OOM remain unverified.")
    lines.append("- Distributed verification is two loopback worker OS processes with real TLS/mTLS;")
    lines.append("  it is not a claim of physical multi-host or production operational reliability.")
    lines.append("- Provider results are offline fixture/SDK checks only; IBM/Braket live QPU execution")
    lines.append("  was not authorized and was not attempted. No hardware fidelity or price is claimed.")
    lines.append("- Adaptive findings are local simulation; the anytime sequence can be conservative and")
    lines.append("  the cost-model holdout coverage is below nominal in this run.")
    lines.append("- Laptop thermal/power state and process startup make small timing differences noisy.")
    lines.append("")
    lines.append("Raw data, logs and per-artifact hashes: `artifacts/benchmarks/final_v2/`.")
    lines.append("Machine-readable run evidence: `artifacts/reports/e05_final_benchmarks.json`.")
    lines.append("")
    return "\n".join(lines)


steps_global: list[dict] = []


def main() -> int:
    raw_dirs = (RAW, SUMMARY, LOGS, HIST)
    for directory in raw_dirs:
        directory.mkdir(parents=True, exist_ok=True)
    thresholds = json.loads(THRESHOLDS.read_text(encoding="utf-8"))
    if "--report-only" in sys.argv:
        environment = load_json(RAW / "environment.json") or {}
        summary = load_json(SUMMARY / "final_summary.json") or {}
        if not environment or not summary:
            raise SystemExit("report-only requires an existing environment.json and final_summary.json")
        report = generate_report(
            environment,
            {},
            summary.get("steps", []),
            summary.get("checks", []),
            summary.get("historical_comparison", {}),
            summary.get("negative_findings", []),
            thresholds,
        )
        REPORT_PATH.parent.mkdir(parents=True, exist_ok=True)
        REPORT_PATH.write_text(report, encoding="utf-8")
        print(json.dumps({"ok": True, "report": str(REPORT_PATH.relative_to(ROOT)), "mode": "report-only"}, indent=2))
        return 0
    environment = environment_snapshot()
    (RAW / "environment.json").write_text(json.dumps(public_sanitize(environment), indent=2), encoding="utf-8")
    history = snapshot_history(environment)
    print(f"[history] copied={len(history['copied'])} skipped={len(history['skipped'])}", flush=True)

    runner = Runner()
    global steps_global
    steps_global = runner.steps

    # Build release and debug artifacts used by the component scripts.
    runner.run("build-release-cli", ["cargo", "build", "--release", "-p", "qrt-cli"], timeout=1800)
    runner.run("build-release-qrtd", ["cargo", "build", "--release", "-p", "qrt-distributed", "--bin", "qrtd"], timeout=1800)
    runner.run("build-release-examples", ["cargo", "build", "--release", "-p", "qrt-sim", "--examples"], timeout=1800)
    runner.run("build-debug-cli", ["cargo", "build", "-p", "qrt-cli"], timeout=1800)
    runner.run("build-debug-qrtd", ["cargo", "build", "-p", "qrt-distributed", "--bin", "qrtd"], timeout=1800)
    runner.run("build-debug-examples", ["cargo", "build", "-p", "qrt-sim", "--examples"], timeout=1800)

    if CLI_REL.exists():
        identity = {
            "version": runner.capture_json("cli_version", [str(CLI_REL), "--json", "version"]),
            "features": runner.capture_json("cli_features", [str(CLI_REL), "--json", "features"]),
            "backends": runner.capture_json("cli_backends", [str(CLI_REL), "--json", "backends", "list"]),
            "doctor": runner.capture_json("cli_doctor", [str(CLI_REL), "--json", "doctor"]),
        }
        (RAW / "cli_identity.json").write_text(json.dumps(identity, indent=2), encoding="utf-8")

    python = str(TOOLS_PYTHON if TOOLS_PYTHON.exists() else Path(sys.executable))

    runner.run(
        "cpu-dispatch",
        [python, "tests/bench/cpu_dispatch_check.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "cpu_dispatch.json", "cpu_dispatch.json")],
    )
    runner.run(
        "cpu-scaling",
        [python, "tests/bench/cpu_scaling.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "cpu_scaling.json", "cpu_scaling.json")],
    )
    runner.run(
        "stabilizer",
        [python, "tests/bench/stabilizer_perf.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "stabilizer_perf.json", "stabilizer.json")],
    )
    runner.run(
        "competitive-cpu",
        [python, "tests/bench/final_competitive.py"],
        timeout=3600,
        artifact_specs=[
            (ROOT / "artifacts" / "benchmarks" / "final_v2" / "raw" / "competitive_cpu.json", "competitive_cpu.json"),
        ],
    )
    runner.run(
        "cli-full-suite",
        [str(CLI_REL), "--json", "benchmark", "--suite", "full", "--output", str(RAW / "cli_suite_full.json")],
        timeout=2400,
    )
    runner.run(
        "gpu",
        [python, "tests/bench/final_gpu.py"],
        timeout=3600,
        artifact_specs=[(ROOT / "artifacts" / "benchmarks" / "final_v2" / "raw" / "gpu.json", "gpu.json")],
    )
    runner.run(
        "distributed-tls",
        [python, "tests/distributed/tls_topology.py"],
        timeout=3600,
        artifact_specs=[(REPORTS / "distributed_tls_topology.json", "distributed_tls.json")],
    )
    runner.run(
        "distributed-gpu-routing",
        [python, "tests/distributed/gpu_routing.py"],
        timeout=1800,
        artifact_specs=[(REPORTS / "distributed_gpu_routing.json", "distributed_gpu.json")],
    )
    runner.run(
        "distributed-fault-injection",
        [python, "tests/distributed/fault_injection.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "distributed_fault_injection.json", "distributed_fault.json")],
    )
    runner.run(
        "providers-offline",
        [python, "tests/providers/provider_offline_tests.py"],
        timeout=3600,
        artifact_specs=[(REPORTS / "providers_offline_tests.json", "providers_offline.json")],
    )
    runner.run(
        "providers-egress-trap",
        [python, "tests/providers/provider_egress_trap.py"],
        timeout=1800,
        artifact_specs=[(REPORTS / "providers_egress_trap.json", "providers_egress.json")],
    )
    runner.run(
        "qir",
        [python, "tests/qir/qir_tests.py"],
        timeout=1800,
        artifact_specs=[(REPORTS / "qir_tests.json", "qir.json")],
    )
    runner.run(
        "advanced-sim",
        [python, "tests/advanced/advanced_sim_tests.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "advanced_sim.json", "advanced_sim.json")],
    )
    runner.run(
        "adaptive-cost-traces",
        [python, "tests/adaptive/measure_costs.py"],
        timeout=3600,
        artifact_specs=[(REPORTS / "adaptive_cost_traces.json", "adaptive_cost_traces.json")],
    )
    runner.run(
        "adaptive-research",
        [python, "tests/adaptive/adaptive_v2.py", "--repeat", "1"],
        timeout=3600,
        artifact_specs=[
            (REPORTS / "adaptive_research_summary.json", "adaptive_research_summary.json"),
            (REPORTS / "adaptive_synthetic_calibration.json", "adaptive_synthetic_calibration.json"),
            (REPORTS / "adaptive_statevector_calibration.json", "adaptive_statevector_calibration.json"),
            (REPORTS / "adaptive_cost_calibration.json", "adaptive_cost_calibration.json"),
            (REPORTS / "adaptive_noise_proxy.json", "adaptive_noise_proxy.json"),
            (REPORTS / "adaptive_bandit_replay.json", "adaptive_bandit_replay.json"),
        ],
    )
    runner.run(
        "oracle-full",
        [python, "tests/oracle/oracle_v2.py", "--count", "2000", "--cli", str(CLI_DBG)],
        timeout=7200,
        artifact_specs=[(REPORTS / "oracle_v2.json", "oracle_v2.json")],
    )
    runner.run(
        "planner-scenarios",
        [python, "tests/bench/hr27_planner_scenarios.py"],
        timeout=3600,
        artifact_specs=[(REPORTS / "hr27_planner_scenarios.json", "hr27_planner_scenarios.json")],
    )
    runner.run(
        "cudaq-optional",
        [python, "tests/bench/hr27_cudaq.py"],
        timeout=1800,
        artifact_specs=[(REPORTS / "hr27_cudaq.json", "hr27_cudaq.json")],
    )
    runner.run(
        "planner-cache",
        [python, "tests/bench/hr10_plan_cache.py"],
        timeout=1800,
        artifact_specs=[(REPORTS / "hr10_plan_cache.json", "hr10_plan_cache.json")],
    )

    for name in ("test_cli.py", "test_http.py", "test_workers.py", "test_api_parity.py"):
        runner.run(f"e2e-{Path(name).stem}", [python, f"tests/e2e/{name}"], timeout=2400)
    runner.run("security-suite", [python, "tests/security/security_suite.py"], timeout=2400)
    runner.run(
        "security-fuzz",
        [python, "tests/security/fuzz_v2.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "e04_fuzz.json", "fuzz.json")],
    )
    runner.run(
        "docs-check",
        [python, "tests/docs/check_docs.py"],
        timeout=2400,
        artifact_specs=[(REPORTS / "e03_docs_check.json", "docs_check.json")],
    )

    # Release-quality build checks.
    runner.run("quality-fmt", ["cargo", "fmt", "--all", "--", "--check"], timeout=600)
    runner.run("quality-workspace-tests", ["cargo", "test", "--workspace"], timeout=3600)
    runner.run(
        "quality-clippy",
        ["cargo", "clippy", "--workspace", "--exclude", "qrt-python", "--all-targets", "--", "-D", "warnings"],
        timeout=3600,
    )
    runner.run("quality-python-check", ["cargo", "check", "-p", "qrt-python"], timeout=1800)
    runner.run(
        "quality-no-default-features",
        ["cargo", "test", "-p", "qrt-sim", "--no-default-features"],
        timeout=1800,
    )

    environment["source"]["code_tree_hash_post"] = canonical_tree_hash(include_docs=False)[0]
    environment["source"]["full_source_tree_hash_post"] = canonical_tree_hash(include_docs=True)[0]
    environment["source"]["runtime_tree_hash_post"] = runtime_tree_hash()[0]
    environment["source"]["tree_unchanged"] = (
        environment["source"]["code_tree_hash_pre"] == environment["source"]["code_tree_hash_post"]
        and environment["source"]["full_source_tree_hash_pre"] == environment["source"]["full_source_tree_hash_post"]
        and environment["source"].get("runtime_tree_hash_pre") == environment["source"]["runtime_tree_hash_post"]
    )
    (RAW / "environment.json").write_text(json.dumps(public_sanitize(environment), indent=2), encoding="utf-8")

    checks, check_meta = threshold_checks(thresholds)
    comparison = historical_comparison()
    findings = negative_findings()
    comparison_regressions = comparison.get("regressions", []) if comparison.get("status") == "MEASURED" else []
    step_failures = [step for step in runner.steps if step["status"] != "PASS"]
    threshold_failures = [check for check in checks if not check["ok"]]
    status = "PASS" if not step_failures and not threshold_failures and environment["source"]["tree_unchanged"] else "FAIL"

    summary = {
        "schema": "qrt-final-benchmarks-summary/1",
        "status": status,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "environment": {
            "git_head": environment["source"]["git_head"],
            "code_tree_hash": environment["source"]["code_tree_hash_pre"],
            "full_source_tree_hash": environment["source"]["full_source_tree_hash_pre"],
            "runtime_tree_hash": environment["source"].get("runtime_tree_hash_pre"),
            "tree_unchanged": environment["source"]["tree_unchanged"],
        },
        "steps": runner.steps,
        "checks": checks,
        "check_meta": check_meta,
        "historical_comparison": comparison,
        "historical_regression_count": len(comparison_regressions),
        "negative_findings": findings,
        "limitations": [
            "One physical Windows host and uncontrolled laptop thermal state.",
            "Timing scopes differ between QRT CLI and in-process Aer/Stim.",
            "Provider execution is offline-only; no QPU or hardware-fidelity claim.",
            "Distributed topology is two loopback worker OS processes, not physical multi-host.",
            "GPU f32, multi-GPU, mid-kernel cancellation and VRAM-ceiling OOM are not verified.",
        ],
    }
    (SUMMARY / "final_summary.json").write_text(json.dumps(public_sanitize(summary), indent=2), encoding="utf-8")

    evidence = {
        "task": "E05",
        "schema": "qrt-e05-evidence/1",
        "status": status,
        "generated_utc": summary["generated_utc"],
        "source_commit": environment["source"]["git_head"],
        "source_tree_hash": environment["source"]["full_source_tree_hash_pre"],
        "code_tree_hash": environment["source"]["code_tree_hash_pre"],
        "runtime_tree_hash": environment["source"].get("runtime_tree_hash_pre"),
        "tree_unchanged_during_run": environment["source"]["tree_unchanged"],
        "environment_artifact": str((RAW / "environment.json").relative_to(ROOT)),
        "summary_artifact": str((SUMMARY / "final_summary.json").relative_to(ROOT)),
        "report_artifact": str(REPORT_PATH.relative_to(ROOT)),
        "historical_manifest": str((HIST / "manifest.json").relative_to(ROOT)),
        "commands": runner.commands,
        "steps": runner.steps,
        "thresholds_file": str(THRESHOLDS.relative_to(ROOT)),
        "thresholds_sha256": sha256_file(THRESHOLDS),
        "threshold_checks": checks,
        "historical_comparison": comparison,
        "negative_findings": findings,
        "limitations": summary["limitations"],
        "live_provider_calls": False,
        "public_publish": False,
    }
    EVIDENCE_PATH.parent.mkdir(parents=True, exist_ok=True)
    EVIDENCE_PATH.write_text(json.dumps(public_sanitize(evidence), indent=2), encoding="utf-8")
    report = generate_report(environment, history, runner.steps, checks, comparison, findings, thresholds)
    REPORT_PATH.parent.mkdir(parents=True, exist_ok=True)
    REPORT_PATH.write_text(report, encoding="utf-8")

    print(
        json.dumps(
            {
                "ok": status == "PASS",
                "status": status,
                "steps": len(runner.steps),
                "step_failures": [step["name"] for step in step_failures],
                "threshold_failures": [check["id"] for check in threshold_failures],
                "tree_unchanged": environment["source"]["tree_unchanged"],
                "historical_regressions": len(comparison_regressions),
                "report": str(REPORT_PATH.relative_to(ROOT)),
                "evidence": str(EVIDENCE_PATH.relative_to(ROOT)),
            },
            indent=2,
        )
    )
    return 0 if status == "PASS" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
