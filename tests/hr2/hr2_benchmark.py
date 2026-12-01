#!/usr/bin/env python3
"""Bounded HR234 current-tree integrated benchmark.

This is deliberately a curated, time-boxed benchmark, not a rerun of the entire
inherited E05 suite. It runs:

- the real 1,000-case seeded planner scenario suite on this tree;
- frozen warm/cold timings for all seven allocation modes through the CLI;
- actual local CPU, GPU and pinned Aer execution timings;
- the loopback mTLS topology suite;
- the intercepted offline IBM/Braket bridge suite.

CUDA-Q is recorded as unavailable when its optional WSL2/Linux bridge is not
configured; no substitute result is fabricated. All numbers below come from the
actual child processes and are retained with their raw commands. Little-N p95
values are descriptive, not high-confidence percentile estimates.
"""
from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import re
import statistics
import subprocess
import tempfile
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import psutil

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
BELL = ROOT / "examples" / "bell.qasm"
GHZ = ROOT / "examples" / "ghz.qasm"
REPORT = ROOT / "artifacts" / "reports" / "hr2_benchmark.json"
PLANNER_REPORT = ROOT / "artifacts" / "reports" / "hr27_planner_scenarios.json"
TLS_REPORT = ROOT / "artifacts" / "reports" / "distributed_tls_topology.json"
PROVIDER_REPORT = ROOT / "artifacts" / "reports" / "providers_offline_tests.json"

SPEC = importlib.util.spec_from_file_location(
    "hr2_public_surfaces", ROOT / "tests" / "hr2" / "test_public_surfaces.py"
)
surfaces = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(surfaces)

MODE_SPECS = surfaces.MODES
EXPECTED = surfaces.EXPECTED
TIMED_REPS = 4
WARMUPS = 1


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize_text(text: str) -> str:
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ]
    for old, new in replacements:
        text = text.replace(old, new)
    text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
    text = re.sub(r"/home/[^/\s\"']+", "<home>", text)
    return text


def sanitize(value):
    if isinstance(value, str):
        return sanitize_text(value)
    if isinstance(value, list):
        return [sanitize(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize(item) for key, item in value.items()}
    return value


def percentile(values: list[float], fraction: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int(round(fraction * (len(ordered) - 1)))))
    return ordered[index]


def sha256_file(path: Path) -> str | None:
    if not path.exists():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run_timed(argv: list[str], timeout: int = 900, env: dict | None = None) -> dict:
    environment = os.environ.copy()
    environment.setdefault(
        "QRT_TOOLS_PYTHON", str(TOOLS_PYTHON) if TOOLS_PYTHON.exists() else ""
    )
    if env:
        environment.update(env)
    started = time.perf_counter()
    stdout_file = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    stderr_file = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    process = subprocess.Popen(
        [str(part) for part in argv],
        cwd=str(ROOT),
        stdout=stdout_file,
        stderr=stderr_file,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=environment,
    )
    peak = 0
    try:
        ps = psutil.Process(process.pid)
    except psutil.Error:
        ps = None
    while True:
        if process.poll() is not None:
            break
        if time.perf_counter() - started > timeout:
            process.kill()
            process.wait(timeout=10)
            stdout_file.seek(0)
            stderr_file.seek(0)
            stdout = stdout_file.read()
            stderr = stderr_file.read()
            stdout_file.close()
            stderr_file.close()
            return {
                "ok": False,
                "argv": [sanitize_text(str(part)) for part in argv],
                "exit_code": None,
                "timed_out": True,
                "seconds": time.perf_counter() - started,
                "stdout": sanitize_text(stdout),
                "stderr": sanitize_text(stderr[-4000:]),
                "peak_sampled_bytes": peak,
            }
        if ps is not None:
            try:
                info = ps.memory_info()
                sample = int(getattr(info, "peak_wset", 0) or info.rss)
                peak = max(peak, sample)
            except psutil.Error:
                ps = None
        time.sleep(0.004)
    process.wait()
    stdout_file.seek(0)
    stderr_file.seek(0)
    stdout = stdout_file.read()
    stderr = stderr_file.read()
    stdout_file.close()
    stderr_file.close()
    elapsed = time.perf_counter() - started
    return {
        "ok": process.returncode == 0,
        "argv": [sanitize_text(str(part)) for part in argv],
        "exit_code": process.returncode,
        "timed_out": False,
        "seconds": elapsed,
        "stdout": sanitize_text(stdout),
        "stderr": sanitize_text(stderr[-8000:]),
        "peak_sampled_bytes": peak,
    }


