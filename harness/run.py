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

HR2_TASKS_PATH = HARNESS / "tasks_hr2.json"
HR2_CHECKS_PATH = HARNESS / "hr2_checks.json"
HR2_CONFIG_PATH = HARNESS / "config_hr2.json"
HR2_SR_PATH = HARNESS / "sr_crosswalk_hr2.json"
HR2_STATE_PATH = ROOT / ".harness" / "state_hr2.json"
HR2_CHECKPOINT_PATH = ROOT / ".harness" / "checkpoint_hr2.json"
HR2_STATUS_PATH = REPORTS_DIR / "hr2_status.json"
HR2_PROFILE_DIR = REPORTS_DIR / "hr2_profiles"

HR3_TASKS_PATH = HARNESS / "tasks_hr3.json"
HR3_CHECKS_PATH = HARNESS / "hr3_checks.json"
HR3_CONFIG_PATH = HARNESS / "config_hr3.json"
HR3_CROSSWALK_PATH = HARNESS / "inherited_crosswalk_hr3.json"
HR3_STATE_PATH = ROOT / ".harness" / "state_hr3.json"
HR3_CHECKPOINT_PATH = ROOT / ".harness" / "checkpoint_hr3.json"
HR3_STATUS_PATH = REPORTS_DIR / "hr3_status.json"
HR3_PROFILE_DIR = REPORTS_DIR / "hr3_profiles"

HR3_STATUSES = {"TODO", "IN_PROGRESS", "FAILED", "DONE", "BLOCKED_ENV"}
HR3_SCOPES = {"contract", "planner", "science", "lifecycle", "providers", "public", "release"}
HR3_EXPECTED_IDS = [f"HR{index}" for index in range(301, 325)]
HR3_REQUIRED_FIELDS = (
    "id", "title", "depends_on", "scope", "source_refs", "mapped_legacy_ids",
    "implementation_files", "acceptance", "checks", "status", "evidence",
    "blockers", "attempts",
)

HR2_STATUSES = {"TODO", "IN_PROGRESS", "FAILED", "DONE", "BLOCKED_ENV"}
HR2_SCOPES = {
    "contract", "discovery", "planner", "execution", "modes", "science",
    "faults", "release", "docs", "performance",
}
HR2_EXPECTED_IDS = [f"HR{index}" for index in range(201, 241)]
HR2_REQUIRED_FIELDS = (
    "id", "title", "depends_on", "scope", "source_refs", "mapped_legacy_ids",
    "implementation_files", "acceptance", "checks", "status", "evidence",
    "blockers", "attempts",
)
SR_EXPECTED_IDS = [f"SR{index:02d}" for index in range(1, 59)]

HR1_TASKS_PATH = HARNESS / "tasks_hr1.json"
HR1_CHECKS_PATH = HARNESS / "hr1_checks.json"
HR1_CONFIG_PATH = HARNESS / "config_hr1.json"
HR1_STATE_PATH = ROOT / ".harness" / "state_hr1.json"
HR1_CHECKPOINT_PATH = ROOT / ".harness" / "checkpoint_hr1.json"
HR1_STATUS_PATH = REPORTS_DIR / "hr1_status.json"
HR1_PROFILE_DIR = REPORTS_DIR / "hr1_profiles"

STATUSES = {"TODO", "IN_PROGRESS", "FAILED", "DONE", "MANDATORY_ENV_BLOCKED", "LIVE_EXEMPT"}
RESEARCH_DECISIONS = {"PROMOTED", "BASELINE_RETAINED", "INCONCLUSIVE"}

HR1_STATUSES = {"TODO", "IN_PROGRESS", "FAILED", "DONE", "BLOCKED_ENV"}
HR1_SCOPES = {
    "foundation", "performance", "gpu-native", "planner", "provider",
    "router", "adaptive", "release",
}
HR1_EXPECTED_IDS = [f"HR{index:02d}" for index in range(1, 31)]
HR1_REQUIRED_FIELDS = (
    "id", "title", "depends_on", "scope", "source_refs", "mapped_legacy_ids",
    "implementation_files", "acceptance", "checks", "status", "evidence",
    "blockers", "attempts",
)
HR1_TRANSITIONS = {
    "TODO": {"TODO", "IN_PROGRESS", "DONE", "FAILED", "BLOCKED_ENV"},
    "IN_PROGRESS": {"TODO", "IN_PROGRESS", "DONE", "FAILED", "BLOCKED_ENV"},
    "FAILED": {"TODO", "IN_PROGRESS", "DONE", "FAILED", "BLOCKED_ENV"},
    "BLOCKED_ENV": {"TODO", "IN_PROGRESS", "DONE", "FAILED", "BLOCKED_ENV"},
    "DONE": {"TODO", "IN_PROGRESS", "DONE", "FAILED", "BLOCKED_ENV"},
}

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


def load_hr1_tasks(path: Path = HR1_TASKS_PATH) -> list[dict]:
    tasks = load_json(path)
    if not isinstance(tasks, list):
        raise ValueError("HR1 ledger must be a JSON array")
    return tasks


def load_hr1_checks() -> dict:
    if not HR1_CHECKS_PATH.exists():
        return {}
    return load_json(HR1_CHECKS_PATH)


