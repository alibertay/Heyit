#!/usr/bin/env python3
"""E03 documentation checker.

Executes every fenced command block marked `<!-- qrt-check: run -->` in a clean
environment (fresh durable store, no provider/server credentials) and validates
SDK stubs, JSON schema snapshots and provider dry-run policy. Unmarked blocks are
installation/service/owner-only snippets and are reported, not executed.
"""
from __future__ import annotations

import ast
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"
BINARY_DIRS = [ROOT / "target" / "debug", ROOT / "target" / "release"]
EVIDENCE = ROOT / "artifacts" / "reports" / "e03_docs_check.json"
MARKER = "<!-- qrt-check: run -->"
LIVE_TOKENS = ("--arm-live", "live_certification", "pip install", "maturin", "certgen", " serve ")
OWNER_LIVE_DOCS = {
    "docs/PROVIDERS_ONBOARDING.md",
    "docs/spec/PROVIDERS.md",
    "docs/LIMITATIONS.md",
}


def clean_env(store: Path):
    environment = os.environ.copy()
    for key in list(environment):
        upper = key.upper()
        if any(
            marker in upper
            for marker in (
                "QRT_SERVER_TOKEN",
                "QRT_IBM_TOKEN",
                "AWS_ACCESS_KEY_ID",
                "AWS_SECRET_ACCESS_KEY",
                "AWS_SESSION_TOKEN",
                "QRT_AWS_PROFILE",
            )
        ):
            environment.pop(key, None)
    environment["QRT_STORE"] = str(store)
    paths = [str(path) for path in BINARY_DIRS if path.exists()]
    environment["PATH"] = os.pathsep.join(paths + [environment.get("PATH", "")])
    return environment


def iter_blocks(path: Path):
    lines = path.read_text(encoding="utf-8").splitlines()
    index = 0
    while index < len(lines):
        marker = None
        if lines[index].strip() == MARKER:
            marker = MARKER
            index += 1
            if index >= len(lines):
                break
        if lines[index].startswith("```"):
            language = lines[index][3:].strip().lower()
            start = index + 1
            index += 1
            body = []
            while index < len(lines) and not lines[index].startswith("```"):
                body.append(lines[index])
                index += 1
            if index < len(lines):
                index += 1
            if language in {"bash", "sh", "shell", "powershell", "ps1", "text", ""}:
                yield marker, language, body
            continue
        index += 1


def qrt_binary() -> Path:
    suffix = ".exe" if os.name == "nt" else ""
    for directory in BINARY_DIRS:
        candidate = directory / ("qrt" + suffix)
        if candidate.exists():
            return candidate
    raise FileNotFoundError("qrt binary is not built")


def run_command(command: str, environment: dict, timeout=180):
    if command.startswith("python "):
        argv = [sys.executable] + shlex.split(command[len("python ") :], posix=False)
    else:
        argv = shlex.split(command, posix=False)
    if argv and argv[0] == "qrt":
        argv[0] = str(qrt_binary())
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
            env=environment,
        )
    except (subprocess.TimeoutExpired, FileNotFoundError) as error:
        return {
            "command": command,
            "ok": False,
            "error": str(error),
            "duration_seconds": round(time.perf_counter() - started, 2),
        }
    return {
        "command": command,
        "ok": completed.returncode == 0,
        "exit_code": completed.returncode,
        "stdout_tail": completed.stdout[-1000:],
        "stderr_tail": completed.stderr[-1000:],
        "duration_seconds": round(time.perf_counter() - started, 2),
    }


def main() -> int:
    if not (ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")).exists():
        raise SystemExit("build qrt first")
    started = time.perf_counter()
    failures = []
    executed = []
    skipped = []
    files = sorted(DOCS.rglob("*.md")) + [ROOT / "README.md"]
    with tempfile.TemporaryDirectory(
        prefix="qrt-docs-", dir=str(ROOT / "artifacts" / "tmp")
    ) as temp:
        temp = Path(temp)
        store = temp / "docs-jobs.sqlite"
        environment = clean_env(store)
        for path in files:
            relative = path.relative_to(ROOT).as_posix()
            for marker, language, body in iter_blocks(path):
                commands = [
                    line.strip()
                    for line in body
                    if line.strip() and not line.strip().startswith("#")
                ]
                if not commands:
                    continue
                if marker != MARKER:
                    skipped.append({"file": relative, "language": language, "commands": commands})
                    for command in commands:
                        if "provider submit" in command and "--arm-live" in command:
                            if relative not in OWNER_LIVE_DOCS:
                                failures.append(
                                    {
                                        "file": relative,
                                        "command": command,
                                        "error": "live provider command outside an owner-run block",
                                    }
                                )
                    continue
                for command in commands:
                    lowered = command.lower()
                    if any(token.strip() in lowered for token in LIVE_TOKENS):
                        failures.append(
                            {
                                "file": relative,
                                "command": command,
                                "error": "live/installation/service command marked runnable",
                            }
                        )
                        continue
                    if "<" in command or ">" in command:
                        failures.append(
                            {
                                "file": relative,
                                "command": command,
                                "error": "placeholder command cannot be run verbatim",
                            }
                        )
                        continue
                    result = run_command(command, environment)
                    result["file"] = relative
                    executed.append(result)
                    if not result["ok"]:
                        failures.append(result)

    pyi = ROOT / "python" / "qrt" / "__init__.pyi"
    try:
        ast.parse(pyi.read_text(encoding="utf-8"), filename=str(pyi))
        stub = {
            "ok": True,
            "file": "python/qrt/__init__.pyi",
            "py_typed": (ROOT / "python" / "qrt" / "py.typed").exists(),
        }
        if not stub["py_typed"]:
            failures.append({"file": "python/qrt", "error": "py.typed marker is missing"})
        mypy = run_command(
            f"python -m mypy --strict --no-incremental {pyi.relative_to(ROOT).as_posix()}",
            environment,
            timeout=300,
        )
        stub["mypy"] = mypy
        if not mypy["ok"] and "No module named mypy" not in mypy.get("stderr_tail", ""):
            failures.append(mypy)
    except SyntaxError as error:
        stub = {"ok": False, "error": str(error)}
        failures.append({"file": "python/qrt/__init__.pyi", "error": str(error)})

    schemas = []
    for path in sorted((DOCS / "spec" / "schemas").glob("*.json")):
        try:
            json.loads(path.read_text(encoding="utf-8"))
            schemas.append({"file": path.name, "ok": True})
        except json.JSONDecodeError as error:
            schemas.append({"file": path.name, "ok": False, "error": str(error)})
            failures.append({"file": f"docs/spec/schemas/{path.name}", "error": str(error)})

    result = {
        "ok": not failures,
        "suite": "e03-docs-check",
        "files_scanned": [path.relative_to(ROOT).as_posix() for path in files],
        "executed": executed,
        "skipped_blocks": skipped,
        "stub": stub,
        "schemas": schemas,
        "failures": failures,
        "duration_seconds": round(time.perf_counter() - started, 2),
        "limitations": [
            "Only blocks explicitly marked `qrt-check: run` are executed. Installation, long-running service and owner-authorized live-provider snippets are reported as skipped and are not claimed as clean-environment tested.",
        ],
    }
    EVIDENCE.parent.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": result["ok"],
                "executed": len(executed),
                "skipped_blocks": len(skipped),
                "failures": failures[:20],
                "evidence": str(EVIDENCE),
            },
            indent=2,
        )
    )
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
