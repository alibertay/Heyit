#!/usr/bin/env python3
"""QRT v2 completion harness.

Extends the historical v1 harness while preserving its files/evidence. The v2
ledger is the source of truth for the completion roadmap; the original 64-task
ledger remains immutable in harness/tasks_v1.json.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
import uuid
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HARNESS = ROOT / "harness"
TASKS_PATH = HARNESS / "tasks_v2.json"
V1_TASKS_PATH = HARNESS / "tasks_v1.json"
CHECKS_PATH = HARNESS / "v2_checks.json"
CONFIG_PATH = HARNESS / "config_v2.json"
STATE_PATH = ROOT / ".harness" / "state_v2.json"
RUNS_DIR = ROOT / "artifacts" / "runs"
REPORTS_DIR = ROOT / "artifacts" / "reports"
PYTOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")

STATUSES = {"TODO", "IN_PROGRESS", "FAILED", "DONE", "MANDATORY_ENV_BLOCKED", "LIVE_EXEMPT"}
RESEARCH_DECISIONS = {"PROMOTED", "BASELINE_RETAINED", "INCONCLUSIVE"}

_old_spec = importlib.util.spec_from_file_location("qrt_harness_v1", HARNESS / "run_v1.py")
old = importlib.util.module_from_spec(_old_spec)
_old_spec.loader.exec_module(old)

SECRET_PATTERNS = old.SECRET_PATTERNS


def redact(text: str) -> str:
    return old.redact(text)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8", errors="replace")).hexdigest()


def atomic_write_text(path: Path, text: str) -> None:
    old.atomic_write_text(path, text)


def atomic_write_json(path: Path, value) -> None:
    old.atomic_write_json(path, value)


def load_json(path: Path):
    with path.open("r", encoding="utf-8") as handle:
        return json.load(handle)


def load_tasks() -> list[dict]:
    tasks = load_json(TASKS_PATH)
    if not isinstance(tasks, list):
        raise ValueError("v2 ledger must be a JSON array")
    return tasks


def load_checks() -> dict:
    if not CHECKS_PATH.exists():
        return {}
    return load_json(CHECKS_PATH)


def load_config() -> dict:
    config = load_json(CONFIG_PATH)
    if config.get("schema_version") != 2:
        raise ValueError("unsupported v2 harness config schema")
    return config


def v2_validate(tasks: list[dict], v1_tasks: list[dict] | None = None) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    ids = [t.get("id") for t in tasks]
    if len(ids) != 61:
        errors.append(f"v2 ledger must contain 61 tasks, found {len(ids)}")
    if len(ids) != len(set(ids)):
        errors.append("task ids are not unique")
    by_id = {t.get("id"): t for t in tasks}
    for task in tasks:
        task_id = task.get("id")
        if not task_id:
            errors.append("task with no id")
            continue
        for key in ("title", "depends_on", "scope", "status", "acceptance", "checks", "attempts", "evidence", "blockers", "mandatory"):
            if key not in task:
                errors.append(f"{task_id}: missing field {key}")
        if task.get("status") not in STATUSES:
            errors.append(f"{task_id}: invalid status {task.get('status')!r}")
        if task.get("scope") not in {"mandatory", "live-exempt"}:
            errors.append(f"{task_id}: invalid v2 scope")
        for dep in task.get("depends_on", []):
            if dep not in by_id:
                errors.append(f"{task_id}: missing dependency {dep}")
        if not task.get("acceptance"):
            errors.append(f"{task_id}: empty acceptance")
        evidence = task.get("evidence", [])
        if task.get("status") == "DONE":
            if not evidence:
                errors.append(f"{task_id}: DONE without evidence")
            if task.get("mandatory") is not True:
                errors.append(f"{task_id}: non-mandatory task cannot be DONE in v2 without explicit policy")
            for entry in evidence:
                if entry.get("status") != "pass" or entry.get("exit_code") != 0:
                    errors.append(f"{task_id}: DONE evidence is not passing")
        if task.get("status") == "MANDATORY_ENV_BLOCKED":
            if not task.get("blockers"):
                errors.append(f"{task_id}: blocked task lacks blocker attempts/reason")
        if task.get("status") == "LIVE_EXEMPT":
            if task_id not in {"Q19", "Q20"}:
                errors.append(f"{task_id}: only Q19/Q20 may be LIVE_EXEMPT")
            if "NOT_RUN_NO_AUTHORIZATION" not in task.get("blockers", []):
                errors.append(f"{task_id}: live exemption lacks NOT_RUN_NO_AUTHORIZATION")
        decision = task.get("research_decision")
        if decision is not None and decision not in RESEARCH_DECISIONS:
            errors.append(f"{task_id}: invalid research decision {decision!r}")
        if task_id in {"A13", "A19"} and task.get("status") == "DONE" and decision not in RESEARCH_DECISIONS:
            errors.append(f"{task_id}: research task requires an explicit decision")
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            errors.append(f"dependency cycle at {node}")
            return
        visiting.add(node)
        for dep in by_id.get(node, {}).get("depends_on", []):
            if dep in by_id:
                visit(dep)
        visiting.remove(node)
        visited.add(node)

    for task_id in by_id:
        visit(task_id)
    if v1_tasks:
        v1_ids = {t.get("id") for t in v1_tasks}
        if len(v1_ids) != 64:
            errors.append(f"historical v1 ledger has {len(v1_ids)} ids, expected 64")
        sources = {s for t in tasks for s in t.get("source_task_ids", [])}
        missing = sorted(v1_ids - sources)
        if missing:
            errors.append(f"v2 crosswalk misses historical IDs: {missing}")
        unknown = sorted(sources - v1_ids)
        if unknown:
            errors.append(f"v2 crosswalk references unknown historical IDs: {unknown}")
    return errors, warnings


def blocked_chains(tasks: list[dict]) -> dict[str, list[str]]:
    by_id = {t["id"]: t for t in tasks}
    chains: dict[str, list[str]] = {}
    for task in tasks:
        if task["status"] in {"DONE", "LIVE_EXEMPT"}:
            continue
        reasons = []
        for dep in task.get("depends_on", []):
            dep_task = by_id.get(dep, {})
            if dep_task.get("status") in {"MANDATORY_ENV_BLOCKED", "FAILED"}:
                reasons.append(f"dependency {dep} is {dep_task['status']}")
        if task["status"] == "MANDATORY_ENV_BLOCKED":
            reasons.extend(task.get("blockers", []))
        if reasons:
            chains[task["id"]] = reasons
    return chains


def eligible_tasks(tasks: list[dict]) -> list[dict]:
    by_id = {t["id"]: t for t in tasks}
    ready = []
    for task in tasks:
        if task["status"] not in {"TODO", "IN_PROGRESS", "FAILED"}:
            continue
        if all(by_id.get(dep, {}).get("status") in {"DONE", "LIVE_EXEMPT"} for dep in task["depends_on"]):
            ready.append(task)
    ready.sort(key=lambda t: t["id"])
    return ready


def mandatory_gate(tasks: list[dict]) -> list[str]:
    problems = []
    for task in tasks:
        if not task.get("mandatory"):
            continue
        if task["status"] != "DONE":
            problems.append(f"{task['id']} is {task['status']}")
    return problems


def system_facts() -> dict:
    facts = old.system_facts()
    try:
        nvidia = shutil.which("nvidia-smi")
        if nvidia:
            result = subprocess.run(
                [nvidia, "--query-gpu=name,driver_version,memory.total", "--format=csv,noheader"],
                capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=20,
            )
            facts["nvidia_smi"] = redact(result.stdout.strip() or result.stderr.strip())[:1000]
        else:
            facts["nvidia_smi"] = "not found"
    except Exception as error:  # noqa: BLE001
        facts["nvidia_smi"] = f"probe error: {type(error).__name__}"
    facts["tool_venv"] = str(PYTOOLS) if PYTOOLS.exists() else "missing"
    if PYTOOLS.exists():
        probe = subprocess.run(
            [str(PYTOOLS), "-c", "import sys, importlib.util as u; mods=['qiskit','qiskit_aer','qiskit_ibm_runtime','braket','pyqir','stim','numpy','scipy','cupy']; print(sys.version.split()[0]); print({m: bool(u.find_spec(m)) for m in mods})"],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        facts["tool_python"] = redact(probe.stdout.strip())[:1500]
        if probe.returncode != 0:
            facts["tool_python_error"] = redact(probe.stderr.strip())[:500]
        gpu = subprocess.run(
            [str(PYTOOLS), "-c", "import cupy as cp; print(cp.cuda.runtime.getDeviceCount()); print(cp.cuda.runtime.getDeviceProperties(0)['name'].decode()); print(cp.cuda.Device(0).mem_info)"],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=180,
        )
        facts["gpu_probe_ok"] = gpu.returncode == 0
        facts["gpu_probe"] = redact(gpu.stdout.strip())[:1000]
        if gpu.returncode != 0:
            facts["gpu_probe_error"] = redact(gpu.stderr.strip())[:800]
    try:
        wsl = shutil.which("wsl.exe") or shutil.which("wsl")
        if wsl:
            result = subprocess.run(
                [wsl, "-l", "-v"], capture_output=True, timeout=20
            )
            facts["wsl_present"] = True
            facts["wsl_status_bytes"] = len(result.stdout or b"")
    except Exception:  # noqa: BLE001
        pass
    return facts


def make_run_dir(label: str):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_id = f"{stamp}-{label}-{uuid.uuid4().hex[:8]}"
    path = RUNS_DIR / run_id
    path.mkdir(parents=True, exist_ok=True)
    return run_id, path


def normalized_argv(argv: list[str]) -> list[str]:
    out = []
    for part in argv:
        if part == "python":
            out.append(sys.executable)
        elif part == "@PYTOOLS@":
            out.append(str(PYTOOLS))
        elif part == "@PYTHON@":
            out.append(sys.executable)
        else:
            out.append(part)
    return out


def execute(argv: list[str], run_dir: Path, timeout: float, facts: dict) -> dict:
    return old.execute_command(normalized_argv(argv), run_dir, timeout, facts)


def write_state(patch: dict) -> None:
    state = {}
    if STATE_PATH.exists():
        try:
            state = load_json(STATE_PATH)
        except Exception:
            state = {"note": "corrupt v2 checkpoint replaced"}
    state.update(patch)
    state["updated_utc"] = utc_now()
    atomic_write_json(STATE_PATH, state)


def summary_task(task: dict) -> dict:
    return {key: task.get(key) for key in (
        "id", "title", "status", "mandatory", "scope", "depends_on", "acceptance",
        "attempts", "evidence", "blockers", "next_action", "research_decision",
        "source_task_ids", "last_tested_tree",
    )}


def cmd_doctor(args) -> int:
    facts = system_facts()
    REPORTS_DIR.mkdir(parents=True, exist_ok=True)
    atomic_write_json(REPORTS_DIR / "doctor_v2.json", facts)
    ok = facts.get("rustc") not in {"not found", None} and facts.get("cargo") not in {"not found", None}
    print(json.dumps({"ok": ok, "facts": facts}, indent=2))
    write_state({"last_doctor": facts, "last_doctor_ok": ok})
    return 0 if ok else 1


def cmd_validate(args) -> int:
    tasks = load_tasks()
    v1 = load_json(V1_TASKS_PATH)
    errors, warnings = v2_validate(tasks, v1)
    print(json.dumps({
        "ok": not errors,
        "mandatory": sum(1 for t in tasks if t["mandatory"]),
        "live_exempt": sum(1 for t in tasks if t["status"] == "LIVE_EXEMPT"),
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": blocked_chains(tasks),
    }, indent=2))
    write_state({"last_ledger_validation": {"ok": not errors, "errors": errors}})
    return 0 if not errors else 1


def cmd_next(args) -> int:
    tasks = load_tasks()
    errors, _ = v2_validate(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2))
        return 1
    ready = eligible_tasks(tasks)
    result = {
        "ok": True,
        "next": summary_task(ready[0]) if ready else None,
        "eligible": [summary_task(t) for t in ready[:12]],
        "blocked_chains": blocked_chains(tasks),
    }
    print(json.dumps(result, indent=2))
    write_state({"last_next": result["next"]})
    return 0


def task_checks(task: dict, checks_map: dict) -> list[list[str]]:
    override = checks_map.get(task["id"], {})
    if isinstance(override, dict):
        return override.get("commands", [])
    if isinstance(override, list):
        return override
    return task.get("checks", [])


def cmd_task(args) -> int:
    tasks = load_tasks()
    errors, _ = v2_validate(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2))
        return 1
    task = next((t for t in tasks if t["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": f"unknown v2 task {args.task}"}, indent=2))
        return 1
    if task["status"] == "LIVE_EXEMPT":
        print(json.dumps({"ok": True, "task": task["id"], "status": "LIVE_EXEMPT", "blockers": task["blockers"]}, indent=2))
        return 0
    checks_map = load_checks()
    checks = task_checks(task, checks_map)
    if not checks:
        print(json.dumps({"ok": False, "task": task["id"], "error": "no registered v2 checks; implement and register acceptance commands"}, indent=2))
        return 2
    config = load_config()
    facts = system_facts()
    run_id, run_dir = make_run_dir(f"task-{task['id']}")
    atomic_write_json(run_dir / "environment.json", {"run_id": run_id, "task": task["id"], "created_utc": utc_now(), "environment": facts})
    results = []
    for argv in checks:
        print(f"[task {task['id']}] {' '.join(argv)}", file=sys.stderr)
        results.append(execute(argv, run_dir, config["command_timeout_seconds"], facts))
        if results[-1]["status"] != "pass":
            break
    failed = any(r["status"] == "fail" for r in results)
    timed_out = any(r["status"] == "timeout" for r in results)
    blocked = any(r["status"] == "blocked" for r in results)
    overall = "PASS" if len(results) == len(checks) and not failed and not timed_out and not blocked else (
        "MANDATORY_ENV_BLOCKED" if blocked else ("FAIL" if (failed or timed_out) else "FAIL")
    )
    task["attempts"] = int(task.get("attempts", 0)) + 1
    task["last_tested_tree"] = facts.get("git_commit")
    evidence = []
    for r in results:
        evidence.append({
            "run_id": run_id, "command": r["command"], "exit_code": r["exit_code"],
            "status": r["status"], "started_utc": r["started_utc"],
            "duration_ms": r["duration_ms"], "log_sha256": r["log_sha256"],
            "stdout_path": r["stdout_path"], "stderr_path": r["stderr_path"],
            "environment": r["environment"],
        })
    if overall == "PASS":
        task["status"] = "DONE"
        task["evidence"] = evidence
        task["blockers"] = []
        task["next_action"] = None
    elif overall == "MANDATORY_ENV_BLOCKED":
        task["status"] = "MANDATORY_ENV_BLOCKED"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["blockers"] = [r["stderr_path"] for r in results if r["status"] == "blocked"]
        task["next_action"] = "Retry after documented environment/dependency recovery."
    else:
        task["status"] = "FAILED"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["next_action"] = "Inspect logs, repair, rerun the registered acceptance commands."
    atomic_write_json(TASKS_PATH, tasks)
    summary = {
        "ok": overall == "PASS", "task": task["id"], "status": task["status"],
        "overall": overall, "run_id": run_id, "results": results,
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", summary)
    print(json.dumps(summary, indent=2))
    write_state({"last_task": {"id": task["id"], "overall": overall, "run_id": run_id}})
    return 0 if overall == "PASS" else 1


def cmd_verify(args) -> int:
    config = load_config()
    profile_name = args.profile
    profiles = config.get("profiles", {})
    if profile_name not in profiles:
        print(json.dumps({"ok": False, "error": f"unknown profile {profile_name}"}, indent=2))
        return 1
    profile = profiles[profile_name]
    tasks = load_tasks()
    errors, _ = v2_validate(tasks, load_json(V1_TASKS_PATH))
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2))
        return 1
    ledger_problems = mandatory_gate(tasks) if profile.get("mandatory_ledger") else []
    if ledger_problems and profile.get("mandatory_ledger"):
        result = {"ok": False, "profile": profile_name, "error": "mandatory v2 ledger gate failed", "problems": ledger_problems}
        print(json.dumps(result, indent=2))
        write_state({"last_verify": result})
        return 1
    facts = system_facts()
    run_id, run_dir = make_run_dir(f"verify-{profile_name}")
    atomic_write_json(run_dir / "environment.json", {"run_id": run_id, "profile": profile_name, "created_utc": utc_now(), "environment": facts})
    results = []
    for argv in profile.get("commands", []):
        print(f"[verify {profile_name}] {' '.join(argv)}", file=sys.stderr)
        results.append(execute(argv, run_dir, int(profile.get("timeout_seconds", config["command_timeout_seconds"])), facts))
    failed = [r for r in results if r["status"] == "fail"]
    timed_out = [r for r in results if r["status"] == "timeout"]
    blocked = [r for r in results if r["status"] == "blocked"]
    allow_blocked = bool(profile.get("allow_blocked"))
    ok = not failed and not timed_out and (not blocked or allow_blocked)
    overall = "FAIL" if (failed or timed_out) else ("MANDATORY_ENV_BLOCKED" if blocked else "PASS")
    summary = {
        "ok": ok, "profile": profile_name, "overall": overall, "run_id": run_id,
        "commands": results, "ledger_problems": ledger_problems,
        "live_exempt": [t["id"] for t in tasks if t["status"] == "LIVE_EXEMPT"],
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", summary)
    print(json.dumps(summary, indent=2))
    write_state({"last_verify": {"profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id}})
    return 0 if ok else 1


def cmd_block(args) -> int:
    tasks = load_tasks()
    task = next((t for t in tasks if t["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": "unknown task"}, indent=2))
        return 1
    if task.get("status") == "LIVE_EXEMPT":
        print(json.dumps({"ok": False, "error": "live-exempt tasks cannot be changed"}, indent=2))
        return 1
    if len(args.reason) < 20:
        print(json.dumps({"ok": False, "error": "substantive blocker reason required"}, indent=2))
        return 1
    task["status"] = "MANDATORY_ENV_BLOCKED"
    task["blockers"] = [args.reason]
    task["next_action"] = "Provide the documented external environment requirement or retry setup."
    atomic_write_json(TASKS_PATH, tasks)
    print(json.dumps({"ok": True, "task": task["id"], "status": task["status"]}, indent=2))
    return 0


def build_status() -> str:
    tasks = load_tasks()
    lines = [
        "# QRT v2 Completion Status", "",
        f"Generated (UTC): {utc_now()}", "",
        "Derived from `harness/tasks_v2.json`. LIVE_EXEMPT and MANDATORY_ENV_BLOCKED",
        "are not counted as passes. Historical v1 evidence remains in",
        "`harness/tasks_v1.json` and `docs/STATUS.md`.", "",
        "| Metric | Count |", "|---|---:|",
        f"| Total v2 tasks | {len(tasks)} |",
        f"| Mandatory | {sum(1 for t in tasks if t['mandatory'])} |",
        f"| DONE | {sum(1 for t in tasks if t['status']=='DONE')} |",
        f"| LIVE_EXEMPT | {sum(1 for t in tasks if t['status']=='LIVE_EXEMPT')} |",
        f"| MANDATORY_ENV_BLOCKED | {sum(1 for t in tasks if t['status']=='MANDATORY_ENV_BLOCKED')} |",
        f"| FAILED | {sum(1 for t in tasks if t['status']=='FAILED')} |",
        f"| TODO/IN_PROGRESS | {sum(1 for t in tasks if t['status'] in {'TODO','IN_PROGRESS'})} |",
        "", "## Tasks not DONE", "",
    ]
    pending = [t for t in tasks if t["status"] not in {"DONE", "LIVE_EXEMPT"}]
    if not pending:
        lines.append("None.")
    else:
        for t in pending:
            lines.append(f"- **{t['id']}** {t['status']} — {t['title']}")
    lines += ["", "## Research decisions", ""]
    for t in tasks:
        if t.get("research_decision"):
            lines.append(f"- {t['id']}: {t['research_decision']}")
    lines.append("")
    return "\n".join(lines)


def cmd_report(args) -> int:
    tasks = load_tasks()
    errors, warnings = v2_validate(tasks, load_json(V1_TASKS_PATH))
    markdown = build_status()
    atomic_write_text(ROOT / "docs" / "STATUS_V2.md", markdown)
    summary = {
        "ok": not errors,
        "mandatory_total": sum(1 for t in tasks if t["mandatory"]),
        "mandatory_done": sum(1 for t in tasks if t["mandatory"] and t["status"] == "DONE"),
        "mandatory_failed": sum(1 for t in tasks if t["mandatory"] and t["status"] == "FAILED"),
        "mandatory_blocked": sum(1 for t in tasks if t["mandatory"] and t["status"] == "MANDATORY_ENV_BLOCKED"),
        "live_exempt": sum(1 for t in tasks if t["status"] == "LIVE_EXEMPT"),
        "done": sum(1 for t in tasks if t["status"] == "DONE"),
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": blocked_chains(tasks),
        "research_decisions": {t["id"]: t.get("research_decision") for t in tasks if t.get("research_decision")},
        "source_commit": system_facts().get("git_commit"),
    }
    atomic_write_json(REPORTS_DIR / "status_v2.json", summary)
    print(json.dumps(summary, indent=2))
    write_state({"last_report": summary})
    return 0 if not errors else 1


def cmd_resume(args) -> int:
    tasks = load_tasks()
    errors, warnings = v2_validate(tasks, load_json(V1_TASKS_PATH))
    ready = eligible_tasks(tasks) if not errors else []
    state = {}
    if STATE_PATH.exists():
        try:
            state = load_json(STATE_PATH)
        except Exception as error:
            state = {"checkpoint_error": str(error)}
    result = {
        "ok": not errors,
        "environment": system_facts(),
        "ledger_errors": errors,
        "ledger_warnings": warnings,
        "next": summary_task(ready[0]) if ready else None,
        "blocked_chains": blocked_chains(tasks),
        "last_state": state,
        "live_exempt": [t["id"] for t in tasks if t["status"] == "LIVE_EXEMPT"],
    }
    print(json.dumps(result, indent=2))
    write_state({"last_resume": {"next": result["next"], "at": utc_now()}})
    return 0 if not errors else 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="QRT v2 completion harness")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("doctor")
    sub.add_parser("validate-ledger")
    sub.add_parser("next")
    task = sub.add_parser("task")
    task.add_argument("--task", required=True)
    verify = sub.add_parser("verify")
    verify.add_argument("--profile", required=True)
    sub.add_parser("report")
    sub.add_parser("resume")
    block = sub.add_parser("block")
    block.add_argument("--task", required=True)
    block.add_argument("--reason", required=True)
    args = parser.parse_args(argv)
    handlers = {
        "doctor": cmd_doctor, "validate-ledger": cmd_validate, "next": cmd_next,
        "task": cmd_task, "verify": cmd_verify, "report": cmd_report,
        "resume": cmd_resume, "block": cmd_block,
    }
    try:
        return handlers[args.command](args)
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}",
                          "trace": redact(traceback.format_exc())}, indent=2))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