def load_hr1_config() -> dict:
    config = load_json(HR1_CONFIG_PATH)
    if config.get("schema_version") != 3:
        raise ValueError("unsupported HR1 harness config schema")
    return config


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sanitize_text(text: str) -> str:
    """Remove owner-specific absolute paths before writing curated evidence."""
    value = redact(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
        value = value.replace(absolute.replace("\\", "\\\\"), replacement)
    value = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", value)
    value = re.sub(r"/home/[^/\s\"']+", "<home>", value)
    value = re.sub(
        r"(?:qrt|tmp)-(?:clean|parity|sdk|docs|hr\d*|release|security|mixture|qaoa|scenarios|advanced|product|cudaq)[A-Za-z0-9_-]*-[A-Za-z0-9]{6,}",
        "<tmp>",
        value,
    )
    return value


def sanitize_value(value):
    if isinstance(value, str):
        return sanitize_text(value)
    if isinstance(value, list):
        return [sanitize_value(item) for item in value]
    if isinstance(value, dict):
        return {sanitize_text(str(key)): sanitize_value(item) for key, item in value.items()}
    return value


def inherited_sr_contract_present() -> bool:
    candidates = [
        ROOT / "plan" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
        ROOT / "docs" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
        ROOT.parent / "plan" / "QRT_SMART_ROUTING_AGENT_ROADMAP.md",
    ]
    return any(path.is_file() for path in candidates)


def verify_evidence_entry(entry: dict, root: Path = ROOT) -> list[str]:
    """Validate one evidence record, including optional curated artifact hash."""
    errors: list[str] = []
    if not isinstance(entry, dict):
        return ["evidence entry is not an object"]
    if entry.get("status") != "pass":
        errors.append("evidence entry is not passing")
    if entry.get("exit_code") != 0:
        errors.append("evidence entry exit code is not zero")
    if not entry.get("command"):
        errors.append("evidence entry lacks command")
    log_hash = str(entry.get("log_sha256") or "")
    if not re.fullmatch(r"[0-9a-f]{64}", log_hash):
        errors.append("evidence entry lacks a valid log_sha256")
    path_value = entry.get("evidence_file") or entry.get("artifact")
    if path_value:
        candidate = Path(str(path_value))
        if not candidate.is_absolute():
            candidate = root / candidate
        try:
            resolved = candidate.resolve()
            resolved.relative_to(root.resolve())
        except (OSError, ValueError):
            return errors + [f"evidence path is outside the repository: {path_value}"]
        if not resolved.is_file():
            return errors + [f"evidence file is missing: {path_value}"]
        declared = str(entry.get("evidence_sha256") or "")
        if declared:
            if not re.fullmatch(r"[0-9a-f]{64}", declared):
                errors.append("evidence_sha256 is not a lowercase sha256")
            elif sha256_file(resolved) != declared:
                errors.append(f"evidence file hash mismatch: {path_value}")
    return errors


def hr1_dag_fingerprint(tasks: list[dict]) -> str:
    normalized = [
        {
            "id": task.get("id"),
            "depends_on": sorted(task.get("depends_on", [])),
            "scope": task.get("scope"),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
    ]
    return sha256_text(json.dumps(normalized, sort_keys=True, separators=(",", ":")))


def hr1_counts(tasks: list[dict]) -> dict:
    return {
        status: sum(1 for task in tasks if task.get("status") == status)
        for status in sorted(HR1_STATUSES)
    }


def hr1_validate(
    tasks: list[dict],
    v1_tasks: list[dict] | None = None,
    v2_tasks: list[dict] | None = None,
    root: Path = ROOT,
    check_evidence: bool = True,
) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    if not isinstance(tasks, list):
        return ["HR1 ledger must be a JSON array"], warnings
    ids = [task.get("id") for task in tasks if isinstance(task, dict)]
    if sorted(ids) != sorted(HR1_EXPECTED_IDS):
        missing = sorted(set(HR1_EXPECTED_IDS) - set(ids))
        extra = sorted(set(ids) - set(HR1_EXPECTED_IDS))
        if missing:
            errors.append(f"HR1 ledger is missing ids: {missing}")
        if extra:
            errors.append(f"HR1 ledger has unexpected ids: {extra}")
    if len(ids) != len(set(ids)):
        errors.append("HR1 task ids are not unique")
    by_id = {task.get("id"): task for task in tasks if isinstance(task, dict) and task.get("id")}
    v1_ids = {task.get("id") for task in (v1_tasks or [])}
    v2_ids = {task.get("id") for task in (v2_tasks or [])}
    sr_referenced = False
    for task in tasks:
        if not isinstance(task, dict):
            errors.append("HR1 task record is not an object")
            continue
        task_id = task.get("id")
        if not isinstance(task_id, str) or not task_id:
            errors.append("HR1 task has no id")
            continue
        for key in HR1_REQUIRED_FIELDS:
            if key not in task:
                errors.append(f"{task_id}: missing field {key}")
        if task.get("status") not in HR1_STATUSES:
            errors.append(f"{task_id}: invalid HR1 status {task.get('status')!r}")
        if task.get("scope") not in HR1_SCOPES:
            errors.append(f"{task_id}: invalid HR1 scope {task.get('scope')!r}")
        if not isinstance(task.get("attempts"), int) or task.get("attempts", -1) < 0:
            errors.append(f"{task_id}: attempts must be a non-negative integer")
        acceptance = task.get("acceptance")
        if not isinstance(acceptance, list) or not acceptance:
            errors.append(f"{task_id}: acceptance must be a non-empty list")
        source_refs = task.get("source_refs")
        if not isinstance(source_refs, list) or not source_refs:
            errors.append(f"{task_id}: source_refs must be a non-empty list")
        implementation = task.get("implementation_files")
        if not isinstance(implementation, list):
            errors.append(f"{task_id}: implementation_files must be a list")
            implementation = []
        deps = task.get("depends_on")
        if not isinstance(deps, list):
            errors.append(f"{task_id}: depends_on must be a list")
            deps = []
        if len(deps) != len(set(deps)):
            errors.append(f"{task_id}: duplicate dependencies")
        for dep in deps:
            if dep not in by_id:
                errors.append(f"{task_id}: dependency {dep!r} does not exist")
            if dep == task_id:
                errors.append(f"{task_id}: task cannot depend on itself")
        checks = task.get("checks")
        if not isinstance(checks, list):
            errors.append(f"{task_id}: checks must be a list")
            checks = []
        evidence = task.get("evidence")
        if not isinstance(evidence, list):
            errors.append(f"{task_id}: evidence must be a list")
            evidence = []
        blockers = task.get("blockers")
        if not isinstance(blockers, list):
            errors.append(f"{task_id}: blockers must be a list")
        mapped = task.get("mapped_legacy_ids")
        if not isinstance(mapped, list) or not mapped:
            errors.append(f"{task_id}: mapped_legacy_ids must be a non-empty list")
        else:
            for legacy in mapped:
                if not isinstance(legacy, str) or not legacy:
                    errors.append(f"{task_id}: invalid mapped legacy id {legacy!r}")
                    continue
                if legacy.startswith("SR"):
                    sr_referenced = True
                    continue
                if legacy not in v1_ids and legacy not in v2_ids:
                    errors.append(f"{task_id}: mapped legacy id {legacy!r} is not in v1/v2 ledgers")
        if task.get("status") == "DONE":
            if not evidence:
                errors.append(f"{task_id}: DONE without evidence")
            if not implementation:
                errors.append(f"{task_id}: DONE without implementation_files")
            for relative in implementation:
                if not isinstance(relative, str) or relative.startswith("external:"):
                    continue
                if not (root / relative).exists():
                    errors.append(f"{task_id}: implementation file is missing: {relative}")
            if not any(entry.get("evidence_file") or entry.get("artifact") for entry in evidence if isinstance(entry, dict)):
                errors.append(f"{task_id}: DONE requires at least one curated evidence_file/artifact")
            if check_evidence:
                for entry in evidence:
                    for problem in verify_evidence_entry(entry, root):
                        errors.append(f"{task_id}: {problem}")
            if task.get("attempts", 0) < 1:
                errors.append(f"{task_id}: DONE requires at least one recorded attempt")
            for dep in deps:
                if by_id.get(dep, {}).get("status") != "DONE":
                    errors.append(f"{task_id}: DONE while dependency {dep} is not DONE")
        elif task.get("status") == "BLOCKED_ENV":
            if not blockers:
                errors.append(f"{task_id}: BLOCKED_ENV requires a blocker reason")
        elif task.get("status") == "FAILED":
            if not blockers and not evidence:
                errors.append(f"{task_id}: FAILED requires evidence or blocker detail")
        elif not checks:
            warnings.append(f"{task_id}: no automated checks registered yet")
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            errors.append(f"HR1 dependency cycle at {node}")
            return
        visiting.add(node)
        for dep in by_id.get(node, {}).get("depends_on", []):
            if dep in by_id:
                visit(dep)
        visiting.remove(node)
        visited.add(node)

    for task_id in by_id:
        visit(task_id)
    if sr_referenced and not inherited_sr_contract_present():
        warnings.append(
            "SR IDs are mapped but QRT_SMART_ROUTING_AGENT_ROADMAP.md is absent; inherited SR status is unverified"
        )
    return errors, warnings


def hr1_transition_errors(previous: list[dict], updated: list[dict]) -> list[str]:
    errors: list[str] = []
    old_by_id = {task.get("id"): task for task in previous if isinstance(task, dict)}
    new_by_id = {task.get("id"): task for task in updated if isinstance(task, dict)}
    for task_id in sorted(set(old_by_id) | set(new_by_id)):
        before = old_by_id.get(task_id)
        after = new_by_id.get(task_id)
        if before is None:
            errors.append(f"{task_id}: task was added without an explicit migration")
            continue
        if after is None:
            errors.append(f"{task_id}: task was removed")
            continue
        old_status = before.get("status")
        new_status = after.get("status")
        if old_status == new_status:
            continue
        allowed = HR1_TRANSITIONS.get(old_status, set())
        if new_status not in allowed:
            errors.append(f"{task_id}: invalid transition {old_status} -> {new_status}")
    return errors


def hr1_eligible(tasks: list[dict]) -> list[dict]:
    by_id = {task["id"]: task for task in tasks}
    ready = []
    for task in tasks:
        if task.get("status") not in {"TODO", "IN_PROGRESS", "FAILED"}:
            continue
        if all(by_id.get(dep, {}).get("status") == "DONE" for dep in task.get("depends_on", [])):
            ready.append(task)
    ready.sort(key=lambda task: task["id"])
    return ready


def hr1_blocked_chains(tasks: list[dict]) -> dict[str, list[str]]:
    by_id = {task["id"]: task for task in tasks}
    chains: dict[str, list[str]] = {}
    for task in tasks:
        if task.get("status") == "DONE":
            continue
        reasons = []
        for dep in task.get("depends_on", []):
            dep_task = by_id.get(dep, {})
            if dep_task.get("status") in {"BLOCKED_ENV", "FAILED"}:
                reasons.append(f"dependency {dep} is {dep_task.get('status')}")
        if task.get("status") == "BLOCKED_ENV":
            reasons.extend(task.get("blockers", []))
        if reasons:
            chains[task["id"]] = reasons
    return chains


def build_hr1_status(tasks: list[dict], generated_utc: str | None = None) -> dict:
    counts = hr1_counts(tasks)
    scope_counts: dict[str, dict[str, int]] = {}
    for task in tasks:
        scope = str(task.get("scope"))
        scope_counts.setdefault(scope, {})
        status = str(task.get("status"))
        scope_counts[scope][status] = scope_counts[scope].get(status, 0) + 1
    pending = [
        {
            "id": task.get("id"),
            "status": task.get("status"),
            "title": task.get("title"),
            "blockers": task.get("blockers", []),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
        if task.get("status") != "DONE"
    ]
    return {
        "schema": "qrt-hr1-status/1",
        "ledger": "harness/tasks_hr1.json",
        "generated_utc": generated_utc or utc_now(),
        "task_count": len(tasks),
        "mandatory": sum(1 for task in tasks if task.get("mandatory", True)),
        "counts": counts,
        "scope_counts": {scope: scope_counts[scope] for scope in sorted(scope_counts)},
        "dag_fingerprint": hr1_dag_fingerprint(tasks),
        "statuses": {task["id"]: task.get("status") for task in sorted(tasks, key=lambda item: item["id"])},
        "pending": pending,
        "mapped_legacy_ids": sorted({legacy for task in tasks for legacy in task.get("mapped_legacy_ids", [])}),
        "inherited_sr_contract_present": inherited_sr_contract_present(),
        "live_exempt": [],
    }


def render_hr1_status_markdown(status: dict) -> str:
    counts = status["counts"]
    lines = [
        "# HR1 Completion Status",
        "",
        f"Generated (UTC): {status['generated_utc']}",
        "",
        "Derived from `harness/tasks_hr1.json`. `LIVE_EXEMPT` is reserved for the",
        "inherited v2 Q19/Q20 tasks and is not used for HR work. Inherited SR",
        "contract: " + ("present" if status["inherited_sr_contract_present"] else "MISSING (unverified)") + ".",
        "",
        "| Metric | Count |",
        "|---|---:|",
        f"| Total HR tasks | {status['task_count']} |",
        f"| DONE | {counts.get('DONE', 0)} |",
        f"| TODO/IN_PROGRESS | {counts.get('TODO', 0) + counts.get('IN_PROGRESS', 0)} |",
        f"| BLOCKED_ENV | {counts.get('BLOCKED_ENV', 0)} |",
        f"| FAILED | {counts.get('FAILED', 0)} |",
        f"| DAG fingerprint | `{status['dag_fingerprint']}` |",
        "",
        "## Tasks not DONE",
        "",
    ]
    if not status["pending"]:
        lines.append("None.")
    else:
        for task in status["pending"]:
            detail = f" â€” {'; '.join(task['blockers'])}" if task["blockers"] else ""
            lines.append(f"- **{task['id']}** {task['status']} â€” {task['title']}{detail}")
    lines.append("")
    return "\n".join(lines)


def combined_ledger_status(v2_tasks: list[dict], hr_tasks: list[dict]) -> dict:
    v2_ids = {task.get("id") for task in v2_tasks}
    hr_ids = {task.get("id") for task in hr_tasks}
    if v2_ids & hr_ids:
        raise ValueError(f"ledger ids overlap: {sorted(v2_ids & hr_ids)}")
    mapped = {legacy for task in hr_tasks for legacy in task.get("mapped_legacy_ids", [])}
    v2_by_id = {task.get("id"): task for task in v2_tasks}
    mapped_status = {
        legacy: (v2_by_id.get(legacy) or {}).get("status", "NOT_IN_V2")
        for legacy in sorted(mapped)
        if not legacy.startswith("SR")
    }
    return {
        "schema": "qrt-ledger-status/1",
        "v2": {
            "total": len(v2_tasks),
            "counts": {
                status: sum(1 for task in v2_tasks if task.get("status") == status)
                for status in sorted(STATUSES)
            },
            "ids": sorted(v2_ids),
        },
        "hr1": {
            "total": len(hr_tasks),
            "counts": hr1_counts(hr_tasks),
            "ids": sorted(hr_ids),
        },
        "combined_distinct_tasks": len(v2_ids | hr_ids),
        "double_counted": False,
        "mapped_legacy_ids": sorted(mapped),
        "mapped_legacy_status": mapped_status,
        "mapped_legacy_counted_as_tasks": False,
        "inherited_sr_contract_present": inherited_sr_contract_present(),
    }


def collect_hr1_profile_commands(config: dict, profile_name: str, stack: tuple[str, ...] = ()) -> list[dict]:
    profiles = config.get("profiles", {})
    if profile_name not in profiles:
        raise ValueError(f"unknown HR1 profile {profile_name}")
    if profile_name in stack:
        raise ValueError(f"HR1 profile cycle: {' -> '.join(stack + (profile_name,))}")
    profile = profiles[profile_name]
    entries: list[dict] = []
    for included in profile.get("include_profiles", []):
        entries.extend(collect_hr1_profile_commands(config, included, stack + (profile_name,)))
    for group_name, commands in sorted(profile.get("groups", {}).items()):
        for argv in commands:
            if not isinstance(argv, list) or not argv:
                raise ValueError(f"invalid command in HR1 profile {profile_name}/{group_name}")
            entries.append({
                "origin": f"{profile_name}/{group_name}",
                "group": group_name,
                "argv": [str(part) for part in argv],
            })
    return entries


def aggregate_profile_commands(entries: list[dict]) -> dict:
    unique: list[dict] = []
    duplicates: list[dict] = []
    first_origin: dict[tuple[str, ...], str] = {}
    groups: dict[str, dict[str, int]] = {}
    for entry in entries:
        group = entry["origin"]
        groups.setdefault(group, {"commands": 0, "duplicates": 0})
        groups[group]["commands"] += 1
        key = tuple(entry["argv"])
        if key in first_origin:
            groups[group]["duplicates"] += 1
            duplicates.append({
                "command": " ".join(entry["argv"]),
                "first_origin": first_origin[key],
                "duplicate_origin": group,
            })
            continue
        first_origin[key] = group
        unique.append(entry)
    return {
        "profile_commands": len(entries),
        "unique_commands": len(unique),
        "duplicate_commands": duplicates,
        "groups": groups,
        "unique": unique,
    }


def write_hr1_state(patch: dict) -> None:
    state = {}
    if HR1_STATE_PATH.exists():
        try:
            state = load_json(HR1_STATE_PATH)
        except Exception:
            state = {"note": "corrupt HR1 checkpoint state replaced"}
    state.update(patch)
    state["updated_utc"] = utc_now()
    atomic_write_json(HR1_STATE_PATH, state)


def write_hr1_checkpoint(tasks: list[dict], extra: dict | None = None) -> dict:
    status = build_hr1_status(tasks)
    checkpoint = {
        "schema": "qrt-hr1-checkpoint/1",
        "updated_utc": status["generated_utc"],
        "ledger": "harness/tasks_hr1.json",
        "ledger_sha256": sha256_file(HR1_TASKS_PATH) if HR1_TASKS_PATH.exists() else None,
        "dag_fingerprint": status["dag_fingerprint"],
        "counts": status["counts"],
        "statuses": status["statuses"],
        "next": (hr1_eligible(tasks) or [None])[0],
        "last": extra or {},
    }
    atomic_write_json(HR1_CHECKPOINT_PATH, sanitize_value(checkpoint))
    return checkpoint


def current_source_fingerprint() -> dict:
    head = None
    porcelain = ""
    git = shutil.which("git")
    if git and (ROOT / ".git").exists():
        try:
            head = subprocess.run(
                [git, "rev-parse", "HEAD"],
                capture_output=True, text=True, timeout=10, cwd=str(ROOT),
            ).stdout.strip() or None
            porcelain = subprocess.run(
                [git, "status", "--porcelain"],
                capture_output=True, text=True, timeout=10, cwd=str(ROOT),
            ).stdout
        except Exception:
            head = None
            porcelain = ""
    ledger_hash = sha256_file(HR1_TASKS_PATH) if HR1_TASKS_PATH.exists() else None
    fingerprint = sha256_text(f"{head or 'no-commit'}\n{porcelain}\n{ledger_hash or 'no-ledger'}")
    return {
        "git_commit": head,
        "git_dirty": bool(porcelain.strip()),
        "ledger_sha256": ledger_hash,
        "fingerprint": fingerprint,
    }


def hr1_summary_task(task: dict) -> dict:
    return {key: task.get(key) for key in (
        "id", "title", "status", "scope", "depends_on", "acceptance",
        "attempts", "evidence", "blockers", "next_action", "last_tested_tree",
        "source_refs", "mapped_legacy_ids", "implementation_files",
    )}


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
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_validate_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_validate_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_validate_hr1(args)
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
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_next_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_next_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_next_hr1(args)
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
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_task_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_task_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_task_hr1(args)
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
            "run_id": run_id, "command": sanitize_text(r["command"]), "exit_code": r["exit_code"],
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


def cmd_validate_hr1(args) -> int:
    tasks = load_hr1_tasks()
    v1 = load_json(V1_TASKS_PATH)
    v2 = load_tasks()
    errors, warnings = hr1_validate(tasks, v1, v2)
    combined = combined_ledger_status(v2, tasks)
    result = {
        "ok": not errors,
        "ledger": "hr1",
        "task_count": len(tasks),
        "counts": hr1_counts(tasks),
        "dag_fingerprint": hr1_dag_fingerprint(tasks),
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": hr1_blocked_chains(tasks),
        "combined": {
            "v2_total": combined["v2"]["total"],
            "hr1_total": combined["hr1"]["total"],
            "combined_distinct_tasks": combined["combined_distinct_tasks"],
            "double_counted": combined["double_counted"],
            "mapped_legacy_counted_as_tasks": combined["mapped_legacy_counted_as_tasks"],
            "inherited_sr_contract_present": combined["inherited_sr_contract_present"],
        },
    }
    print(json.dumps(result, indent=2, sort_keys=True))
    write_hr1_state({"last_ledger_validation": {"ok": not errors, "errors": errors, "warnings": warnings}})
    if HR1_TASKS_PATH.exists():
        write_hr1_checkpoint(tasks, {"action": "validate-ledger", "ok": not errors})
    return 0 if not errors else 1


def cmd_next_hr1(args) -> int:
    tasks = load_hr1_tasks()
    v1 = load_json(V1_TASKS_PATH)
    v2 = load_tasks()
    errors, warnings = hr1_validate(tasks, v1, v2)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    ready = hr1_eligible(tasks)
    result = {
        "ok": True,
        "ledger": "hr1",
        "next": hr1_summary_task(ready[0]) if ready else None,
        "eligible": [hr1_summary_task(task) for task in ready[:12]],
        "blocked_chains": hr1_blocked_chains(tasks),
        "warnings": warnings,
        "counts": hr1_counts(tasks),
        "dag_fingerprint": hr1_dag_fingerprint(tasks),
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr1_state({"last_next": result["next"]})
    write_hr1_checkpoint(tasks, {"action": "next", "next_id": (result["next"] or {}).get("id")})
    return 0


def save_hr1_tasks(tasks: list[dict], previous: list[dict]) -> tuple[list[str], list[str]]:
    transition_errors = hr1_transition_errors(previous, tasks)
    # Incremental task saves must not be blocked by another task's stale
    # evidence; the aggregate validate-ledger/report pass enforces all hashes.
    errors, warnings = hr1_validate(
        tasks, load_json(V1_TASKS_PATH), load_tasks(), check_evidence=False
    )
    errors = transition_errors + errors
    if errors:
        return errors, warnings
    atomic_write_json(HR1_TASKS_PATH, tasks)
    return errors, warnings


def cmd_task_hr1(args) -> int:
    tasks = load_hr1_tasks()
    previous = json.loads(json.dumps(tasks))
    # A task must be rerunnable after its own artifact changes. The aggregate
    # validate-ledger/report pass still enforces every evidence hash.
    errors, _ = hr1_validate(tasks, load_json(V1_TASKS_PATH), load_tasks(), check_evidence=False)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": f"unknown HR1 task {args.task}"}, indent=2))
        return 1
    checks = task_checks(task, load_hr1_checks())
    if not checks:
        print(json.dumps({"ok": False, "task": task["id"], "error": "no registered HR1 checks"}, indent=2))
        return 2
    config = load_hr1_config()
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    run_id, run_dir = make_run_dir(f"hr1-task-{task['id']}")
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "task": task["id"], "ledger": "hr1",
        "created_utc": utc_now(), "source": source, "source_tree": tree, "environment": facts,
    })
    results = []
    for argv in checks:
        print(f"[hr1 task {task['id']}] {' '.join(argv)}", file=sys.stderr)
        results.append(execute(argv, run_dir, config["command_timeout_seconds"], facts))
        if results[-1]["status"] != "pass":
            break
    failed = any(result["status"] == "fail" for result in results)
    timed_out = any(result["status"] == "timeout" for result in results)
    blocked = any(result["status"] == "blocked" for result in results)
    overall = "PASS" if len(results) == len(checks) and not failed and not timed_out and not blocked else (
        "BLOCKED_ENV" if blocked else "FAIL"
    )
    task["attempts"] = int(task.get("attempts", 0)) + 1
    task["last_tested_tree"] = source["git_commit"]
    task["last_source_fingerprint"] = source["fingerprint"]
    evidence = []
    for result in results:
        evidence.append({
            "run_id": run_id,
            "command": sanitize_text(result["command"]),
            "exit_code": result["exit_code"],
            "status": result["status"],
            "started_utc": result["started_utc"],
            "duration_ms": result["duration_ms"],
            "log_sha256": result["log_sha256"],
            "stdout_path": result["stdout_path"],
            "stderr_path": result["stderr_path"],
            "source_fingerprint": source["fingerprint"],
            "source_tree_sha256": tree["sha256"],
            "environment": result["environment"],
        })
    if overall == "PASS":
        task["status"] = "DONE"
        task["evidence"] = evidence
        task["blockers"] = []
        task["next_action"] = None
    elif overall == "BLOCKED_ENV":
        task["status"] = "BLOCKED_ENV"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["blockers"] = [result["stderr_path"] for result in results if result["status"] == "blocked"]
        task["next_action"] = "Retry after the documented environment/dependency recovery."
    else:
        task["status"] = "FAILED"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["next_action"] = "Inspect logs, repair, rerun the registered HR1 checks."
    summary = {
        "ok": overall == "PASS", "ledger": "hr1", "task": task["id"],
        "status": task["status"], "overall": overall, "run_id": run_id,
        "source": source, "source_tree": tree, "results": sanitize_value(results),
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    evidence_path = os.path.relpath(run_dir / "evidence.json", ROOT)
    evidence_hash = sha256_file(run_dir / "evidence.json")
    for entry in evidence:
        entry["evidence_file"] = evidence_path
        entry["evidence_sha256"] = evidence_hash
    errors, warnings = save_hr1_tasks(tasks, previous)
    if errors:
        print(json.dumps({"ok": False, "task": task["id"], "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr1_state({
        "last_task": {"id": task["id"], "overall": overall, "run_id": run_id},
        "warnings": warnings,
    })
    write_hr1_checkpoint(tasks, {"action": "task", "task": task["id"], "overall": overall, "run_id": run_id})
    print(json.dumps(sanitize_value(summary), indent=2, sort_keys=True))
    return 0 if overall == "PASS" else 1


def cmd_verify_hr1(profile_name: str) -> int:
    config = load_hr1_config()
    v1 = load_json(V1_TASKS_PATH)
    v2 = load_tasks()
    tasks = load_hr1_tasks()
    errors, warnings = hr1_validate(tasks, v1, v2)
    if errors:
        print(json.dumps({"ok": False, "ledger": "hr1", "errors": errors}, indent=2, sort_keys=True))
        return 1
    profile = config.get("profiles", {}).get(profile_name)
    if profile is None:
        print(json.dumps({"ok": False, "error": f"unknown HR1 profile {profile_name}"}, indent=2))
        return 1
    try:
        entries = collect_hr1_profile_commands(config, profile_name)
        aggregation = aggregate_profile_commands(entries)
    except ValueError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        return 1
    run_id, run_dir = make_run_dir(f"hr1-verify-{profile_name}")
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "profile": profile_name, "ledger": "hr1",
        "created_utc": utc_now(), "source": source, "source_tree": tree, "environment": facts,
    })
    mandatory_gate = bool(profile.get("mandatory_ledger_hr1") or profile.get("mandatory_ledger"))
    ledger_problems = [
        f"{task['id']} is {task['status']}" for task in tasks
        if mandatory_gate and task.get("status") != "DONE"
    ]
    result_entries = []
    if mandatory_gate and ledger_problems:
        ok = False
        overall = "FAIL"
    else:
        for entry in aggregation["unique"]:
            argv = entry["argv"]
            print(f"[hr1 verify {profile_name}] {' '.join(argv)}", file=sys.stderr)
            result = execute(
                argv, run_dir,
                int(profile.get("timeout_seconds", config["command_timeout_seconds"])),
                facts,
            )
            result_entries.append({
                "origin": entry["origin"],
                "group": entry["group"],
                "command": sanitize_text(result["command"]),
                "argv": [sanitize_text(part) for part in result["argv"]],
                "exit_code": result["exit_code"],
                "status": result["status"],
                "timed_out": result["timed_out"],
                "started_utc": result["started_utc"],
                "duration_ms": result["duration_ms"],
                "log_sha256": result["log_sha256"],
                "stdout_path": result["stdout_path"],
                "stderr_path": result["stderr_path"],
            })
        failed = [item for item in result_entries if item["status"] == "fail"]
        timed_out = [item for item in result_entries if item["status"] == "timeout"]
        blocked = [item for item in result_entries if item["status"] == "blocked"]
        allow_blocked = bool(profile.get("allow_blocked"))
        ok = not failed and not timed_out and (not blocked or allow_blocked)
        overall = "FAIL" if (failed or timed_out) else ("BLOCKED_ENV" if blocked else "PASS")
    counts = {
        "executed": len(result_entries),
        "pass": sum(1 for item in result_entries if item["status"] == "pass"),
        "fail": sum(1 for item in result_entries if item["status"] == "fail"),
        "timeout": sum(1 for item in result_entries if item["status"] == "timeout"),
        "blocked": sum(1 for item in result_entries if item["status"] == "blocked"),
        "deduplicated": len(aggregation["duplicate_commands"]),
    }
    summary = {
        "schema": "qrt-hr1-profile/1",
        "ok": ok, "ledger": "hr1", "profile": profile_name, "overall": overall,
        "run_id": run_id, "source": source, "source_tree": tree,
        "counts": counts,
        "aggregation": {
            "profile_commands": aggregation["profile_commands"],
            "unique_commands": aggregation["unique_commands"],
            "duplicate_commands": aggregation["duplicate_commands"],
            "groups": aggregation["groups"],
        },
        "commands": result_entries,
        "ledger_problems": ledger_problems,
        "task_counts": hr1_counts(tasks),
        "live_exempt": [],
        "inherited_sr_contract_present": inherited_sr_contract_present(),
        "warnings": warnings,
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    HR1_PROFILE_DIR.mkdir(parents=True, exist_ok=True)
    curated = sanitize_value(summary)
    atomic_write_json(HR1_PROFILE_DIR / f"{profile_name}.json", curated)
    write_hr1_state({"last_verify": {
        "profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id,
        "counts": counts,
    }})
    write_hr1_checkpoint(tasks, {
        "action": "verify", "profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id,
    })
    print(json.dumps(curated, indent=2, sort_keys=True))
    return 0 if ok else 1


def cmd_report_hr1(args) -> int:
    tasks = load_hr1_tasks()
    v1 = load_json(V1_TASKS_PATH)
    v2 = load_tasks()
    errors, warnings = hr1_validate(tasks, v1, v2)
    status = build_hr1_status(tasks)
    combined = combined_ledger_status(v2, tasks)
    atomic_write_json(HR1_STATUS_PATH, sanitize_value(status))
    atomic_write_text(ROOT / "docs" / "STATUS_HR1.md", render_hr1_status_markdown(status))
    atomic_write_json(REPORTS_DIR / "hr1_combined_status.json", sanitize_value(combined))
    summary = {
        "ok": not errors,
        "ledger": "hr1",
        "task_count": len(tasks),
        "counts": hr1_counts(tasks),
        "dag_fingerprint": status["dag_fingerprint"],
        "combined_distinct_tasks": combined["combined_distinct_tasks"],
        "double_counted": combined["double_counted"],
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": hr1_blocked_chains(tasks),
        "status_artifact": "artifacts/reports/hr1_status.json",
        "combined_artifact": "artifacts/reports/hr1_combined_status.json",
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    write_hr1_state({"last_report": summary})
    write_hr1_checkpoint(tasks, {"action": "report", "ok": not errors})
    return 0 if not errors else 1


def cmd_resume_hr1(args) -> int:
    tasks = load_hr1_tasks()
    v1 = load_json(V1_TASKS_PATH)
    v2 = load_tasks()
    errors, warnings = hr1_validate(tasks, v1, v2)
    ready = hr1_eligible(tasks) if not errors else []
    state = {}
    checkpoint = {}
    for path, target in ((HR1_STATE_PATH, "state"), (HR1_CHECKPOINT_PATH, "checkpoint")):
        if path.exists():
            try:
                loaded = load_json(path)
            except Exception as error:
                loaded = {"checkpoint_error": str(error)}
            if target == "state":
                state = loaded
            else:
                checkpoint = loaded
    result = {
        "ok": not errors,
        "ledger": "hr1",
        "environment": system_facts(),
        "source": current_source_fingerprint(),
        "ledger_errors": errors,
        "ledger_warnings": warnings,
        "next": hr1_summary_task(ready[0]) if ready else None,
        "blocked_chains": hr1_blocked_chains(tasks),
        "counts": hr1_counts(tasks),
        "dag_fingerprint": hr1_dag_fingerprint(tasks),
        "checkpoint": checkpoint,
        "last_state": state,
        "combined": combined_ledger_status(v2, tasks),
        "live_exempt": [],
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr1_state({"last_resume": {"next": result["next"], "at": utc_now()}})
    write_hr1_checkpoint(tasks, {"action": "resume", "next_id": (result["next"] or {}).get("id")})
    return 0 if not errors else 1


def cmd_block_hr1(args) -> int:
    tasks = load_hr1_tasks()
    previous = json.loads(json.dumps(tasks))
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": "unknown HR1 task"}, indent=2))
        return 1
    if len(args.reason) < 20:
        print(json.dumps({"ok": False, "error": "substantive blocker reason required"}, indent=2))
        return 1
    task["status"] = "BLOCKED_ENV"
    task["blockers"] = [args.reason]
    task["next_action"] = "Provide the documented external environment requirement or retry setup."
    errors, warnings = save_hr1_tasks(tasks, previous)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr1_state({"last_block": {"task": task["id"], "reason": args.reason}})
    write_hr1_checkpoint(tasks, {"action": "block", "task": task["id"], "warnings": warnings})
    print(json.dumps({"ok": True, "task": task["id"], "status": task["status"]}, indent=2))
    return 0



def load_hr2_tasks(path: Path = HR2_TASKS_PATH) -> list[dict]:
    tasks = load_json(path)
    if not isinstance(tasks, list):
        raise ValueError("HR2 ledger must be a JSON array")
    return tasks


def load_hr2_checks() -> dict:
    if not HR2_CHECKS_PATH.exists():
        return {}
    return load_json(HR2_CHECKS_PATH)


def load_hr2_config() -> dict:
    config = load_json(HR2_CONFIG_PATH)
    if config.get("schema_version") != 1:
        raise ValueError("unsupported HR2 harness config schema")
    return config


def hr2_dag_fingerprint(tasks: list[dict]) -> str:
    normalized = [
        {
            "id": task.get("id"),
            "depends_on": sorted(task.get("depends_on", [])),
            "scope": task.get("scope"),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
    ]
    return sha256_text(json.dumps(normalized, sort_keys=True, separators=(",", ":")))


def hr2_counts(tasks: list[dict]) -> dict:
    return {
        status: sum(1 for task in tasks if task.get("status") == status)
        for status in sorted(HR2_STATUSES)
    }


def sr_crosswalk_validate(hr2_tasks: list[dict] | None = None, root: Path = ROOT) -> tuple[list[str], dict]:
    errors: list[str] = []
    if not HR2_SR_PATH.exists():
        return ["SR crosswalk harness/sr_crosswalk_hr2.json is missing"], {}
    payload = load_json(HR2_SR_PATH)
    rows = payload.get("rows") if isinstance(payload, dict) else payload
    if not isinstance(rows, list):
        return ["SR crosswalk must be an array or contain a rows array"], {}
    ids = [row.get("id") for row in rows if isinstance(row, dict)]
    if sorted(ids) != sorted(SR_EXPECTED_IDS):
        missing = sorted(set(SR_EXPECTED_IDS) - set(ids))
        extra = sorted(set(ids) - set(SR_EXPECTED_IDS))
        if missing:
            errors.append(f"SR crosswalk is missing ids: {missing}")
        if extra:
            errors.append(f"SR crosswalk has unexpected ids: {extra}")
    if len(ids) != len(set(ids)):
        errors.append("SR crosswalk ids are not unique")
    known_hr2 = {task.get("id") for task in (hr2_tasks or [])}
    counts: dict[str, int] = {}
    for row in rows:
        if not isinstance(row, dict):
            errors.append("SR crosswalk row is not an object")
            continue
        status = row.get("status")
        counts[str(status)] = counts.get(str(status), 0) + 1
        if status not in {"DONE", "TODO", "IN_PROGRESS", "FAILED", "BLOCKED_ENV", "INHERITED_MAPPED"}:
            errors.append(f"{row.get('id')}: invalid SR crosswalk status {status!r}")
        mapped = row.get("hr2_tasks", [])
        if not isinstance(mapped, list) or not mapped:
            errors.append(f"{row.get('id')}: hr2_tasks must be a non-empty list")
            continue
        for task_id in mapped:
            if known_hr2 and task_id not in known_hr2:
                errors.append(f"{row.get('id')}: maps to unknown HR2 task {task_id!r}")
        if status == "DONE" and not row.get("evidence"):
            errors.append(f"{row.get('id')}: DONE crosswalk row lacks evidence")
    return errors, {"row_count": len(rows), "counts": counts}


def hr2_validate(
    tasks: list[dict],
    root: Path = ROOT,
    check_evidence: bool = True,
    check_crosswalk: bool = False,
) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    ids = [task.get("id") for task in tasks if isinstance(task, dict)]
    if sorted(ids) != sorted(HR2_EXPECTED_IDS):
        missing = sorted(set(HR2_EXPECTED_IDS) - set(ids))
        extra = sorted(set(ids) - set(HR2_EXPECTED_IDS))
        if missing:
            errors.append(f"HR2 ledger is missing ids: {missing}")
        if extra:
            errors.append(f"HR2 ledger has unexpected ids: {extra}")
    if len(ids) != len(set(ids)):
        errors.append("HR2 task ids are not unique")
    by_id = {task.get("id"): task for task in tasks if isinstance(task, dict) and task.get("id")}
    for task in tasks:
        if not isinstance(task, dict):
            errors.append("HR2 task record is not an object")
            continue
        task_id = task.get("id")
        if not isinstance(task_id, str) or not task_id:
            errors.append("HR2 task has no id")
            continue
        for key in HR2_REQUIRED_FIELDS:
            if key not in task:
                errors.append(f"{task_id}: missing field {key}")
        if task.get("status") not in HR2_STATUSES:
            errors.append(f"{task_id}: invalid HR2 status {task.get('status')!r}")
        if task.get("scope") not in HR2_SCOPES:
            errors.append(f"{task_id}: invalid HR2 scope {task.get('scope')!r}")
        if not isinstance(task.get("attempts"), int) or task.get("attempts", -1) < 0:
            errors.append(f"{task_id}: attempts must be a non-negative integer")
        acceptance = task.get("acceptance")
        if not isinstance(acceptance, list) or not acceptance:
            errors.append(f"{task_id}: acceptance must be a non-empty list")
        deps = task.get("depends_on")
        if not isinstance(deps, list):
            errors.append(f"{task_id}: depends_on must be a list")
            deps = []
        if len(deps) != len(set(deps)):
            errors.append(f"{task_id}: duplicate dependencies")
        for dep in deps:
            if dep not in by_id:
                errors.append(f"{task_id}: dependency {dep!r} does not exist")
            if dep == task_id:
                errors.append(f"{task_id}: task cannot depend on itself")
        checks = task.get("checks")
        if not isinstance(checks, list):
            errors.append(f"{task_id}: checks must be a list")
            checks = []
        evidence = task.get("evidence")
        if not isinstance(evidence, list):
            errors.append(f"{task_id}: evidence must be a list")
            evidence = []
        if not isinstance(task.get("blockers"), list):
            errors.append(f"{task_id}: blockers must be a list")
        mapped = task.get("mapped_legacy_ids")
        if not isinstance(mapped, list) or not mapped:
            errors.append(f"{task_id}: mapped_legacy_ids must be a non-empty list")
        if task.get("status") == "DONE":
            if not evidence:
                errors.append(f"{task_id}: DONE without evidence")
            if not checks:
                errors.append(f"{task_id}: DONE without registered checks")
            for relative in task.get("implementation_files", []):
                if isinstance(relative, str) and not relative.startswith("external:"):
                    if not (root / relative).exists():
                        errors.append(f"{task_id}: implementation file is missing: {relative}")
            if not any(entry.get("evidence_file") or entry.get("artifact") for entry in evidence if isinstance(entry, dict)):
                errors.append(f"{task_id}: DONE requires at least one curated evidence_file/artifact")
            if check_evidence:
                for entry in evidence:
                    for problem in verify_evidence_entry(entry, root):
                        errors.append(f"{task_id}: {problem}")
            if task.get("attempts", 0) < 1:
                errors.append(f"{task_id}: DONE requires at least one recorded attempt")
            for dep in deps:
                if by_id.get(dep, {}).get("status") != "DONE":
                    errors.append(f"{task_id}: DONE while dependency {dep} is not DONE")
        elif task.get("status") == "BLOCKED_ENV":
            if not task.get("blockers"):
                errors.append(f"{task_id}: BLOCKED_ENV requires a blocker reason")
        elif task.get("status") == "FAILED":
            if not task.get("blockers") and not evidence:
                errors.append(f"{task_id}: FAILED requires evidence or blocker detail")
        elif not checks:
            warnings.append(f"{task_id}: no automated checks registered yet")
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            errors.append(f"HR2 dependency cycle at {node}")
            return
        visiting.add(node)
        for dep in by_id.get(node, {}).get("depends_on", []):
            if dep in by_id:
                visit(dep)
        visiting.remove(node)
        visited.add(node)

    for task_id in by_id:
        visit(task_id)
    if check_crosswalk:
        crosswalk_errors, _ = sr_crosswalk_validate(tasks, root)
        errors.extend(crosswalk_errors)
    return errors, warnings


def hr2_eligible(tasks: list[dict]) -> list[dict]:
    by_id = {task["id"]: task for task in tasks}
    ready = []
    for task in tasks:
        if task.get("status") not in {"TODO", "IN_PROGRESS", "FAILED"}:
            continue
        if all(by_id.get(dep, {}).get("status") == "DONE" for dep in task.get("depends_on", [])):
            ready.append(task)
    ready.sort(key=lambda task: task["id"])
    return ready


def hr2_blocked_chains(tasks: list[dict]) -> dict[str, list[str]]:
    by_id = {task["id"]: task for task in tasks}
    chains: dict[str, list[str]] = {}
    for task in tasks:
        if task.get("status") == "DONE":
            continue
        reasons = []
        for dep in task.get("depends_on", []):
            dep_task = by_id.get(dep, {})
            if dep_task.get("status") in {"BLOCKED_ENV", "FAILED"}:
                reasons.append(f"dependency {dep} is {dep_task.get('status')}")
        if task.get("status") == "BLOCKED_ENV":
            reasons.extend(task.get("blockers", []))
        if reasons:
            chains[task["id"]] = reasons
    return chains


def build_hr2_status(tasks: list[dict], generated_utc: str | None = None) -> dict:
    counts = hr2_counts(tasks)
    crosswalk_errors, crosswalk = sr_crosswalk_validate(tasks)
    pending = [
        {
            "id": task.get("id"),
            "status": task.get("status"),
            "title": task.get("title"),
            "blockers": task.get("blockers", []),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
        if task.get("status") != "DONE"
    ]
    return {
        "schema": "qrt-hr2-status/1",
        "ledger": "harness/tasks_hr2.json",
        "generated_utc": generated_utc or utc_now(),
        "task_count": len(tasks),
        "counts": counts,
        "dag_fingerprint": hr2_dag_fingerprint(tasks),
        "statuses": {task["id"]: task.get("status") for task in sorted(tasks, key=lambda item: item["id"])},
        "pending": pending,
        "sr_crosswalk": crosswalk,
        "sr_crosswalk_errors": crosswalk_errors,
        "mapped_legacy_ids": sorted({legacy for task in tasks for legacy in task.get("mapped_legacy_ids", [])}),
    }


def render_hr2_status_markdown(status: dict) -> str:
    counts = status["counts"]
    sr = status.get("sr_crosswalk", {})
    lines = [
        "# HR2 Completion Status",
        "",
        f"Generated (UTC): {status['generated_utc']}",
        "",
        "Derived from `harness/tasks_hr2.json`; SR rows from",
        "`harness/sr_crosswalk_hr2.json`. DONE means the registered checks",
        "passed on the recorded source. The current terminal state and scope are",
        "in `docs/reports/HR2_CERTIFICATION.md`; live provider/QPU checks remain exempt.",
        "",
        "| Metric | Count |",
        "|---|---:|",
        f"| Total HR2 tasks | {status['task_count']} |",
        f"| DONE | {counts.get('DONE', 0)} |",
        f"| TODO/IN_PROGRESS | {counts.get('TODO', 0) + counts.get('IN_PROGRESS', 0)} |",
        f"| BLOCKED_ENV | {counts.get('BLOCKED_ENV', 0)} |",
        f"| FAILED | {counts.get('FAILED', 0)} |",
        f"| SR crosswalk rows | {sr.get('row_count', 0)} |",
        f"| DAG fingerprint | `{status['dag_fingerprint']}` |",
        "",
        "## Tasks not DONE",
        "",
    ]
    if not status["pending"]:
        lines.append("None.")
    else:
        for task in status["pending"]:
            detail = f" â€” {'; '.join(task['blockers'])}" if task["blockers"] else ""
            lines.append(f"- **{task['id']}** {task['status']} â€” {task['title']}{detail}")
    lines.append("")
    return "\n".join(lines)


def write_hr2_state(patch: dict) -> None:
    state = {}
    if HR2_STATE_PATH.exists():
        try:
            state = load_json(HR2_STATE_PATH)
        except Exception:
            state = {"note": "corrupt HR2 state replaced"}
    state.update(patch)
    state["updated_utc"] = utc_now()
    atomic_write_json(HR2_STATE_PATH, state)


def write_hr2_checkpoint(tasks: list[dict], extra: dict | None = None) -> dict:
    status = build_hr2_status(tasks)
    checkpoint = {
        "schema": "qrt-hr2-checkpoint/1",
        "updated_utc": status["generated_utc"],
        "ledger": "harness/tasks_hr2.json",
        "ledger_sha256": sha256_file(HR2_TASKS_PATH) if HR2_TASKS_PATH.exists() else None,
        "dag_fingerprint": status["dag_fingerprint"],
        "counts": status["counts"],
        "statuses": status["statuses"],
        "next": (hr2_eligible(tasks) or [None])[0],
        "last": extra or {},
    }
    atomic_write_json(HR2_CHECKPOINT_PATH, sanitize_value(checkpoint))
    return checkpoint


def hr2_summary_task(task: dict) -> dict:
    return {key: task.get(key) for key in (
        "id", "title", "status", "scope", "depends_on", "acceptance", "attempts",
        "evidence", "blockers", "next_action", "last_tested_tree", "source_refs",
        "mapped_legacy_ids", "implementation_files",
    )}


def cmd_validate_hr2(args) -> int:
    tasks = load_hr2_tasks()
    errors, warnings = hr2_validate(tasks, check_crosswalk=True)
    result = {
        "ok": not errors,
        "ledger": "hr2",
        "task_count": len(tasks),
        "counts": hr2_counts(tasks),
        "dag_fingerprint": hr2_dag_fingerprint(tasks),
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": hr2_blocked_chains(tasks),
        "sr_crosswalk": build_hr2_status(tasks)["sr_crosswalk"],
    }
    print(json.dumps(result, indent=2, sort_keys=True))
    write_hr2_state({"last_ledger_validation": {"ok": not errors, "errors": errors, "warnings": warnings}})
    write_hr2_checkpoint(tasks, {"action": "validate-ledger", "ok": not errors})
    return 0 if not errors else 1


def cmd_next_hr2(args) -> int:
    tasks = load_hr2_tasks()
    errors, warnings = hr2_validate(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    ready = hr2_eligible(tasks)
    result = {
        "ok": True,
        "ledger": "hr2",
        "next": hr2_summary_task(ready[0]) if ready else None,
        "eligible": [hr2_summary_task(task) for task in ready[:12]],
        "blocked_chains": hr2_blocked_chains(tasks),
        "warnings": warnings,
        "counts": hr2_counts(tasks),
        "dag_fingerprint": hr2_dag_fingerprint(tasks),
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr2_state({"last_next": result["next"]})
    write_hr2_checkpoint(tasks, {"action": "next", "next_id": (result["next"] or {}).get("id")})
    return 0


def save_hr2_tasks(tasks: list[dict]) -> tuple[list[str], list[str]]:
    # Incremental task saves must not be blocked by another task's stale
    # evidence; the aggregate validate-ledger/report pass enforces all hashes.
    errors, warnings = hr2_validate(tasks, check_evidence=False)
    if errors:
        return errors, warnings
    atomic_write_json(HR2_TASKS_PATH, tasks)
    return errors, warnings


def cmd_task_hr2(args) -> int:
    tasks = load_hr2_tasks()
    # A task must be rerunnable after its own artifact changes. The aggregate
    # validate-ledger/report pass still enforces every evidence hash.
    errors, _ = hr2_validate(tasks, check_evidence=False)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": f"unknown HR2 task {args.task}"}, indent=2))
        return 1
    checks = task_checks(task, load_hr2_checks())
    if not checks:
        print(json.dumps({"ok": False, "task": task["id"], "error": "no registered HR2 checks"}, indent=2))
        return 2
    config = load_hr2_config()
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    run_id, run_dir = make_run_dir(f"hr2-task-{task['id']}")
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "task": task["id"], "ledger": "hr2",
        "created_utc": utc_now(), "source": source, "source_tree": tree, "environment": facts,
    })
    results = []
    for argv in checks:
        print(f"[hr2 task {task['id']}] {' '.join(argv)}", file=sys.stderr)
        results.append(execute(argv, run_dir, config["command_timeout_seconds"], facts))
        if results[-1]["status"] != "pass":
            break
    failed = any(result["status"] == "fail" for result in results)
    timed_out = any(result["status"] == "timeout" for result in results)
    blocked = any(result["status"] == "blocked" for result in results)
    overall = "PASS" if len(results) == len(checks) and not failed and not timed_out and not blocked else (
        "BLOCKED_ENV" if blocked else "FAIL"
    )
    task["attempts"] = int(task.get("attempts", 0)) + 1
    task["last_tested_tree"] = source["git_commit"]
    task["last_source_fingerprint"] = source["fingerprint"]
    evidence = []
    for result in results:
        evidence.append({
            "run_id": run_id,
            "command": sanitize_text(result["command"]),
            "exit_code": result["exit_code"],
            "status": result["status"],
            "started_utc": result["started_utc"],
            "duration_ms": result["duration_ms"],
            "log_sha256": result["log_sha256"],
            "stdout_path": result["stdout_path"],
            "stderr_path": result["stderr_path"],
            "source_fingerprint": source["fingerprint"],
            "source_tree_sha256": tree["sha256"],
            "environment": result["environment"],
        })
    if overall == "PASS":
        task["status"] = "DONE"
        task["evidence"] = evidence
        task["blockers"] = []
        task["next_action"] = None
    elif overall == "BLOCKED_ENV":
        task["status"] = "BLOCKED_ENV"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["blockers"] = [result["stderr_path"] for result in results if result["status"] == "blocked"]
        task["next_action"] = "Retry after the documented environment/dependency recovery."
    else:
        task["status"] = "FAILED"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["next_action"] = "Inspect logs, repair, rerun the registered HR2 checks."
    summary = {
        "ok": overall == "PASS", "ledger": "hr2", "task": task["id"],
        "status": task["status"], "overall": overall, "run_id": run_id,
        "source": source, "source_tree": tree, "results": sanitize_value(results),
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    evidence_path = os.path.relpath(run_dir / "evidence.json", ROOT)
    evidence_hash = sha256_file(run_dir / "evidence.json")
    for entry in evidence:
        entry["evidence_file"] = evidence_path
        entry["evidence_sha256"] = evidence_hash
    errors, warnings = save_hr2_tasks(tasks)
    if errors:
        print(json.dumps({"ok": False, "task": task["id"], "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr2_state({"last_task": {"id": task["id"], "overall": overall, "run_id": run_id}, "warnings": warnings})
    write_hr2_checkpoint(tasks, {"action": "task", "task": task["id"], "overall": overall, "run_id": run_id})
    print(json.dumps(sanitize_value(summary), indent=2, sort_keys=True))
    return 0 if overall == "PASS" else 1


def cmd_verify_hr2(profile_name: str) -> int:
    config = load_hr2_config()
    tasks = load_hr2_tasks()
    errors, warnings = hr2_validate(tasks, check_crosswalk=True)
    if errors:
        print(json.dumps({"ok": False, "ledger": "hr2", "errors": errors}, indent=2, sort_keys=True))
        return 1
    profile = config.get("profiles", {}).get(profile_name)
    if profile is None:
        print(json.dumps({"ok": False, "error": f"unknown HR2 profile {profile_name}"}, indent=2))
        return 1
    try:
        entries = collect_hr1_profile_commands(config, profile_name) if "include_profiles" in profile else []
        if not entries:
            entries = []
            for group_name, commands in sorted(profile.get("groups", {}).items()):
                for argv in commands:
                    entries.append({"origin": f"{profile_name}/{group_name}", "group": group_name, "argv": [str(part) for part in argv]})
        aggregation = aggregate_profile_commands(entries)
    except ValueError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        return 1
    run_id, run_dir = make_run_dir(f"hr2-verify-{profile_name}")
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "profile": profile_name, "ledger": "hr2",
        "created_utc": utc_now(), "source": source, "source_tree": tree, "environment": facts,
    })
    ledger_problems = [
        f"{task['id']} is {task['status']}" for task in tasks
        if profile.get("mandatory_ledger_hr2") and task.get("status") != "DONE"
    ]
    result_entries = []
    if ledger_problems:
        ok = False
        overall = "FAIL"
    else:
        for entry in aggregation["unique"]:
            argv = entry["argv"]
            print(f"[hr2 verify {profile_name}] {' '.join(argv)}", file=sys.stderr)
            result = execute(argv, run_dir, int(profile.get("timeout_seconds", config["command_timeout_seconds"])), facts)
            result_entries.append({
                "origin": entry["origin"], "group": entry["group"],
                "command": sanitize_text(result["command"]),
                "argv": [sanitize_text(part) for part in result["argv"]],
                "exit_code": result["exit_code"], "status": result["status"],
                "timed_out": result["timed_out"], "started_utc": result["started_utc"],
                "duration_ms": result["duration_ms"], "log_sha256": result["log_sha256"],
                "stdout_path": result["stdout_path"], "stderr_path": result["stderr_path"],
            })
        failed = [item for item in result_entries if item["status"] == "fail"]
        timed_out = [item for item in result_entries if item["status"] == "timeout"]
        blocked = [item for item in result_entries if item["status"] == "blocked"]
        allow_blocked = bool(profile.get("allow_blocked"))
        ok = not failed and not timed_out and (not blocked or allow_blocked)
        overall = "FAIL" if (failed or timed_out) else ("BLOCKED_ENV" if blocked else "PASS")
    counts = {
        "executed": len(result_entries),
        "pass": sum(1 for item in result_entries if item["status"] == "pass"),
        "fail": sum(1 for item in result_entries if item["status"] == "fail"),
        "timeout": sum(1 for item in result_entries if item["status"] == "timeout"),
        "blocked": sum(1 for item in result_entries if item["status"] == "blocked"),
        "deduplicated": len(aggregation["duplicate_commands"]),
    }
    summary = {
        "schema": "qrt-hr2-profile/1", "ok": ok, "ledger": "hr2",
        "profile": profile_name, "overall": overall, "run_id": run_id,
        "source": source, "source_tree": tree, "counts": counts,
        "aggregation": {
            "profile_commands": aggregation["profile_commands"],
            "unique_commands": aggregation["unique_commands"],
            "duplicate_commands": aggregation["duplicate_commands"],
            "groups": aggregation["groups"],
        },
        "commands": result_entries, "ledger_problems": ledger_problems,
        "task_counts": hr2_counts(tasks), "warnings": warnings,
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    HR2_PROFILE_DIR.mkdir(parents=True, exist_ok=True)
    curated = sanitize_value(summary)
    atomic_write_json(HR2_PROFILE_DIR / f"{profile_name}.json", curated)
    write_hr2_state({"last_verify": {"profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id, "counts": counts}})
    write_hr2_checkpoint(tasks, {"action": "verify", "profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id})
    print(json.dumps(curated, indent=2, sort_keys=True))
    return 0 if ok else 1


def cmd_report_hr2(args) -> int:
    tasks = load_hr2_tasks()
    errors, warnings = hr2_validate(tasks, check_crosswalk=True)
    status = build_hr2_status(tasks)
    atomic_write_json(HR2_STATUS_PATH, sanitize_value(status))
    atomic_write_text(ROOT / "docs" / "STATUS_HR2.md", render_hr2_status_markdown(status))
    summary = {
        "ok": not errors, "ledger": "hr2", "task_count": len(tasks),
        "counts": hr2_counts(tasks), "dag_fingerprint": status["dag_fingerprint"],
        "sr_crosswalk": status["sr_crosswalk"], "errors": errors, "warnings": warnings,
        "blocked_chains": hr2_blocked_chains(tasks),
        "status_artifact": "artifacts/reports/hr2_status.json",
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    write_hr2_state({"last_report": summary})
    write_hr2_checkpoint(tasks, {"action": "report", "ok": not errors})
    return 0 if not errors else 1


def cmd_resume_hr2(args) -> int:
    tasks = load_hr2_tasks()
    errors, warnings = hr2_validate(tasks, check_crosswalk=True)
    ready = hr2_eligible(tasks) if not errors else []
    state = {}
    checkpoint = {}
    for path, target in ((HR2_STATE_PATH, "state"), (HR2_CHECKPOINT_PATH, "checkpoint")):
        if path.exists():
            try:
                loaded = load_json(path)
            except Exception as error:
                loaded = {"checkpoint_error": str(error)}
            if target == "state":
                state = loaded
            else:
                checkpoint = loaded
    result = {
        "ok": not errors, "ledger": "hr2", "environment": system_facts(),
        "source": current_source_fingerprint(), "ledger_errors": errors,
        "ledger_warnings": warnings, "next": hr2_summary_task(ready[0]) if ready else None,
        "blocked_chains": hr2_blocked_chains(tasks), "counts": hr2_counts(tasks),
        "dag_fingerprint": hr2_dag_fingerprint(tasks), "checkpoint": checkpoint,
        "last_state": state, "sr_crosswalk": build_hr2_status(tasks)["sr_crosswalk"],
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr2_state({"last_resume": {"next": result["next"], "at": utc_now()}})
    write_hr2_checkpoint(tasks, {"action": "resume", "next_id": (result["next"] or {}).get("id")})
    return 0 if not errors else 1


def cmd_block_hr2(args) -> int:
    tasks = load_hr2_tasks()
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": "unknown HR2 task"}, indent=2))
        return 1
    if len(args.reason) < 20:
        print(json.dumps({"ok": False, "error": "substantive blocker reason required"}, indent=2))
        return 1
    task["status"] = "BLOCKED_ENV"
    task["blockers"] = [args.reason]
    task["next_action"] = "Provide the documented external environment requirement or retry setup."
    errors, warnings = save_hr2_tasks(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr2_state({"last_block": {"task": task["id"], "reason": args.reason}})
    write_hr2_checkpoint(tasks, {"action": "block", "task": task["id"], "warnings": warnings})
    print(json.dumps({"ok": True, "task": task["id"], "status": task["status"]}, indent=2))
    return 0


def source_tree_fingerprint() -> dict:
    """Stable content fingerprint over execution-relevant source/config/test files.

    The ledger files (`tasks_*.json`, `inherited_crosswalk_*.json`) record
    evidence rather than execution behavior; updating them must not invalidate
    the source fingerprint of the measured code. The hash is a content walk so
    it is also stable across interchangeable git index states.
    """
    git = shutil.which("git")
    head = "no-commit"
    dirty = False
    watched = (
        "crates", "python", "harness", "tests", "Cargo.toml", "Cargo.lock",
        "pyproject.toml", "rust-toolchain.toml",
    )
    ignored_parts = {
        "__pycache__", ".pytest_cache", ".mypy_cache", ".venv-tools",
        "target", "artifacts", ".harness", "dist", "node_modules",
    }
    ignored_suffixes = {".pyc", ".pyo", ".log", ".sqlite", ".sqlite3"}

    def ignored(path: Path) -> bool:
        if any(part in ignored_parts for part in path.parts) or path.suffix in ignored_suffixes:
            return True
        if path.name.startswith("tasks_") and path.suffix == ".json":
            return True
        if path.name.startswith("inherited_crosswalk_") and path.suffix == ".json":
            return True
        return False

    files: list[str] = []
    for entry in watched:
        path = ROOT / entry
        if path.is_file():
            if not ignored(path):
                files.append(f"{path.relative_to(ROOT).as_posix()}:{sha256_file(path)}")
        elif path.is_dir():
            for child in sorted(path.rglob("*")):
                if child.is_file() and not ignored(child):
                    files.append(f"{child.relative_to(ROOT).as_posix()}:{sha256_file(child)}")
    if git and (ROOT / ".git").exists():
        try:
            head = subprocess.run(
                [git, "rev-parse", "HEAD"],
                capture_output=True, text=True, timeout=10, cwd=str(ROOT),
            ).stdout.strip() or "no-commit"
            status = subprocess.run(
                [git, "status", "--porcelain"],
                capture_output=True, text=True, encoding="utf-8", errors="replace",
                timeout=10, cwd=str(ROOT),
            ).stdout
            dirty = bool(status.strip())
        except Exception:  # noqa: BLE001
            pass
    material = "\n".join([head, *files])
    return {"sha256": sha256_text(material), "git_head": head, "dirty": dirty}


def load_hr3_tasks(path: Path = HR3_TASKS_PATH) -> list[dict]:
    tasks = load_json(path)
    if not isinstance(tasks, list):
        raise ValueError("HR3 ledger must be a JSON array")
    return tasks


def load_hr3_checks() -> dict:
    if not HR3_CHECKS_PATH.exists():
        return {}
    return load_json(HR3_CHECKS_PATH)


def load_hr3_config() -> dict:
    config = load_json(HR3_CONFIG_PATH)
    if config.get("schema_version") != 1:
        raise ValueError("unsupported HR3 harness config schema")
    return config


def hr3_dag_fingerprint(tasks: list[dict]) -> str:
    normalized = [
        {
            "id": task.get("id"),
            "depends_on": sorted(task.get("depends_on", [])),
            "scope": task.get("scope"),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
    ]
    return sha256_text(json.dumps(normalized, sort_keys=True, separators=(",", ":")))


def hr3_counts(tasks: list[dict]) -> dict:
    return {
        status: sum(1 for task in tasks if task.get("status") == status)
        for status in sorted(HR3_STATUSES)
    }


def hr3_crosswalk_validate(root: Path = ROOT) -> tuple[list[str], dict]:
    errors: list[str] = []
    if not HR3_CROSSWALK_PATH.exists():
        return ["HR3 inherited crosswalk is missing"], {}
    payload = load_json(HR3_CROSSWALK_PATH)
    rows = payload.get("rows") if isinstance(payload, dict) else payload
    if not isinstance(rows, list):
        return ["HR3 crosswalk must be an array or contain a rows array"], {}
    ids = [row.get("id") for row in rows if isinstance(row, dict)]
    if len(ids) != len(set(ids)):
        errors.append("HR3 crosswalk ids are not unique")
    mandatory = [row for row in rows if row.get("mandatory", True)]
    exempt = [row for row in rows if not row.get("mandatory", True)]
    if len(mandatory) != 187:
        errors.append(f"HR3 crosswalk must contain 187 mandatory inherited rows, found {len(mandatory)}")
    if len(exempt) != 2:
        errors.append(f"HR3 crosswalk must contain exactly 2 live-exempt rows, found {len(exempt)}")
    expected_exempt = {"INH-V2-Q19", "INH-V2-Q20"}
    if {row.get("id") for row in exempt} != expected_exempt:
        errors.append("HR3 live-exempt rows must be exactly INH-V2-Q19 and INH-V2-Q20")
    for row in exempt:
        if row.get("exempt_reason") != "NOT_RUN_NO_AUTHORIZATION":
            errors.append(f"{row.get('id')}: live exemption lacks NOT_RUN_NO_AUTHORIZATION")
    expected_sources = {"hr2": 40, "sr": 58, "hr1": 30, "v2": 61}
    source_counts = payload.get("source_counts", {})
    for source, expected in expected_sources.items():
        if source_counts.get(source) != expected:
            errors.append(f"HR3 crosswalk source {source} must have {expected} rows")
    if payload.get("row_count") != len(rows):
        errors.append("HR3 crosswalk row_count does not match rows")
    if payload.get("mandatory_row_count") != len(mandatory):
        errors.append("HR3 crosswalk mandatory_row_count does not match rows")
    if payload.get("live_exempt_count") != len(exempt):
        errors.append("HR3 crosswalk live_exempt_count does not match rows")
    affected = sum(1 for row in rows if row.get("revalidation_required"))
    return errors, {
        "row_count": len(rows),
        "mandatory_row_count": len(mandatory),
        "live_exempt_count": len(exempt),
        "revalidation_required": affected,
    }


def hr3_validate(
    tasks: list[dict],
    root: Path = ROOT,
    check_evidence: bool = True,
    check_crosswalk: bool = True,
) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    ids = [task.get("id") for task in tasks if isinstance(task, dict)]
    if sorted(ids) != sorted(HR3_EXPECTED_IDS):
        missing = sorted(set(HR3_EXPECTED_IDS) - set(ids))
        extra = sorted(set(ids) - set(HR3_EXPECTED_IDS))
        if missing:
            errors.append(f"HR3 ledger is missing ids: {missing}")
        if extra:
            errors.append(f"HR3 ledger has unexpected ids: {extra}")
    if len(ids) != len(set(ids)):
        errors.append("HR3 task ids are not unique")
    by_id = {task.get("id"): task for task in tasks if isinstance(task, dict) and task.get("id")}
    tree = source_tree_fingerprint()
    for task in tasks:
        if not isinstance(task, dict):
            errors.append("HR3 task record is not an object")
            continue
        task_id = task.get("id")
        if not isinstance(task_id, str) or not task_id:
            errors.append("HR3 task has no id")
            continue
        for key in HR3_REQUIRED_FIELDS:
            if key not in task:
                errors.append(f"{task_id}: missing field {key}")
        if task.get("status") not in HR3_STATUSES:
            errors.append(f"{task_id}: invalid HR3 status {task.get('status')!r}")
        if task.get("scope") not in HR3_SCOPES:
            errors.append(f"{task_id}: invalid HR3 scope {task.get('scope')!r}")
        if not isinstance(task.get("attempts"), int) or task.get("attempts", -1) < 0:
            errors.append(f"{task_id}: attempts must be a non-negative integer")
        acceptance = task.get("acceptance")
        if not isinstance(acceptance, list) or not acceptance:
            errors.append(f"{task_id}: acceptance must be a non-empty list")
        deps = task.get("depends_on")
        if not isinstance(deps, list):
            errors.append(f"{task_id}: depends_on must be a list")
            deps = []
        if len(deps) != len(set(deps)):
            errors.append(f"{task_id}: duplicate dependencies")
        for dep in deps:
            if dep not in by_id:
                errors.append(f"{task_id}: dependency {dep!r} does not exist")
            if dep == task_id:
                errors.append(f"{task_id}: task cannot depend on itself")
        checks = task.get("checks")
        if not isinstance(checks, list):
            errors.append(f"{task_id}: checks must be a list")
            checks = []
        evidence = task.get("evidence")
        if not isinstance(evidence, list):
            errors.append(f"{task_id}: evidence must be a list")
            evidence = []
        if not isinstance(task.get("blockers"), list):
            errors.append(f"{task_id}: blockers must be a list")
        mapped = task.get("mapped_legacy_ids")
        if not isinstance(mapped, list) or not mapped:
            errors.append(f"{task_id}: mapped_legacy_ids must be a non-empty list")
        if task.get("status") == "DONE":
            if not evidence:
                errors.append(f"{task_id}: DONE without evidence")
            if not checks:
                errors.append(f"{task_id}: DONE without registered checks")
            for relative in task.get("implementation_files", []):
                if isinstance(relative, str) and not relative.startswith("external:"):
                    if not (root / relative).exists():
                        errors.append(f"{task_id}: implementation file is missing: {relative}")
            if not any(
                entry.get("evidence_file") or entry.get("artifact")
                for entry in evidence
                if isinstance(entry, dict)
            ):
                errors.append(f"{task_id}: DONE requires at least one curated evidence_file/artifact")
            if check_evidence:
                for entry in evidence:
                    for problem in verify_evidence_entry(entry, root):
                        errors.append(f"{task_id}: {problem}")
                    recorded = entry.get("source_tree_sha256") if isinstance(entry, dict) else None
                    if recorded and recorded != tree["sha256"]:
                        errors.append(
                            f"{task_id}: evidence source tree hash is stale; rerun the registered checks"
                        )
            if task.get("attempts", 0) < 1:
                errors.append(f"{task_id}: DONE requires at least one recorded attempt")
            for dep in deps:
                if by_id.get(dep, {}).get("status") != "DONE":
                    errors.append(f"{task_id}: DONE while dependency {dep} is not DONE")
        elif task.get("status") == "BLOCKED_ENV":
            if not task.get("blockers"):
                errors.append(f"{task_id}: BLOCKED_ENV requires a blocker reason")
        elif task.get("status") == "FAILED":
            if not task.get("blockers") and not evidence:
                errors.append(f"{task_id}: FAILED requires evidence or blocker detail")
        elif not checks:
            warnings.append(f"{task_id}: no automated checks registered yet")
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            errors.append(f"HR3 dependency cycle at {node}")
            return
        visiting.add(node)
        for dep in by_id.get(node, {}).get("depends_on", []):
            if dep in by_id:
                visit(dep)
        visiting.remove(node)
        visited.add(node)

    for task_id in by_id:
        visit(task_id)
    if check_crosswalk:
        crosswalk_errors, _ = hr3_crosswalk_validate(root)
        errors.extend(crosswalk_errors)
    return errors, warnings


def hr3_eligible(tasks: list[dict]) -> list[dict]:
    by_id = {task["id"]: task for task in tasks}
    ready = []
    for task in tasks:
        if task.get("status") not in {"TODO", "IN_PROGRESS", "FAILED"}:
            continue
        if all(by_id.get(dep, {}).get("status") == "DONE" for dep in task.get("depends_on", [])):
            ready.append(task)
    ready.sort(key=lambda task: task["id"])
    return ready


def hr3_blocked_chains(tasks: list[dict]) -> dict[str, list[str]]:
    by_id = {task["id"]: task for task in tasks}
    chains: dict[str, list[str]] = {}
    for task in tasks:
        if task.get("status") == "DONE":
            continue
        reasons = []
        for dep in task.get("depends_on", []):
            dep_task = by_id.get(dep, {})
            if dep_task.get("status") in {"BLOCKED_ENV", "FAILED"}:
                reasons.append(f"dependency {dep} is {dep_task.get('status')}")
        if task.get("status") == "BLOCKED_ENV":
            reasons.extend(task.get("blockers", []))
        if reasons:
            chains[task["id"]] = reasons
    return chains


def build_hr3_status(tasks: list[dict], generated_utc: str | None = None) -> dict:
    counts = hr3_counts(tasks)
    crosswalk_errors, crosswalk = hr3_crosswalk_validate()
    pending = [
        {
            "id": task.get("id"),
            "status": task.get("status"),
            "title": task.get("title"),
            "blockers": task.get("blockers", []),
        }
        for task in sorted(tasks, key=lambda item: str(item.get("id")))
        if task.get("status") != "DONE"
    ]
    return {
        "schema": "qrt-hr3-status/1",
        "ledger": "harness/tasks_hr3.json",
        "generated_utc": generated_utc or utc_now(),
        "task_count": len(tasks),
        "counts": counts,
        "dag_fingerprint": hr3_dag_fingerprint(tasks),
        "statuses": {task["id"]: task.get("status") for task in sorted(tasks, key=lambda item: item["id"])},
        "pending": pending,
        "inherited_crosswalk": crosswalk,
        "inherited_crosswalk_errors": crosswalk_errors,
    }


def render_hr3_status_markdown(status: dict) -> str:
    counts = status["counts"]
    inherited = status.get("inherited_crosswalk", {})
    lines = [
        "# HR3 Completion Status",
        "",
        f"Generated (UTC): {status['generated_utc']}",
        "",
        "Derived from `harness/tasks_hr3.json`. DONE means the registered checks",
        "passed on the recorded source tree. HR319-HR324 remain for the final agent.",
        "",
        "| Metric | Count |",
        "|---|---:|",
        f"| Total HR3 tasks | {status['task_count']} |",
        f"| DONE | {counts.get('DONE', 0)} |",
        f"| TODO/IN_PROGRESS | {counts.get('TODO', 0) + counts.get('IN_PROGRESS', 0)} |",
        f"| BLOCKED_ENV | {counts.get('BLOCKED_ENV', 0)} |",
        f"| FAILED | {counts.get('FAILED', 0)} |",
        f"| Inherited mandatory rows | {inherited.get('mandatory_row_count', 0)} |",
        f"| Inherited revalidation required | {inherited.get('revalidation_required', 0)} |",
        f"| Live-exempt rows | {inherited.get('live_exempt_count', 0)} |",
        f"| DAG fingerprint | `{status['dag_fingerprint']}` |",
        "",
        "## Tasks not DONE",
        "",
    ]
    if not status["pending"]:
        lines.append("None.")
    else:
        for task in status["pending"]:
            detail = f" â€” {'; '.join(task['blockers'])}" if task["blockers"] else ""
            lines.append(f"- **{task['id']}** {task['status']} â€” {task['title']}{detail}")
    lines.append("")
    return "\n".join(lines)


def write_hr3_state(patch: dict) -> None:
    state = {}
    if HR3_STATE_PATH.exists():
        try:
            state = load_json(HR3_STATE_PATH)
        except Exception:
            state = {"note": "corrupt HR3 state replaced"}
    state.update(patch)
    state["updated_utc"] = utc_now()
    atomic_write_json(HR3_STATE_PATH, state)


def write_hr3_checkpoint(tasks: list[dict], extra: dict | None = None) -> dict:
    status = build_hr3_status(tasks)
    checkpoint = {
        "schema": "qrt-hr3-checkpoint/1",
        "updated_utc": status["generated_utc"],
        "ledger": "harness/tasks_hr3.json",
        "ledger_sha256": sha256_file(HR3_TASKS_PATH) if HR3_TASKS_PATH.exists() else None,
        "dag_fingerprint": status["dag_fingerprint"],
        "counts": status["counts"],
        "statuses": status["statuses"],
        "next": (hr3_eligible(tasks) or [None])[0],
        "last": extra or {},
    }
    atomic_write_json(HR3_CHECKPOINT_PATH, sanitize_value(checkpoint))
    return checkpoint


def hr3_summary_task(task: dict) -> dict:
    return {key: task.get(key) for key in (
        "id", "title", "status", "scope", "depends_on", "acceptance", "attempts",
        "evidence", "blockers", "next_action", "last_tested_tree", "source_refs",
        "mapped_legacy_ids", "implementation_files",
    )}


def cmd_validate_hr3(args) -> int:
    tasks = load_hr3_tasks()
    errors, warnings = hr3_validate(tasks, check_crosswalk=True)
    result = {
        "ok": not errors,
        "ledger": "hr3",
        "task_count": len(tasks),
        "counts": hr3_counts(tasks),
        "dag_fingerprint": hr3_dag_fingerprint(tasks),
        "errors": errors,
        "warnings": warnings,
        "blocked_chains": hr3_blocked_chains(tasks),
        "inherited_crosswalk": build_hr3_status(tasks)["inherited_crosswalk"],
        "source_tree_sha256": source_tree_fingerprint()["sha256"],
    }
    print(json.dumps(result, indent=2, sort_keys=True))
    write_hr3_state({"last_ledger_validation": {"ok": not errors, "errors": errors, "warnings": warnings}})
    write_hr3_checkpoint(tasks, {"action": "validate-ledger", "ok": not errors})
    return 0 if not errors else 1


def cmd_next_hr3(args) -> int:
    tasks = load_hr3_tasks()
    errors, warnings = hr3_validate(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    ready = hr3_eligible(tasks)
    result = {
        "ok": True,
        "ledger": "hr3",
        "next": hr3_summary_task(ready[0]) if ready else None,
        "eligible": [hr3_summary_task(task) for task in ready[:12]],
        "blocked_chains": hr3_blocked_chains(tasks),
        "warnings": warnings,
        "counts": hr3_counts(tasks),
        "dag_fingerprint": hr3_dag_fingerprint(tasks),
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr3_state({"last_next": result["next"]})
    write_hr3_checkpoint(tasks, {"action": "next", "next_id": (result["next"] or {}).get("id")})
    return 0


def save_hr3_tasks(tasks: list[dict]) -> tuple[list[str], list[str]]:
    # Incremental task saves must not be blocked by another DONE task's stale
    # source-tree evidence. The aggregate validate-ledger/report pass enforces
    # every evidence hash and fingerprint.
    errors, warnings = hr3_validate(tasks, check_evidence=False, check_crosswalk=False)
    if errors:
        return errors, warnings
    atomic_write_json(HR3_TASKS_PATH, tasks)
    return errors, warnings


def cmd_task_hr3(args) -> int:
    tasks = load_hr3_tasks()
    # Existing DONE evidence may be stale after a source change; the task
    # command must be able to rerun its registered checks. The final save
    # performs the full evidence and source-tree validation.
    errors, _ = hr3_validate(tasks, check_evidence=False, check_crosswalk=False)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": f"unknown HR3 task {args.task}"}, indent=2))
        return 1
    checks = task_checks(task, load_hr3_checks())
    if not checks:
        print(json.dumps({"ok": False, "task": task["id"], "error": "no registered HR3 checks"}, indent=2))
        return 2
    config = load_hr3_config()
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    run_id, run_dir = make_run_dir(f"hr3-task-{task['id']}")
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "task": task["id"], "ledger": "hr3",
        "created_utc": utc_now(), "source": source, "source_tree": tree,
        "environment": facts,
    })
    results = []
    for argv in checks:
        print(f"[hr3 task {task['id']}] {' '.join(argv)}", file=sys.stderr)
        results.append(execute(argv, run_dir, config["command_timeout_seconds"], facts))
        if results[-1]["status"] != "pass":
            break
    failed = any(result["status"] == "fail" for result in results)
    timed_out = any(result["status"] == "timeout" for result in results)
    blocked = any(result["status"] == "blocked" for result in results)
    overall = "PASS" if len(results) == len(checks) and not failed and not timed_out and not blocked else (
        "BLOCKED_ENV" if blocked else "FAIL"
    )
    task["attempts"] = int(task.get("attempts", 0)) + 1
    task["last_tested_tree"] = source["git_commit"]
    task["last_source_fingerprint"] = source["fingerprint"]
    evidence = []
    for result in results:
        evidence.append({
            "run_id": run_id,
            "command": sanitize_text(result["command"]),
            "exit_code": result["exit_code"],
            "status": result["status"],
            "started_utc": result["started_utc"],
            "duration_ms": result["duration_ms"],
            "log_sha256": result["log_sha256"],
            "stdout_path": result["stdout_path"],
            "stderr_path": result["stderr_path"],
            "source_fingerprint": source["fingerprint"],
            "source_tree_sha256": tree["sha256"],
            "environment": result["environment"],
        })
    if overall == "PASS":
        task["status"] = "DONE"
        task["evidence"] = evidence
        task["blockers"] = []
        task["next_action"] = None
    elif overall == "BLOCKED_ENV":
        task["status"] = "BLOCKED_ENV"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["blockers"] = [result["stderr_path"] for result in results if result["status"] == "blocked"]
        task["next_action"] = "Retry after the documented environment/dependency recovery."
    else:
        task["status"] = "FAILED"
        task["evidence"] = (task.get("evidence") or []) + evidence
        task["next_action"] = "Inspect logs, repair, rerun the registered HR3 checks."
    summary = {
        "ok": overall == "PASS", "ledger": "hr3", "task": task["id"],
        "status": task["status"], "overall": overall, "run_id": run_id,
        "source": source, "source_tree": tree, "results": sanitize_value(results),
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    evidence_path = os.path.relpath(run_dir / "evidence.json", ROOT)
    evidence_hash = sha256_file(run_dir / "evidence.json")
    for entry in evidence:
        entry["evidence_file"] = evidence_path
        entry["evidence_sha256"] = evidence_hash
    errors, warnings = save_hr3_tasks(tasks)
    if errors:
        print(json.dumps({"ok": False, "task": task["id"], "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr3_state({"last_task": {"id": task["id"], "overall": overall, "run_id": run_id}, "warnings": warnings})
    write_hr3_checkpoint(tasks, {"action": "task", "task": task["id"], "overall": overall, "run_id": run_id})
    print(json.dumps(sanitize_value(summary), indent=2, sort_keys=True))
    return 0 if overall == "PASS" else 1


def cmd_verify_hr3(profile_name: str) -> int:
    config = load_hr3_config()
    tasks = load_hr3_tasks()
    errors, warnings = hr3_validate(tasks, check_crosswalk=True)
    if errors:
        print(json.dumps({"ok": False, "ledger": "hr3", "errors": errors}, indent=2, sort_keys=True))
        return 1
    profile = config.get("profiles", {}).get(profile_name)
    if profile is None:
        print(json.dumps({"ok": False, "error": f"unknown HR3 profile {profile_name}"}, indent=2))
        return 1
    try:
        entries = collect_hr1_profile_commands(config, profile_name) if "include_profiles" in profile else []
        if not entries:
            entries = []
            for group_name, commands in sorted(profile.get("groups", {}).items()):
                for argv in commands:
                    entries.append({"origin": f"{profile_name}/{group_name}", "group": group_name, "argv": [str(part) for part in argv]})
        aggregation = aggregate_profile_commands(entries)
    except ValueError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        return 1
    run_id, run_dir = make_run_dir(f"hr3-verify-{profile_name}")
    facts = system_facts()
    source = current_source_fingerprint()
    tree = source_tree_fingerprint()
    atomic_write_json(run_dir / "environment.json", {
        "run_id": run_id, "profile": profile_name, "ledger": "hr3",
        "created_utc": utc_now(), "source": source, "source_tree": tree, "environment": facts,
    })
    ledger_problems = [
        f"{task['id']} is {task['status']}" for task in tasks
        if profile.get("mandatory_ledger_hr3") and task.get("status") != "DONE"
    ]
    result_entries = []
    if ledger_problems:
        ok = False
        overall = "FAIL"
    else:
        for entry in aggregation["unique"]:
            argv = entry["argv"]
            print(f"[hr3 verify {profile_name}] {' '.join(argv)}", file=sys.stderr)
            result = execute(argv, run_dir, int(profile.get("timeout_seconds", config["command_timeout_seconds"])), facts)
            result_entries.append({
                "origin": entry["origin"], "group": entry["group"],
                "command": sanitize_text(result["command"]),
                "argv": [sanitize_text(part) for part in result["argv"]],
                "exit_code": result["exit_code"], "status": result["status"],
                "timed_out": result["timed_out"], "started_utc": result["started_utc"],
                "duration_ms": result["duration_ms"], "log_sha256": result["log_sha256"],
                "stdout_path": result["stdout_path"], "stderr_path": result["stderr_path"],
            })
        failed = [item for item in result_entries if item["status"] == "fail"]
        timed_out = [item for item in result_entries if item["status"] == "timeout"]
        blocked = [item for item in result_entries if item["status"] == "blocked"]
        allow_blocked = bool(profile.get("allow_blocked"))
        ok = not failed and not timed_out and (not blocked or allow_blocked)
        overall = "FAIL" if (failed or timed_out) else ("BLOCKED_ENV" if blocked else "PASS")
    counts = {
        "executed": len(result_entries),
        "pass": sum(1 for item in result_entries if item["status"] == "pass"),
        "fail": sum(1 for item in result_entries if item["status"] == "fail"),
        "timeout": sum(1 for item in result_entries if item["status"] == "timeout"),
        "blocked": sum(1 for item in result_entries if item["status"] == "blocked"),
        "deduplicated": len(aggregation["duplicate_commands"]),
    }
    summary = {
        "schema": "qrt-hr3-profile/1", "ok": ok, "ledger": "hr3",
        "profile": profile_name, "overall": overall, "run_id": run_id,
        "source": source, "source_tree": tree, "counts": counts,
        "aggregation": {
            "profile_commands": aggregation["profile_commands"],
            "unique_commands": aggregation["unique_commands"],
            "duplicate_commands": aggregation["duplicate_commands"],
            "groups": aggregation["groups"],
        },
        "commands": result_entries, "ledger_problems": ledger_problems,
        "task_counts": hr3_counts(tasks), "warnings": warnings,
        "evidence_path": os.path.relpath(run_dir, ROOT),
    }
    atomic_write_json(run_dir / "evidence.json", sanitize_value(summary))
    HR3_PROFILE_DIR.mkdir(parents=True, exist_ok=True)
    curated = sanitize_value(summary)
    atomic_write_json(HR3_PROFILE_DIR / f"{profile_name}.json", curated)
    write_hr3_state({"last_verify": {"profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id, "counts": counts}})
    write_hr3_checkpoint(tasks, {"action": "verify", "profile": profile_name, "overall": overall, "ok": ok, "run_id": run_id})
    print(json.dumps(curated, indent=2, sort_keys=True))
    return 0 if ok else 1


def cmd_report_hr3(args) -> int:
    tasks = load_hr3_tasks()
    errors, warnings = hr3_validate(tasks, check_crosswalk=True)
    status = build_hr3_status(tasks)
    atomic_write_json(HR3_STATUS_PATH, sanitize_value(status))
    atomic_write_text(ROOT / "docs" / "STATUS_HR3.md", render_hr3_status_markdown(status))
    summary = {
        "ok": not errors, "ledger": "hr3", "task_count": len(tasks),
        "counts": hr3_counts(tasks), "dag_fingerprint": status["dag_fingerprint"],
        "inherited_crosswalk": status["inherited_crosswalk"], "errors": errors, "warnings": warnings,
        "blocked_chains": hr3_blocked_chains(tasks),
        "status_artifact": "artifacts/reports/hr3_status.json",
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    write_hr3_state({"last_report": summary})
    write_hr3_checkpoint(tasks, {"action": "report", "ok": not errors})
    return 0 if not errors else 1


def cmd_resume_hr3(args) -> int:
    tasks = load_hr3_tasks()
    errors, warnings = hr3_validate(tasks, check_crosswalk=True)
    ready = hr3_eligible(tasks) if not errors else []
    state = {}
    checkpoint = {}
    for path, target in ((HR3_STATE_PATH, "state"), (HR3_CHECKPOINT_PATH, "checkpoint")):
        if path.exists():
            try:
                loaded = load_json(path)
            except Exception as error:
                loaded = {"checkpoint_error": str(error)}
            if target == "state":
                state = loaded
            else:
                checkpoint = loaded
    result = {
        "ok": not errors, "ledger": "hr3", "environment": system_facts(),
        "source": current_source_fingerprint(), "source_tree": source_tree_fingerprint(),
        "ledger_errors": errors, "ledger_warnings": warnings,
        "next": hr3_summary_task(ready[0]) if ready else None,
        "blocked_chains": hr3_blocked_chains(tasks), "counts": hr3_counts(tasks),
        "dag_fingerprint": hr3_dag_fingerprint(tasks), "checkpoint": checkpoint,
        "last_state": state, "inherited_crosswalk": build_hr3_status(tasks)["inherited_crosswalk"],
    }
    print(json.dumps(sanitize_value(result), indent=2, sort_keys=True))
    write_hr3_state({"last_resume": {"next": result["next"], "at": utc_now()}})
    write_hr3_checkpoint(tasks, {"action": "resume", "next_id": (result["next"] or {}).get("id")})
    return 0 if not errors else 1


def cmd_block_hr3(args) -> int:
    tasks = load_hr3_tasks()
    task = next((item for item in tasks if item["id"] == args.task), None)
    if not task:
        print(json.dumps({"ok": False, "error": "unknown HR3 task"}, indent=2))
        return 1
    if len(args.reason) < 20:
        print(json.dumps({"ok": False, "error": "substantive blocker reason required"}, indent=2))
        return 1
    task["status"] = "BLOCKED_ENV"
    task["blockers"] = [args.reason]
    task["next_action"] = "Provide the documented external environment requirement or retry setup."
    errors, warnings = save_hr3_tasks(tasks)
    if errors:
        print(json.dumps({"ok": False, "errors": errors}, indent=2, sort_keys=True))
        return 1
    write_hr3_state({"last_block": {"task": task["id"], "reason": args.reason}})
    write_hr3_checkpoint(tasks, {"action": "block", "task": task["id"], "warnings": warnings})
    print(json.dumps({"ok": True, "task": task["id"], "status": task["status"]}, indent=2))
    return 0


def cmd_verify(args) -> int:
    try:
        hr3_config = load_hr3_config()
    except FileNotFoundError:
        hr3_config = {}
    if args.profile in (hr3_config.get("profiles") or {}):
        return cmd_verify_hr3(args.profile)
    try:
        hr2_config = load_hr2_config()
    except FileNotFoundError:
        hr2_config = {}
    if args.profile in (hr2_config.get("profiles") or {}):
        return cmd_verify_hr2(args.profile)
    try:
        hr_config = load_hr1_config()
    except FileNotFoundError:
        hr_config = {}
    if args.profile in (hr_config.get("profiles") or {}):
        return cmd_verify_hr1(args.profile)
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
        result = execute(argv, run_dir, int(profile.get("timeout_seconds", config["command_timeout_seconds"])), facts)
        results.append(result)
        if result["status"] != "pass":
            print(f"[verify {profile_name}] FAILED: {' '.join(argv)} (exit {result['exit_code']})", file=sys.stderr)
            for key in ("stdout_path", "stderr_path"):
                path = ROOT / result[key]
                if path.exists():
                    text = path.read_text(encoding="utf-8", errors="replace")
                    print(f"----- {key} (last 8000 chars) -----", file=sys.stderr)
                    print(text[-8000:], file=sys.stderr)
            break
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
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_block_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_block_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_block_hr1(args)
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
            lines.append(f"- **{t['id']}** {t['status']} â€” {t['title']}")
    lines += ["", "## Research decisions", ""]
    for t in tasks:
        if t.get("research_decision"):
            lines.append(f"- {t['id']}: {t['research_decision']}")
    lines.append("")
    return "\n".join(lines)


def cmd_report(args) -> int:
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_report_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_report_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_report_hr1(args)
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
    if getattr(args, "ledger", "v2") == "hr3":
        return cmd_resume_hr3(args)
    if getattr(args, "ledger", "v2") == "hr2":
        return cmd_resume_hr2(args)
    if getattr(args, "ledger", "v2") == "hr1":
        return cmd_resume_hr1(args)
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
    parser = argparse.ArgumentParser(description="QRT completion harness (v2 + HR1 + HR2 ledgers)")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("doctor")

    def ledger_option(command_parser):
        command_parser.add_argument("--ledger", choices=["v2", "hr1", "hr2", "hr3"], default="v2")

    ledger_option(sub.add_parser("validate-ledger"))
    ledger_option(sub.add_parser("next"))
    task = sub.add_parser("task")
    task.add_argument("--task", required=True)
    ledger_option(task)
    verify = sub.add_parser("verify")
    verify.add_argument("--profile", required=True)
    ledger_option(sub.add_parser("report"))
    ledger_option(sub.add_parser("resume"))
    block = sub.add_parser("block")
    block.add_argument("--task", required=True)
    block.add_argument("--reason", required=True)
    ledger_option(block)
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