def parse_cli(result: dict) -> dict | None:
    try:
        return json.loads(result["stdout"])
    except Exception:  # noqa: BLE001
        return None


def mode_args(mode: str) -> list[str]:
    return [str(CLI), *surfaces.cli_args(mode, 1_000)[1:]]


def outcome_kind(document: dict, mode: str) -> tuple[str | None, dict]:
    data = document.get("data") or {}
    outcome = data.get("outcome") or {}
    kind = outcome.get("kind")
    if mode == "single" and (outcome.get("result") or {}).get("kind") == "counts":
        kind = "counts"
    return kind, data


def bench_modes() -> dict:
    rows = {}
    failures = []
    for mode in MODE_SPECS:
        specs = []
        cold = None
        for rep in range(WARMUPS + TIMED_REPS):
            result = run_timed(mode_args(mode), timeout=180)
            document = parse_cli(result)
            okay = result["ok"] and document is not None and document.get("ok") is True
            kind = None
            data = {}
            if okay:
                kind, data = outcome_kind(document, mode)
                okay = kind in EXPECTED[mode]
            if mode in {"split", "noise_aware_split", "redundant_validation"}:
                distinct = len((data.get("qea") or {}).get("distinct_targets") or [])
                nodes = len(data.get("results") or [])
                okay = okay and distinct >= 2 and nodes >= 2
            if mode == "failover":
                report = (data.get("outcome") or {}).get("report") or {}
                okay = okay and int(report.get("alternatives_reserved") or 0) > 0
            if mode == "adaptive":
                report = (data.get("outcome") or {}).get("report") or {}
                okay = (
                    okay
                    and int(report.get("pilot_shots") or 0) > 0
                    and int(report.get("production_shots") or 0) > 0
                )
            if mode == "hybrid":
                report = (data.get("outcome") or {}).get("report") or {}
                okay = okay and report.get("checkpoint_committed") is True
            entry = {
                "ok": okay,
                "seconds": result["seconds"],
                "peak_sampled_bytes": result["peak_sampled_bytes"],
                "outcome_kind": kind,
                "distinct_targets": len((data.get("qea") or {}).get("distinct_targets") or []),
                "nodes": len(data.get("results") or []),
                "graph_hash": data.get("graph_hash"),
                "stderr_tail": result["stderr"][-700:] if not okay else "",
            }
            if rep == 0:
                cold = entry
            else:
                specs.append(entry)
            if not okay:
                failures.append(f"{mode} rep {rep} failed ({result['exit_code']})")
        times = [entry["seconds"] for entry in specs]
        memories = [entry["peak_sampled_bytes"] for entry in specs]
        rows[mode] = {
            "cold": cold,
            "warm": {
                "reps": len(specs),
                "p50_seconds": statistics.median(times) if times else 0.0,
                "p95_seconds": percentile(times, 0.95),
                "min_seconds": min(times) if times else 0.0,
                "max_seconds": max(times) if times else 0.0,
                "peak_sampled_bytes": max(memories) if memories else 0,
            },
        }
    return {"rows": rows, "failures": failures}


def engine_args(backend: str, qasm: Path, shots: int, extra: list[str] | None = None) -> list[str]:
    return [
        str(CLI),
        "--json",
        "--no-store",
        "run",
        str(qasm),
        "--shots",
        str(shots),
        "--seed",
        "20261201",
        "--backend",
        backend,
        *(extra or []),
    ]


def bench_engine(
    name: str,
    backend: str,
    qasm: Path,
    shots: int,
    reps: int = 5,
    extra: list[str] | None = None,
) -> dict:
    specs = []
    errors = []
    observed_backend = None
    for _ in range(reps):
        result = run_timed(engine_args(backend, qasm, shots, extra), timeout=600)
        document = parse_cli(result)
        provenance = (
            (((document or {}).get("data") or {}).get("outcome") or {}).get("provenance")
            or {}
        )
        observed = provenance.get("selected_backend") or provenance.get("backend")
        okay = result["ok"] and document is not None and document.get("ok") is True
        if okay:
            observed_backend = observed or observed_backend
            specimens = ((document.get("data") or {}).get("outcome") or {}).get("result") or {}
            if specimens.get("kind") == "counts":
                okay = int(specimens.get("counts", {}).get("shots", 0) or 0) == shots
        if not okay:
            errors.append(
                f"{name} exit={result['exit_code']} stderr={result['stderr'][-500:]}"
            )
        specs.append(
            {
                "ok": okay,
                "seconds": result["seconds"],
                "peak_sampled_bytes": result["peak_sampled_bytes"],
            }
        )
    times = [entry["seconds"] for entry in specs if entry["ok"]]
    memories = [entry["peak_sampled_bytes"] for entry in specs if entry["ok"]]
    return {
        "engine": name,
        "backend": backend,
        "shots": shots,
        "reps": reps,
        "observed_backend": observed_backend,
        "ok": not errors,
        "p50_seconds": statistics.median(times) if times else 0.0,
        "p95_seconds": percentile(times, 0.95),
        "peak_sampled_bytes": max(memories) if memories else 0,
        "errors": errors[:3],
    }


