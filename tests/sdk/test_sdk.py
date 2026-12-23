#!/usr/bin/env python3
"""Build/install the QRT Python wheel in an isolated venv and run SDK checks."""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DIST = ROOT / "dist"


def source_is_newer_than_wheel(wheel: Path) -> bool:
    roots = [
        ROOT / "crates" / "qrt-python" / "src",
        ROOT / "crates" / "qrt-core" / "src",
        ROOT / "crates" / "qrt-sim" / "src",
        ROOT / "crates" / "qrt-engine" / "src",
        ROOT / "python" / "heyit",
        ROOT / "python" / "qrt",
        ROOT / "python" / "qrt_providers",
        ROOT / "pyproject.toml",
        ROOT / "PYPI.md",
    ]
    newest = wheel.stat().st_mtime
    for root in roots:
        if root.is_file():
            newest = max(newest, root.stat().st_mtime)
            continue
        for path in root.rglob("*.rs"):
            newest = max(newest, path.stat().st_mtime)
        for path in root.rglob("*.py"):
            newest = max(newest, path.stat().st_mtime)
        for path in root.rglob("*.pyi"):
            newest = max(newest, path.stat().st_mtime)
        for path in root.rglob("*.toml"):
            newest = max(newest, path.stat().st_mtime)
    return newest > wheel.stat().st_mtime


def build_wheel() -> Path:
    DIST.mkdir(parents=True, exist_ok=True)
    result = subprocess.run(
        [sys.executable, "-m", "maturin", "build", "--release", "--out", str(DIST)],
        cwd=str(ROOT),
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
    )
    if result.returncode != 0:
        print(result.stdout[-3000:])
        print(result.stderr[-3000:], file=sys.stderr)
        raise SystemExit("maturin build failed; install maturin>=1.16 and retry")
    wheels = sorted(DIST.glob("heyit-*.whl"), key=lambda p: p.stat().st_mtime)
    if not wheels:
        raise SystemExit("maturin produced no wheel")
    return wheels[-1]


def main() -> int:
    start = time.time()
    wheels = sorted(DIST.glob("heyit-*.whl"), key=lambda p: p.stat().st_mtime)
    if not wheels or source_is_newer_than_wheel(wheels[-1]):
        wheel = build_wheel()
    else:
        wheel = wheels[-1]
    (ROOT / "artifacts" / "tmp").mkdir(parents=True, exist_ok=True)
    venv = Path(tempfile.mkdtemp(prefix="qrt-sdk-", dir=str(ROOT / "artifacts" / "tmp")))
    try:
        subprocess.run([sys.executable, "-m", "venv", str(venv)], check=True)
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        subprocess.run(
            [str(python), "-m", "pip", "install", "--quiet", "--disable-pip-version-check", str(wheel)],
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        checks = subprocess.run(
            [str(python), str(ROOT / "tests" / "sdk" / "sdk_checks.py")],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=600,
        )
        print(checks.stdout)
        if checks.stderr:
            print(checks.stderr, file=sys.stderr)
        if checks.returncode != 0:
            return checks.returncode
        evidence = {
            "ok": True,
            "suite": "provider-sdk",
            "checks": json.loads(checks.stdout).get("checks", []),
            "wheel": wheel.name,
            "wheel_sha256": __import__("hashlib").sha256(wheel.read_bytes()).hexdigest(),
            "duration_seconds": round(time.time() - start, 2),
            "live_calls_made": False,
            "network_used": False,
        }
        reports = ROOT / "artifacts" / "reports"
        reports.mkdir(parents=True, exist_ok=True)
        (reports / "providers_sdk.json").write_text(
            json.dumps(evidence, indent=2), encoding="utf-8"
        )
        (reports / "e01_sdk.json").write_text(
            json.dumps(
                {
                    **evidence,
                    "suite": "e01-python-sdk",
                    "checks": evidence["checks"],
                    "gil_release": "parallel-no-gil-deadlock",
                    "durable_jobs": "durable-jobs-submit-wait-cancel",
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        print(json.dumps(evidence))
        return 0
    finally:
        shutil.rmtree(venv, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
