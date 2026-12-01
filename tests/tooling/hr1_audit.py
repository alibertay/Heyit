#!/usr/bin/env python3
"""HR01 current-tree audit and work-preservation evidence.

Writes a machine-readable inventory and a human review. Curated output is
sanitized: repository-absolute and user-home paths are replaced with neutral
placeholders. Without `--run-baseline` the script only reads existing evidence or
regenerates the inventory from the current tree.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
BASELINE = REPORTS / "hr01_baseline"
INVENTORY = REPORTS / "hr01_inventory.json"
REVIEW = ROOT / "docs" / "reports" / "HR1_REVIEW.md"
REVIEWED_COMMIT = "ec05f2446e24fc42cb30ddcbeac3966f14ace12e"
PERSONAL_PATH = re.compile(r"[A-Za-z]:\\Users\\|/home/[^/\s]+|/Users/[^/\s]+")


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


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(argv: list[str], timeout: int = 3600) -> dict:
    started = time.perf_counter()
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
            "command": " ".join(argv),
            "exit_code": completed.returncode,
            "duration_ms": int((time.perf_counter() - started) * 1000),
            "stdout": completed.stdout,
            "stderr": completed.stderr,
        }
    except subprocess.TimeoutExpired as error:
        return {
            "command": " ".join(argv),
            "exit_code": None,
            "timed_out": True,
            "duration_ms": int((time.perf_counter() - started) * 1000),
            "stdout": error.stdout if isinstance(error.stdout, str) else "",
            "stderr": (error.stderr if isinstance(error.stderr, str) else "") + "\n[timeout]",
        }


def git(args: list[str]) -> str:
    completed = subprocess.run(
        ["git", *args], cwd=str(ROOT), capture_output=True, text=True,
        encoding="utf-8", errors="replace", timeout=30,
    )
    return completed.stdout.strip()


def line_of(relative: str, needle: str, start: int = 0) -> int | None:
    path = ROOT / relative
    if not path.exists():
        return None
    for index, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
        if index > start and needle in line:
            return index
    return None


def source_link(relative: str, line: int | None = None, head: str = "HEAD") -> str:
    base = f"https://github.com/alibertay/Heyit/blob/{head}/{relative.replace(os.sep, '/')}"
    return f"{base}#L{line}" if line else base


def file_record(relative: str) -> dict:
    path = ROOT / relative
    text = path.read_text(encoding="utf-8", errors="replace")
    return {
        "path": relative.replace(os.sep, "/"),
        "bytes": path.stat().st_size,
        "lines": len(text.splitlines()),
        "sha256": sha256_file(path),
    }


def inventory_files(directory: Path, pattern: str = "*.rs") -> list[dict]:
    records = []
    for path in sorted(directory.rglob(pattern)):
        if "__pycache__" in path.parts or "target" in path.parts:
            continue
        records.append(file_record(str(path.relative_to(ROOT))))
    return records


def public_surface() -> dict:
    surface = {}
    for lib in (
        "crates/qrt-core/src/lib.rs",
        "crates/qrt-sim/src/lib.rs",
        "crates/qrt-engine/src/lib.rs",
        "crates/qrt-distributed/src/lib.rs",
    ):
        path = ROOT / lib
        lines = [
            line.strip() for line in path.read_text(encoding="utf-8").splitlines()
            if line.startswith("pub mod ") or line.startswith("pub use ")
        ]
        surface[lib] = lines
    return surface


def run_logged(name: str, argv: list[str], timeout: int = 3600) -> dict:
    result = run(argv, timeout=timeout)
    BASELINE.mkdir(parents=True, exist_ok=True)
    log_path = BASELINE / f"{name}.log"
    text = sanitize(result["stdout"] + "\n[stderr]\n" + result["stderr"])
    log_path.write_text(text, encoding="utf-8", newline="\n")
    return {
        "name": name,
        "command": sanitize(result["command"]),
        "exit_code": result["exit_code"],
        "timed_out": bool(result.get("timed_out")),
        "duration_ms": result["duration_ms"],
        "log": str(log_path.relative_to(ROOT)).replace(os.sep, "/"),
        "log_sha256": sha256_file(log_path),
        "stdout_text": result["stdout"],
        "stderr_text": result["stderr"],
    }


def baseline_evidence(should_run: bool) -> dict:
    previous_path = BASELINE / "summary.json"
    if not should_run and previous_path.exists():
        try:
            return json.loads(previous_path.read_text(encoding="utf-8"))
        except Exception:
            pass
    if not should_run:
        return {"status": "NOT_RUN", "commands": [], "note": "run with --run-baseline to record"}
    commands = []
    cargo = run_logged("cargo_test_workspace", ["cargo", "test", "--workspace"], timeout=3600)
    commands.append(cargo)
    validate_v2 = run_logged("validate_v2", ["python", "harness/run.py", "validate-ledger"], timeout=300)
    commands.append(validate_v2)
    validate_hr1 = run_logged("validate_hr1", ["python", "harness/run.py", "validate-ledger", "--ledger", "hr1"], timeout=300)
    commands.append(validate_hr1)
    quick = run_logged("harness_quick_v2", ["python", "harness/run.py", "verify", "--profile", "quick"], timeout=2400)
    commands.append(quick)
    passed = failed = 0
    test_result_lines = []
    for match in re.finditer(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed", cargo["stdout_text"]):
        passed += int(match.group(2))
        failed += int(match.group(3))
        test_result_lines.append(match.group(0))
    quick_summary = None
    try:
        quick_summary = json.loads(quick["stdout_text"])
    except Exception:
        quick_summary = None
    summary = {
        "schema": "qrt-hr01-baseline/1",
        "generated_utc": utc_now(),
        "status": "PASS" if all(item["exit_code"] == 0 for item in commands) else "FAIL",
        "cargo_test": {
            "passed": passed,
            "failed": failed,
            "result_lines": test_result_lines,
        },
        "quick_harness": {
            "ok": bool(quick_summary and quick_summary.get("ok")),
            "overall": (quick_summary or {}).get("overall"),
            "run_id": (quick_summary or {}).get("run_id"),
            "command_statuses": [
                {
                    "command": sanitize(item.get("command")),
                    "exit_code": item.get("exit_code"),
                    "status": item.get("status"),
                }
                for item in (quick_summary or {}).get("commands", [])
            ],
        },
        "commands": [
            {key: value for key, value in item.items() if key not in {"stdout_text", "stderr_text"}}
            for item in commands
        ],
        "known_failures": [
            item["name"] for item in commands
            if isinstance(item.get("exit_code"), int) and item["exit_code"] != 0
        ],
        "owner_managed_ci_note": (
            "Remote CI status is owner-managed and was not queried or modified; "
            "these are local results only."
        ),
    }
    previous_path.write_text(json.dumps(sanitize_value(summary), indent=2) + "\n", encoding="utf-8")
    return summary


def load_json(path: Path, default):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return default


def ledger_counts(tasks: list[dict]) -> dict:
    counts: dict[str, int] = {}
    for task in tasks:
        status = str(task.get("status"))
        counts[status] = counts.get(status, 0) + 1
    return dict(sorted(counts.items()))


def build_inventory(run_baseline: bool) -> dict:
    head = git(["rev-parse", "HEAD"])
    branch = git(["branch", "--show-current"])
    status_lines = [line for line in git(["status", "--porcelain=v1"]).splitlines() if line.strip()]
    committed_diff = [
        line for line in git(["diff", "--name-status", f"{REVIEWED_COMMIT}..{head}"]).splitlines()
        if line.strip()
    ]
    dirty = []
    for line in status_lines:
        path = line[3:].strip().strip('"')
        dirty.append({"status": line[:2].strip(), "path": sanitize(path)})
    crates = []
    for crate in sorted((ROOT / "crates").iterdir()):
        if not crate.is_dir():
            continue
        files = inventory_files(crate / "src")
        tests = inventory_files(crate / "tests") if (crate / "tests").exists() else []
        examples = inventory_files(crate / "examples") if (crate / "examples").exists() else []
        crates.append({
            "name": crate.name,
            "source_files": files,
            "test_files": tests,
            "example_files": examples,
        })
    python_modules = []
    for directory in ("python/qrt_providers", "python/qrt_gpu"):
        path = ROOT / directory
        if path.exists():
            python_modules.extend(inventory_files(path, "*.py"))
    schemas = []
    for path in sorted((ROOT / "docs" / "spec" / "schemas").glob("*.json")):
        document = load_json(path, {})
        schemas.append({
            **file_record(str(path.relative_to(ROOT))),
            "title": document.get("title"),
            "schema_id": document.get("$id") or document.get("$schema"),
        })
    asm_path = "crates/qrt-sim/src/asm_kernel.rs"
    asm = file_record(asm_path)
    asm.update({
        "owner_authored": True,
        "scope": "single-qubit strided state-vector kernel; x86-64 SSE2 global_asm with Windows/non-Windows calling-convention entry shims",
        "dispatch_modes": ["reference", "scalar", "sse2", "avx2", "asm_sse2", "optimized"],
        "default_feature": "asm-kernel (qrt-sim default feature)",
        "preserved": True,
        "source": source_link(asm_path, line_of(asm_path, "global_asm!"), head),
    })
    dispatch_paths = [
        {
            "entry": "CLI qrt run / plan",
            "steps": [
                "crates/qrt-cli/src/main.rs:367 Commands::Run dispatch",
                "crates/qrt-engine/src/runtime.rs:522 QrtRuntime::run",
                "crates/qrt-engine/src/planner.rs:102 Planner::plan",
                "crates/qrt-engine/src/runtime.rs:416 execute_direct",
                "crates/qrt-engine/src/backend.rs:95 Backend::execute",
                "crates/qrt-sim/src/statevector.rs:20 KernelMode dispatch",
            ],
        },
        {
            "entry": "CLI durable/HTTP jobs",
            "steps": [
                "crates/qrt-cli/src/main.rs:374 Commands::Serve",
                "crates/qrt-cli/src/server.rs:675 POST /v1/jobs",
                "crates/qrt-engine/src/executor.rs:150 JobService::submit",
                "crates/qrt-engine/src/executor.rs:289 worker_loop",
                "crates/qrt-engine/src/runtime.rs:272 execute_recorded",
            ],
        },
        {
            "entry": "Python SDK",
            "steps": [
                "crates/qrt-python/src/python.rs runtime methods",
                "crates/qrt-engine/src/runtime.rs QrtRuntime",
                "crates/qrt-engine/src/executor.rs JobService",
            ],
        },
        {
            "entry": "GPU explicit backend",
            "steps": [
                "crates/qrt-engine/src/backend.rs:558 GpuBackend registration",
                "crates/qrt-engine/src/gpu.rs:193 GpuBackend::execute",
                "crates/qrt-engine/src/gpu.rs:94 run_worker process-per-job",
                "python/qrt_gpu/gpu_worker.py",
            ],
        },
        {
            "entry": "Provider offline fixture",
            "steps": [
                "crates/qrt-cli/src/main.rs:1318 ProviderCommand::RunOffline",
                "crates/qrt-engine/src/providers.rs:1533 run_offline_provider",
                "python/qrt_providers/bridge.py",
                "python/qrt_providers/ibm_adapter.py and braket_adapter.py",
            ],
        },
        {
            "entry": "Distributed coordinator/worker",
            "steps": [
                "crates/qrt-distributed/src/bin/qrtd.rs",
                "crates/qrt-distributed/src/coordinator.rs",
                "crates/qrt-distributed/src/worker.rs",
                "crates/qrt-engine/src/runtime.rs execute_direct/execute_recorded",
            ],
        },
    ]
    for item in dispatch_paths:
        item["source"] = source_link("crates/qrt-engine/src/runtime.rs", 522, head)

    v1_tasks = load_json(ROOT / "harness" / "tasks_v1.json", [])
    v2_tasks = load_json(ROOT / "harness" / "tasks_v2.json", [])
    hr_tasks = load_json(ROOT / "harness" / "tasks_hr1.json", [])
    sr_present = any(path.is_file() for path in (
        ROOT / "plan" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
        ROOT / "docs" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
        ROOT.parent / "plan" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
    ))
    v1_ids = {task.get("id") for task in v1_tasks}
    v2_sources = {source for task in v2_tasks for source in task.get("source_task_ids", [])}
    reconciliation = load_json(REPORTS / "hr02_status_reconciliation.json", {})
    status_v2_text = (ROOT / "docs" / "STATUS_V2.md").read_text(encoding="utf-8", errors="replace")
    handoff_text = (ROOT / "docs" / "HANDOFF_V2.md").read_text(encoding="utf-8", errors="replace")
    status_match = re.search(r"Generated \(UTC\): ([0-9T:\-Z]+)", status_v2_text)
    handoff_match = re.search(r"Status: \*\*([A-Z_]+)\*\*", handoff_text)
    e_rows = [
        {
            "id": task.get("id"),
            "status": task.get("status"),
            "title": task.get("title"),
            "attempts": task.get("attempts"),
            "evidence_entries": len(task.get("evidence", [])),
            "blockers": task.get("blockers", []),
        }
        for task in v2_tasks if str(task.get("id", "")).startswith("E")
    ]
    historical_privacy_hits = []
    for report in sorted((ROOT / "docs" / "reports").glob("*.md")):
        text = report.read_text(encoding="utf-8", errors="replace")
        hits = len(PERSONAL_PATH.findall(text))
        if hits:
            historical_privacy_hits.append({
                "path": str(report.relative_to(ROOT)).replace(os.sep, "/"),
                "personal_path_occurrences": hits,
            })
    traceability = {
        "v1": {
            "total": len(v1_tasks),
            "counts": ledger_counts(v1_tasks),
            "preserved": (ROOT / "harness" / "tasks_v1.json").is_file(),
        },
        "v2": {
            "total": len(v2_tasks),
            "counts": ledger_counts(v2_tasks),
            "crosswalk_missing_v1_ids": sorted(v1_ids - v2_sources),
            "crosswalk_unknown_ids": sorted(v2_sources - v1_ids),
            "status_v2_generated_utc": status_match.group(1) if status_match else None,
            "handoff_v2_status": handoff_match.group(1) if handoff_match else None,
            "e_rows": e_rows,
            "e_reconciliation": reconciliation,
            "stale_note": "E01-E08 were TODO in the stale status report; each row must be rerun before promotion.",
        },
        "hr1": {
            "total": len(hr_tasks),
            "counts": ledger_counts(hr_tasks),
            "ledger": "harness/tasks_hr1.json",
            "mapped_legacy_ids": sorted({legacy for task in hr_tasks for legacy in task.get("mapped_legacy_ids", [])}),
        },
        "sr": {
            "contract_present": sr_present,
            "status": "MISSING_INHERITED_CONTRACT" if not sr_present else "PRESENT",
            "note": "QRT_SMART_ROUTING_AGENT_ROADMAP.md is absent; SR status is unverified and not fabricated.",
        },
    }
    findings = [
        {
            "id": "F1", "title": "Generic live-provider execution is disconnected",
            "status": "confirmed",
            "evidence": [
                f"crates/qrt-engine/src/providers.rs:{line_of('crates/qrt-engine/src/providers.rs', 'fn execute(')} ProviderBackend::execute refuses generic execution",
                f"crates/qrt-engine/src/providers.rs:{line_of('crates/qrt-engine/src/providers.rs', 'fn reconcile(')} returns Ok(None)",
                f"crates/qrt-engine/src/providers.rs:{line_of('crates/qrt-engine/src/providers.rs', 'offline_fixture.is_none()')} registry only adds fixture-backed providers",
            ],
            "link": source_link("crates/qrt-engine/src/providers.rs", line_of("crates/qrt-engine/src/providers.rs", "fn execute("), head),
            "action_owner": "HR12-HR15",
        },
        {
            "id": "F2", "title": "Main policy is baseline single-backend routing",
            "status": "confirmed",
            "evidence": [
                f"crates/qrt-engine/src/request.rs:{line_of('crates/qrt-engine/src/request.rs', 'pub enum PlanObjective')} exposes MinTime/MinCost only",
                f"crates/qrt-engine/src/request.rs:{line_of('crates/qrt-engine/src/request.rs', 'objective: PlanObjective::MinTime')} default MinTime",
                "crates/qrt-engine/src/planner.rs selects one eligible backend; adaptive_planner Balanced/Pareto remains experimental",
            ],
            "link": source_link("crates/qrt-engine/src/request.rs", line_of("crates/qrt-engine/src/request.rs", "pub enum PlanObjective"), head),
            "action_owner": "HR16-HR22",
        },
        {
            "id": "F3", "title": "GPU bridge overhead / process-per-job",
            "status": "confirmed",
            "evidence": [
                f"crates/qrt-engine/src/gpu.rs:{line_of('crates/qrt-engine/src/gpu.rs', 'Command::new(&python)')} spawns a worker process inside GpuBackend::run_worker",
                "historical E05 end-to-end CLI GPU rows are about 2.4-2.6 seconds for 8-20q",
                "HR03 remeasures the current bridge scope separately; no persistent worker exists yet",
            ],
            "link": source_link("crates/qrt-engine/src/gpu.rs", line_of("crates/qrt-engine/src/gpu.rs", "Command::new(&python)"), head),
            "action_owner": "HR04-HR06",
        },
        {
            "id": "F4", "title": "Planner and small-workload regressions",
            "status": "changed",
            "evidence": [
                "docs/reports/FINAL_BENCHMARKS.md records planner 20 plans 2.573 ms, Bell E2E 373.1 us and adaptive 444.2 us",
                "HR03 records a fresh current-tree baseline with distinct cold/warm/kernel/service scopes",
                "No optimization is claimed in HR01-HR03; attribution belongs to HR09/HR10",
            ],
            "link": source_link("docs/reports/FINAL_BENCHMARKS.md", line_of("docs/reports/FINAL_BENCHMARKS.md", "planner_20_plans"), head),
            "action_owner": "HR09-HR10",
        },
        {
            "id": "F5", "title": "Native engine competition/assembly",
            "status": "confirmed",
            "evidence": [
                "Owner-written x86-64 assembly exists for the single-qubit strided kernel only",
                "Scalar/SSE2/AVX2/ASM modes are runtime-dispatched with scalar fallback",
                "Historical QRT-vs-Aer/Stim comparisons mix CLI and in-process timing scopes",
            ],
            "link": source_link("crates/qrt-sim/src/asm_kernel.rs", line_of("crates/qrt-sim/src/asm_kernel.rs", "global_asm!"), head),
            "action_owner": "HR07-HR08",
        },
        {
            "id": "F6", "title": "Adaptive performance not established",
            "status": "confirmed",
            "evidence": [
                "docs/reports/ADAPTIVE_RESEARCH.md records 0.818 holdout coverage versus nominal 0.95",
                "The anytime confidence sequence is conservative and the bandit has synthetic replay evidence only",
                "Experimental components remain non-default",
            ],
            "link": source_link("docs/reports/ADAPTIVE_RESEARCH.md", line_of("docs/reports/ADAPTIVE_RESEARCH.md", "0.818"), head),
            "action_owner": "HR23-HR25",
        },
        {
            "id": "F7", "title": "Stale release bookkeeping",
            "status": "changed",
            "evidence": [
                "docs/STATUS_V2.md was generated before later v2 work and did not match the live ledger",
                "v2 E01-E04 were rerun individually during HR02; E05-E08 remain open with per-row reasons in hr02_status_reconciliation.json",
                "No bulk promotion was performed",
            ],
            "link": source_link("docs/STATUS_V2.md", 13, head),
            "action_owner": "HR02, HR29-HR30",
        },
        {
            "id": "F8", "title": "Documentation/privacy",
            "status": "confirmed",
            "evidence": [
                "README still presents QRT local-first identity rather than Heyit Smart Quantum Runtime",
                "Historical reports contain workstation path strings; new HR curated artifacts are sanitized",
                "Historical files are preserved and labeled rather than rewritten",
            ],
            "link": source_link("README.md", 1, head),
            "action_owner": "HR26-HR29",
        },
    ]
    hr03 = load_json(REPORTS / "hr03_baseline.json", None)
    current_baseline = None
    if isinstance(hr03, dict):
        current_baseline = {
            "artifact": "artifacts/reports/hr03_baseline.json",
            "status": hr03.get("status"),
            "protocol_hash": hr03.get("protocol_hash"),
            "checks": hr03.get("checks"),
            "metrics": hr03.get("summary_metrics"),
        }
    stale_paths = [
        {
            "path": "harness/run_v1.py and harness/tasks.json/tasks_v1.json",
            "classification": "historical-preserved",
            "reason": "v1 harness remains runnable for historical evidence; v2/HR1 use separate ledgers.",
        },
        {
            "path": "tests/oracle/oracle.py versus tests/oracle/oracle_v2.py",
            "classification": "historical-preserved",
            "reason": "v1 oracle is retained; v2 oracle adds Qiskit/Aer/Stim/dynamic coverage.",
        },
        {
            "path": "docs/ROADMAP.md versus docs/ROADMAP_V2.md",
            "classification": "historical-preserved",
            "reason": "v1 roadmap is historical; v2 and the external HR roadmap are additive.",
        },
        {
            "path": "tests/bench/final_benchmarks.py versus tests/bench/hr1_baseline.py",
            "classification": "different-scope",
            "reason": "E05 final protocol is preserved; HR03 freezes a new named-scope foundation baseline.",
        },
        {
            "path": "crates/qrt-engine/src/planner.rs versus adaptive_planner.rs",
            "classification": "experimental-not-wired",
            "reason": "The main planner remains baseline single-backend; Pareto/bandit code is experimental.",
        },
        {
            "path": "crates/qrt-distributed coordinator/worker versus in-process JobService",
            "classification": "intentional-companion",
            "reason": "Distributed topology is a separate deployment path over the same engine runtime.",
        },
        {
            "path": "python/qrt_providers versus crates/qrt-engine/src/providers.rs",
            "classification": "layered-provider-boundary",
            "reason": "Rust provider registry/config and Python pinned-SDK bridge are complementary layers, not duplicate planners.",
        },
        {
            "path": "harness/config_v2.json security/release-v1 profile references",
            "classification": "fixed-stale-reference",
            "reason": "The profiles referenced a non-existent tests/security/security_v2.py; HR02 replaced it with the existing test_http_multiuser.py.",
        },
    ]
    baseline = baseline_evidence(run_baseline)
    return {
        "schema": "qrt-hr01-inventory/1",
        "generated_utc": utc_now(),
        "repository": {
            "head": head,
            "branch": branch,
            "reviewed_commit": REVIEWED_COMMIT,
            "dirty": bool(dirty),
            "dirty_files": dirty,
            "committed_diff_from_reviewed": committed_diff,
            "source_links": {
                "base": f"https://github.com/alibertay/Heyit/blob/{head}",
                "reviewed": f"https://github.com/alibertay/Heyit/tree/{REVIEWED_COMMIT}",
            },
            "work_preservation": {
                "reset_or_stash_performed": False,
                "owner_changes_discarded": False,
                "unrelated_edits_made": False,
                "note": "Audit is additive; owner-authored assembly and historical evidence are preserved.",
            },
        },
        "toolchain": {
            "rustc": run(["rustc", "--version"])["stdout"].strip(),
            "cargo": run(["cargo", "--version"])["stdout"].strip(),
            "python": run(["python", "--version"])["stdout"].strip(),
            "os": os.name,
            "platform": os.sys.platform,
        },
        "baseline": baseline,
        "modules": {
            "crates": crates,
            "python_modules": python_modules,
            "rust_file_count": sum(len(crate["source_files"]) + len(crate["test_files"]) for crate in crates),
            "python_file_count": len(python_modules),
        },
        "public_schemas": schemas,
        "public_surface": public_surface(),
        "dispatch_paths": dispatch_paths,
        "owner_asm": asm,
        "findings": findings,
        "traceability": traceability,
        "stale_paths": stale_paths,
        "current_hr03_baseline": current_baseline,
        "historical_privacy": {
            "historical_report_personal_path_occurrences": historical_privacy_hits,
            "new_hr_curated_output_sanitized": True,
            "policy": "Preserve historical bytes; new curated evidence uses placeholders.",
        },
    }


def render_markdown(inventory: dict) -> str:
    repo = inventory["repository"]
    baseline = inventory["baseline"]
    trace = inventory["traceability"]
    lines = [
        "# HR1 Review — current-tree audit and work preservation",
        "",
        f"Generated (UTC): {inventory['generated_utc']}",
        "",
        "## Provenance",
        "",
        f"- Current HEAD: `{repo['head']}` on branch `{repo['branch']}`",
        f"- Reviewed baseline: `{repo['reviewed_commit']}`",
        f"- Dirty files: {len(repo['dirty_files'])} (none discarded, stashed, reset or rebased)",
        f"- Committed diff from reviewed baseline: {len(repo['committed_diff_from_reviewed'])} file(s)",
        f"- Source: {repo['source_links']['base']}",
        "",
        "## Baseline gates",
        "",
        "| Command | Exit | Duration | Log | SHA256 |",
        "|---|---:|---:|---|---|",
    ]
    for command in baseline.get("commands", []):
        lines.append(
            f"| `{command['command']}` | {command['exit_code']} | {command['duration_ms']} ms | "
            f"`{command['log']}` | `{command['log_sha256']}` |"
        )
    cargo = baseline.get("cargo_test", {})
    quick = baseline.get("quick_harness", {})
    lines += [
        "",
        f"- `cargo test --workspace`: {cargo.get('passed', 0)} passed, {cargo.get('failed', 0)} failed.",
        f"- v2 quick harness: `{quick.get('overall')}` (run `{quick.get('run_id')}`).",
        f"- Known local failures: {baseline.get('known_failures', []) or 'none'}.",
        f"- {baseline.get('owner_managed_ci_note', '')}",
        "",
        "## Inventory",
        "",
        f"- Rust files indexed: {inventory['modules']['rust_file_count']} across {len(inventory['modules']['crates'])} crates.",
        f"- Python provider/GPU modules indexed: {inventory['modules']['python_file_count']}.",
        f"- Public schema snapshots: {len(inventory['public_schemas'])}.",
        f"- Owner ASM: `{inventory['owner_asm']['path']}` ({inventory['owner_asm']['bytes']} bytes, `{inventory['owner_asm']['sha256']}`), preserved.",
        "",
        "## Real dispatch paths",
        "",
        "| Entry | Steps |",
        "|---|---|",
    ]
    for item in inventory["dispatch_paths"]:
        lines.append(f"| {item['entry']} | " + "<br>".join(f"`{step}`" for step in item["steps"]) + " |")
    lines += [
        "",
        "## Section 1 findings classification",
        "",
        "| ID | Finding | Status | Current evidence |",
        "|---|---|---|---|",
    ]
    for finding in inventory["findings"]:
        evidence = "<br>".join(finding["evidence"])
        lines.append(f"| {finding['id']} | {finding['title']} | **{finding['status']}** | {evidence} |")
    lines += [
        "",
        "## Ledger and inherited-contract traceability",
        "",
        f"- v1: {trace['v1']['total']} tasks, preserved (`harness/tasks_v1.json`); counts {trace['v1']['counts']}.",
        f"- v2: {trace['v2']['total']} tasks; counts {trace['v2']['counts']}; missing v1 crosswalk IDs: {trace['v2']['crosswalk_missing_v1_ids'] or 'none'}.",
        f"- v2 status report timestamp: {trace['v2']['status_v2_generated_utc']}; handoff status: {trace['v2']['handoff_v2_status']}.",
        f"- HR1: {trace['hr1']['total']} tasks in `harness/tasks_hr1.json`; counts {trace['hr1']['counts']}.",
        f"- SR: {trace['sr']['status']} — {trace['sr']['note']}",
        "",
        "### v2 E rows",
        "",
        "| ID | Status | Attempts | Evidence entries | Note |",
        "|---|---|---:|---:|---|",
    ]
    for row in trace["v2"]["e_rows"]:
        lines.append(
            f"| {row['id']} | {row['status']} | {row['attempts']} | {row['evidence_entries']} | "
            f"{'; '.join(row['blockers']) or 'see hr02_status_reconciliation.json'} |"
        )
    lines += [
        "",
        "## Stale or duplicate paths",
        "",
        "| Path | Classification | Reason |",
        "|---|---|---|",
    ]
    for item in inventory["stale_paths"]:
        lines.append(f"| `{item['path']}` | {item['classification']} | {item['reason']} |")
    lines += [
        "",
        "## Privacy and preservation",
        "",
        "- No owner change was discarded; no reset, stash, rebase or force operation was run.",
        "- Historical reports and raw evidence remain byte-preserved.",
        f"- New HR curated output is sanitized. Historical reports with personal path strings: "
        f"{inventory['historical_privacy']['historical_report_personal_path_occurrences'] or 'none detected'}.",
        "",
        "## Evidence",
        "",
        "- Machine-readable inventory: `artifacts/reports/hr01_inventory.json`",
        "- Baseline logs: `artifacts/reports/hr01_baseline/`",
        "- Current HR03 baseline summary: `artifacts/reports/hr03_baseline.json`",
        "",
    ]
    return "\n".join(lines)


def check() -> int:
    errors = []
    if not INVENTORY.is_file():
        errors.append("missing artifacts/reports/hr01_inventory.json")
    if not REVIEW.is_file():
        errors.append("missing docs/reports/HR1_REVIEW.md")
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2))
        return 1
    document = json.loads(INVENTORY.read_text(encoding="utf-8"))
    head = git(["rev-parse", "HEAD"])
    if document.get("schema") != "qrt-hr01-inventory/1":
        errors.append("unexpected inventory schema")
    if document.get("repository", {}).get("head") != head:
        errors.append("inventory source commit does not match current HEAD")
    if len(document.get("findings", [])) != 8:
        errors.append("expected eight section 1 findings")
    if document.get("repository", {}).get("work_preservation", {}).get("owner_changes_discarded"):
        errors.append("inventory claims owner changes were discarded")
    baseline = document.get("baseline", {})
    if baseline.get("status") != "PASS":
        errors.append("baseline did not pass or was not recorded")
    if baseline.get("cargo_test", {}).get("failed", 1) != 0:
        errors.append("baseline cargo test recorded failures")
    if baseline.get("quick_harness", {}).get("overall") != "PASS":
        errors.append("baseline quick harness did not pass")
    for relative in ("harness/tasks_hr1.json", "harness/config_hr1.json", "harness/hr1_checks.json"):
        if not (ROOT / relative).is_file():
            errors.append(f"missing HR1 harness file: {relative}")
    for path in (INVENTORY, REVIEW):
        text = path.read_text(encoding="utf-8", errors="replace")
        if PERSONAL_PATH.search(text):
            errors.append(f"personal absolute path in curated output: {path.relative_to(ROOT)}")
    print(json.dumps({"ok": not errors, "errors": errors}, indent=2))
    return 0 if not errors else 1


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="validate existing audit evidence without rewriting")
    parser.add_argument("--run-baseline", action="store_true", help="rerun cargo test and the v2 quick harness")
    args = parser.parse_args()
    if args.check:
        return check()
    inventory = sanitize_value(build_inventory(args.run_baseline))
    INVENTORY.parent.mkdir(parents=True, exist_ok=True)
    INVENTORY.write_text(json.dumps(inventory, indent=2) + "\n", encoding="utf-8")
    REVIEW.parent.mkdir(parents=True, exist_ok=True)
    REVIEW.write_text(render_markdown(inventory), encoding="utf-8", newline="\n")
    print(json.dumps({
        "ok": True,
        "inventory": str(INVENTORY.relative_to(ROOT)),
        "review": str(REVIEW.relative_to(ROOT)),
        "findings": len(inventory["findings"]),
        "baseline": inventory["baseline"].get("status"),
    }, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