def bench_planner() -> dict:
    started = time.perf_counter()
    before = PLANNER_REPORT.stat().st_mtime if PLANNER_REPORT.exists() else 0
    result = run_timed(
        [sys.executable, "tests/bench/hr27_planner_scenarios.py"],
        timeout=3_600,
        env={"QRT_TOOLS_PYTHON": str(TOOLS_PYTHON)},
    )
    elapsed = time.perf_counter() - started
    payload = {}
    if PLANNER_REPORT.exists() and PLANNER_REPORT.stat().st_mtime >= before:
        try:
            payload = json.loads(PLANNER_REPORT.read_text(encoding="utf-8"))
        except ValueError:
            payload = {}
    scenario_count = int(payload.get("scenario_count") or 0)
    failures = int(payload.get("failure_count") or 0)
    return {
        "ok": result["ok"]
        and payload.get("status") == "PASS"
        and scenario_count >= 1000
        and failures == 0,
        "command": result["argv"],
        "exit_code": result["exit_code"],
        "elapsed_seconds": elapsed,
        "scenario_count": scenario_count,
        "failure_count": failures,
        "categories": payload.get("categories"),
        "status": payload.get("status"),
        "evidence_sha256": sha256_file(PLANNER_REPORT),
        "stderr_tail": result["stderr"][-1000:] if not result["ok"] else "",
    }


def bench_tls() -> dict:
    result = run_timed([sys.executable, "tests/distributed/tls_topology.py"], timeout=900)
    payload = {}
    if TLS_REPORT.exists():
        try:
            payload = json.loads(TLS_REPORT.read_text(encoding="utf-8"))
        except ValueError:
            payload = {}
    results = payload.get("results") or []
    all_pass = bool(results) and all(entry.get("status") == "PASS" for entry in results)
    return {
        "ok": result["ok"] and all_pass,
        "command": result["argv"],
        "exit_code": result["exit_code"],
        "seconds": result["seconds"],
        "status": "PASS" if result["ok"] and all_pass else "FAIL",
        "checks": payload.get("results"),
        "evidence_sha256": sha256_file(TLS_REPORT),
        "stderr_tail": result["stderr"][-1000:] if not result["ok"] else "",
    }


def bench_provider_offline() -> dict:
    result = run_timed(
        [str(TOOLS_PYTHON), "tests/providers/provider_offline_tests.py"], timeout=900
    )
    payload = {}
    if PROVIDER_REPORT.exists():
        try:
            payload = json.loads(PROVIDER_REPORT.read_text(encoding="utf-8"))
        except ValueError:
            payload = {}
    return {
        "ok": result["ok"] and payload.get("ok") is True,
        "command": result["argv"],
        "exit_code": result["exit_code"],
        "seconds": result["seconds"],
        "status": payload.get("ok"),
        "tests_run": payload.get("tests_run"),
        "skip_count": payload.get("skip_count"),
        "evidence_sha256": sha256_file(PROVIDER_REPORT),
        "stderr_tail": result["stderr"][-1000:] if not result["ok"] else "",
    }


def cudaq_status() -> dict:
    result = run_timed([str(CLI), "backends", "list", "--json"], timeout=120)
    document = parse_cli(result)
    if not result["ok"] or not document:
        return {"configured": False, "reason": "backend listing failed", "status": result["stderr"][-500:]}
    backends = ((document.get("data") or {}).get("backends") or [])
    for backend in backends:
        capabilities = backend.get("capabilities") or {}
        if (capabilities.get("id") or backend.get("id")) == "local-cudaq":
            available = bool(backend.get("available"))
            return {
                "configured": available,
                "available": available,
                "reason": backend.get("availability_reason"),
                "status": "measured" if available else "skipped_not_configured",
            }
    return {"configured": False, "reason": "local-cudaq backend not advertised", "status": "skipped_not_configured"}


