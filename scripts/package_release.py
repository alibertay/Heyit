#!/usr/bin/env python3
"""Build local release artifacts, checksums, SBOM and run clean-room smoke tests.

This script never publishes or uploads anything. It only writes under
artifacts/release and a fresh temporary directory.
"""
from __future__ import annotations

import hashlib
import json
import tomllib
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8-sig"))["workspace"]["package"]["version"]
RELEASE = ROOT / "artifacts" / "release"


def run(argv, **kwargs):
    return subprocess.run(
        argv,
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        **kwargs,
    )


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_binary() -> Path:
    result = run(["cargo", "build", "--release", "-p", "qrt-cli"])
    if result.returncode != 0:
        print(result.stdout[-3000:])
        print(result.stderr[-3000:], file=sys.stderr)
        raise SystemExit("release build failed")
    name = "qrt.exe" if os.name == "nt" else "qrt"
    binary = ROOT / "target" / "release" / name
    if not binary.exists():
        raise SystemExit("release binary missing")
    return binary


def build_wheel() -> Path:
    result = run(
        [sys.executable, "-m", "maturin", "build", "--release", "--out", str(ROOT / "dist")],
        timeout=1800,
    )
    if result.returncode != 0:
        print(result.stdout[-3000:])
        print(result.stderr[-3000:], file=sys.stderr)
        raise SystemExit("maturin build failed; install maturin>=1.16")
    wheels = sorted((ROOT / "dist").glob("heyit-*.whl"), key=lambda p: p.stat().st_mtime)
    if not wheels:
        raise SystemExit("wheel missing")
    return wheels[-1]


def sbom() -> dict:
    metadata = run(["cargo", "metadata", "--format-version", "1", "--locked"])
    if metadata.returncode != 0:
        raise SystemExit("cargo metadata failed")
    document = json.loads(metadata.stdout)
    packages = []
    for package in document["packages"]:
        packages.append(
            {
                "name": package["name"],
                "version": package["version"],
                "license": package.get("license"),
                "source": package.get("source"),
                "rust_only": True,
            }
        )
    packages.sort(key=lambda p: (p["name"], p["version"]))
    return {
        "schema": "qrt-sbom/1",
        "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "language": "Rust",
        "packages": packages,
        "python_runtime_dependencies": [],
        "notes": [
            "cargo metadata --locked inventory; transitive licenses are upstream metadata.",
            "SQLite is bundled by libsqlite3-sys and is public domain.",
            "No advisory database scan was performed in this local packaging run.",
        ],
    }


def clean_room(binary: Path, wheel: Path) -> dict:
    bell = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
    with tempfile.TemporaryDirectory(prefix="qrt-clean-") as temp:
        temp = Path(temp)
        staged = temp / binary.name
        shutil.copy2(binary, staged)
        qasm = temp / "bell.qasm"
        qasm.write_text(bell, encoding="utf-8")
        version = subprocess.run(
            [str(staged), "--version"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        if version.returncode != 0:
            raise SystemExit("clean-room version check failed")
        sample = subprocess.run(
            [
                str(staged),
                "--json",
                "--no-store",
                "run",
                str(qasm),
                "--shots",
                "256",
                "--seed",
                "3",
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
        if sample.returncode != 0:
            raise SystemExit(f"clean-room run failed: {sample.stderr[-1000:]}")
        document = json.loads(sample.stdout)
        counts = document["data"]["outcome"]["result"]["counts"]["counts"]
        if sum(counts.values()) != 256 or not set(counts) <= {"00", "11"}:
            raise SystemExit(f"clean-room counts invalid: {counts}")
        venv = temp / "venv"
        venv_result = subprocess.run(
            [sys.executable, "-m", "venv", str(venv)],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
        if venv_result.returncode != 0:
            raise SystemExit("clean-room venv creation failed")
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        install = subprocess.run(
            [str(python), "-m", "pip", "install", "--quiet", str(wheel)],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=300,
        )
        if install.returncode != 0:
            raise SystemExit(f"clean-room wheel install failed: {install.stderr[-1000:]}")
        sdk = subprocess.run(
            [
                str(python),
                "-c",
                "from qrt import Runtime, Circuit; r=Runtime.local(); "
                "s=r.sample(Circuit(2).h(0).cx(0,1).measure_all(), shots=100, seed=1); "
                "assert sum(s.counts.values())==100 and set(s.counts)<= {'00','11'}; print('sdk-ok')",
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
        if sdk.returncode != 0 or "sdk-ok" not in sdk.stdout:
            raise SystemExit(f"clean-room SDK smoke failed: {sdk.stderr[-1000:]}")
    return {"binary": "ok", "wheel": "ok", "sdk": "ok", "bell_counts": counts}


def main() -> int:
    RELEASE.mkdir(parents=True, exist_ok=True)
    binary = build_binary()
    wheel = build_wheel()
    shutil.copy2(binary, RELEASE / binary.name)
    shutil.copy2(wheel, RELEASE / wheel.name)
    for name in ("LICENSE", "NOTICE", "README.md", "SECURITY.md"):
        shutil.copy2(ROOT / name, RELEASE / name)
    clean = clean_room(binary, wheel)
    sbom_doc = sbom()
    (RELEASE / "sbom.json").write_text(json.dumps(sbom_doc, indent=2), encoding="utf-8")
    files = [
        RELEASE / binary.name,
        RELEASE / wheel.name,
        RELEASE / "LICENSE",
        RELEASE / "NOTICE",
        RELEASE / "sbom.json",
    ]
    sums = []
    for path in files:
        sums.append(f"{sha256(path)}  {path.name}")
    for name in ("README.md", "SECURITY.md"):
        sums.append(f"{sha256(RELEASE / name)}  {name}")
    (RELEASE / "SHA256SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8")
    notes = f"""# QRT Local Release Candidate

Generated (UTC): {datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}
Host: {platform.system()} {platform.release()} {platform.machine()}
Runtime: {VERSION}
Python: {sys.version.split()[0]}

This is a local candidate artifact only. It was not published, tagged or
uploaded. GPU, IBM and AWS live execution are not included or verified.

Artifacts:
- `{binary.name}` — CPU-only release CLI
- `{wheel.name}` — PyO3 wheel for this CPython ABI
- `SHA256SUMS` — checksums
- `sbom.json` — locked Cargo inventory (Rust)
- `LICENSE`, `NOTICE`, `README.md`, `SECURITY.md`

Clean-room checks: {json.dumps(clean, sort_keys=True)}
"""
    (RELEASE / "RELEASE_NOTES.md").write_text(notes, encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": True,
                "release_dir": str(RELEASE),
                "binary": binary.name,
                "wheel": wheel.name,
                "clean_room": clean,
                "checksums": sums,
                "published": False,
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except SystemExit:
        raise
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