def versions() -> dict:
    payload = {"python": sys.version.split()[0]}
    result = run_timed([str(CLI), "doctor", "--json"], timeout=120)
    document = parse_cli(result)
    if document and document.get("data"):
        data = document["data"]
        payload["runtime_version"] = data.get("runtime_version")
        payload["compiler_version"] = data.get("compiler_version")
        payload["rust_version"] = data.get("rust_version")
    if TOOLS_PYTHON.exists():
        probe = run_timed(
            [
                str(TOOLS_PYTHON),
                "-c",
                "import qiskit,qiskit_aer,numpy;print(qiskit.__version__,qiskit_aer.__version__,numpy.__version__)",
            ],
            timeout=120,
        )
        payload["tools_python_packages"] = probe["stdout"].strip()
    return payload


def main() -> int:
    if not CLI.exists():
        print(f"missing CLI: {CLI}; run cargo build -p qrt-cli first", file=sys.stderr)
        return 2
    started = time.perf_counter()
    planner = bench_planner()
    modes = bench_modes()
    engines = [
        bench_engine("cpu", "local-statevector", BELL, 4_000),
        bench_engine("gpu", "local-gpu-statevector", GHZ, 4_000),
        bench_engine("aer", "local-aer-statevector", GHZ, 2_000),
    ]
    cudaq = cudaq_status()
    if cudaq.get("configured"):
        cudaq["targets"] = {
            "qpp-cpu": bench_engine(
                "cudaq-qpp-cpu",
                "local-cudaq",
                GHZ,
                200,
                reps=3,
                extra=["--backend-option", "cudaq_target=qpp-cpu"],
            ),
            "nvidia": bench_engine(
                "cudaq-nvidia",
                "local-cudaq",
                GHZ,
                200,
                reps=3,
                extra=["--backend-option", "cudaq_target=nvidia"],
            ),
        }
        for target in cudaq["targets"].values():
            if not target["ok"]:
                failures.append(f"engine {target['engine']}")
    tls = bench_tls()
    provider = bench_provider_offline()
    failures = []
    if not planner["ok"]:
        failures.append("planner scenarios")
    failures.extend(modes["failures"])
    for engine in engines:
        if not engine["ok"]:
            failures.append(f"engine {engine['engine']}")
    if not tls["ok"]:
        failures.append("TLS topology")
    if not provider["ok"]:
        failures.append("offline provider bridge")
    report = {
        "schema": "qrt-hr2-benchmark/1",
        "generated_utc": utc_now(),
        "status": "PASS" if not failures else "FAIL",
        "failures": failures,
        "scope": {
            "kind": "bounded-curated-current-tree",
            "full_inherited_e05_rerun": False,
            "full_e05_limitation": (
                "The inherited E05 full suite was not rerun as a single aggregate; "
                "this bounded run executes the 1,000-case planner suite, all-mode E2E, "
                "CPU/GPU/Aer, TLS and intercepted provider bridge on the current tree. "
                "No old benchmark PASS is substituted."
            ),
            "seeds": [20261201],
            "mode_shots": 1_000,
            "mode_reps": TIMED_REPS,
            "mode_warmups": WARMUPS,
            "descriptive_warning": "p95 with 4-5 samples is descriptive only.",
        },
        "environment": versions(),
        "planner": planner,
        "modes": modes,
        "engines": engines,
        "cudaq": cudaq,
        "tls": tls,
        "provider_intercept": provider,
        "elapsed_seconds": time.perf_counter() - started,
        "limitations": [
            "CUDA-Q is not configured on this host; its block is skipped, not passed.",
            "Provider paths use intercepted pinned SDK transport only; no live network, credential, paid job or QPU was used.",
            "TLS topology is loopback multi-process, not a physical multi-host deployment.",
            "The full inherited E05 suite was not rerun; see scope.full_e05_limitation.",
            "Peak memory is sampled from the child process, so very short runs may under-sample the true peak.",
        ],
    }
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(sanitize(report), indent=2, sort_keys=True), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": not failures,
                "report": str(REPORT.relative_to(ROOT)),
                "planner_scenarios": planner["scenario_count"],
                "planner_failures": planner["failure_count"],
                "mode_failures": modes["failures"],
                "engine_failures": [engine["engine"] for engine in engines if not engine["ok"]],
                "cudaq": cudaq["status"],
                "tls": tls["status"],
                "provider_offline": provider["status"],
            },
            indent=2,
        )
    )
    return 0 if not failures else 1


if __name__ == "__main__":
    raise SystemExit(main())
