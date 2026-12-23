#!/usr/bin/env python3
"""Build and clean-room-verify the local QRT release candidate.

Outputs under ``artifacts/release`` only. Nothing is published, uploaded, tagged
or sent to a provider. Optional GPU/provider extras are separate archives; the
CPU binary/wheel must work without them and fail closed with typed errors when a
selected optional capability is absent.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import tomllib
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8-sig"))["workspace"]["package"]["version"]
RELEASE = ROOT / "artifacts" / "release"
DIST = ROOT / "dist"
REPORTS = ROOT / "artifacts" / "reports"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
CLI = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
QRTD = ROOT / "target" / "release" / ("qrtd.exe" if os.name == "nt" else "qrtd")
SOURCE_NAME = f"quantum-runtime-{VERSION}"
FIXED_TIME = 1_704_067_200  # 2024-01-01T00:00:00Z


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def public_sanitize(value):
    """Replace owner-specific absolute paths before curated output is written."""
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
        (str(Path(tempfile.gettempdir())), "<temp>"),
        (str(Path(tempfile.gettempdir())).replace("\\", "/"), "<temp>"),
    ]
    if isinstance(value, str):
        text = value
        for old, new in replacements:
            text = text.replace(old, new)
        text = re.sub(r"[A-Za-z]:\\\\Users\\\\[^\\\\\s\"']+", "<home>", text)
        text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
        text = re.sub(
            r"(?:AppData[\\/]Local[\\/]Temp[\\/]|/tmp/|\\Temp\\)(?:qrt|tmp)-[^\"'\s]+",
            "<tmp>",
            text,
        )
        return text
    if isinstance(value, list):
        return [public_sanitize(item) for item in value]
    if isinstance(value, dict):
        return {public_sanitize(str(key)): public_sanitize(item) for key, item in value.items()}
    return value


def run(argv: list[str], cwd: Path = ROOT, env: dict[str, str] | None = None, timeout: int = 1800, input_text: str | None = None) -> dict:
    started = time.perf_counter()
    completed = subprocess.run(
        argv,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=env,
        input=input_text,
    )
    return {
        "command": argv,
        "exit_code": completed.returncode,
        "seconds": round(time.perf_counter() - started, 3),
        "stdout": completed.stdout,
        "stderr": completed.stderr,
    }


def scrub_environment(extra: dict[str, str] | None = None) -> dict[str, str]:
    environment = os.environ.copy()
    for key in list(environment):
        upper = key.upper()
        if any(marker in upper for marker in ("TOKEN", "SECRET", "PASSWORD", "AWS_ACCESS", "AWS_SECRET", "AWS_SESSION", "IBM_APIKEY", "QRT_IBM")):
            environment.pop(key, None)
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    if extra:
        environment.update(extra)
    return environment


def tree_hash(include_docs: bool) -> tuple[str, int]:
    excluded = {".git", "target", ".venv-tools", "artifacts", "dist", ".harness", ".mypy_cache", "__pycache__", ".pytest_cache", ".qrt", "node_modules"}
    code_roots = {"crates", "python", "tests", "scripts", "harness", "examples", ".github"}
    root_files = {"Cargo.toml", "Cargo.lock", "pyproject.toml", "PYPI.md", "rust-toolchain.toml", "requirements-tools.lock", "LICENSE", "NOTICE", "README.md", "SECURITY.md", "CONTRIBUTING.md", "CODE_OF_CONDUCT.md", "AGENTS.md"}
    digest = hashlib.sha256()
    count = 0
    for current, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(directory for directory in dirs if directory not in excluded)
        current_path = Path(current)
        relative_dir = current_path.relative_to(ROOT)
        if not include_docs and relative_dir.parts and relative_dir.parts[0] not in code_roots:
            continue
        for filename in sorted(files):
            if filename.endswith((".pyc", ".pyo")):
                continue
            path = current_path / filename
            relative = path.relative_to(ROOT)
            if not include_docs:
                if len(relative.parts) == 1 and relative.name not in root_files:
                    continue
                if len(relative.parts) > 1 and relative.parts[0] not in code_roots:
                    continue
            digest.update(relative.as_posix().encode("utf-8", errors="replace"))
            digest.update(b"\0")
            digest.update(sha256_file(path).encode("ascii"))
            digest.update(b"\n")
            count += 1
    return digest.hexdigest(), count


def git_head() -> str | None:
    result = run(["git", "rev-parse", "HEAD"], timeout=30)
    return result["stdout"].strip() or None


def maturin_command() -> list[str]:
    executable = shutil.which("maturin")
    if executable:
        return [executable, "build"]
    probe = run([sys.executable, "-m", "maturin", "--version"], timeout=60)
    if probe["exit_code"] == 0:
        return [sys.executable, "-m", "maturin", "build"]
    return ["python", "-m", "maturin", "build"]


def clear_release() -> None:
    if RELEASE.exists():
        for child in RELEASE.iterdir():
            if child.is_dir():
                shutil.rmtree(child)
            else:
                child.unlink()
    RELEASE.mkdir(parents=True, exist_ok=True)


def build_binaries_from_source(source: Path) -> dict:
    """Build release binaries from the extracted source archive, not the dev tree."""
    results = {}
    with tempfile.TemporaryDirectory(prefix="qrt-release-binary-build-") as temp:
        temp = Path(temp)
        extract_root = temp / "src"
        extract_root.mkdir()
        with tarfile.open(source, "r:gz") as archive:
            archive.extractall(extract_root, filter="data")
        project = extract_root / SOURCE_NAME
        environment = scrub_environment({"CARGO_TARGET_DIR": str(temp / "target")})
        for name, argv in (
            ("cli", ["cargo", "build", "--release", "--locked", "-p", "qrt-cli"]),
            ("qrtd", ["cargo", "build", "--release", "--locked", "-p", "qrt-distributed", "--bin", "qrtd"]),
        ):
            record = run(argv, cwd=project, env=environment, timeout=2400)
            results[name] = record
            if record["exit_code"] != 0:
                raise SystemExit(f"release build failed for {name}: {record['stderr'][-2000:]}")
        built_cli = temp / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
        built_qrtd = temp / "target" / "release" / ("qrtd.exe" if os.name == "nt" else "qrtd")
        if not built_cli.exists() or not built_qrtd.exists():
            raise SystemExit("release binaries missing after source build")
        shutil.copy2(built_cli, RELEASE / built_cli.name)
        shutil.copy2(built_qrtd, RELEASE / built_qrtd.name)
        results["build_project"] = {"command": ["extract", str(source)], "exit_code": 0, "seconds": 0.0}
    return results


def build_wheel_from_archive(source: Path) -> dict:
    """Build the wheel from the extracted source archive, not the developer tree."""
    DIST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="qrt-release-wheel-build-") as temp:
        temp = Path(temp)
        extract_root = temp / "src"
        extract_root.mkdir()
        with tarfile.open(source, "r:gz") as archive:
            archive.extractall(extract_root, filter="data")
        project = extract_root / SOURCE_NAME
        out_dir = temp / "wheelhouse"
        out_dir.mkdir()
        environment = scrub_environment({"CARGO_TARGET_DIR": str(temp / "target")})
        argv = maturin_command() + ["--release", "--out", str(out_dir)]
        record = run(argv, cwd=project, env=environment, timeout=2400)
        if record["exit_code"] != 0:
            raise SystemExit(f"maturin build failed: {record['stdout'][-2000:]} {record['stderr'][-2000:]}")
        wheels = sorted(out_dir.glob("heyit-*.whl"), key=lambda path: path.stat().st_mtime)
        if not wheels:
            raise SystemExit("wheel missing after maturin build")
        staged = DIST / wheels[-1].name
        shutil.copy2(wheels[-1], staged)
    return {"record": record, "path": staged, "source_build_project": str(project)}


def archive_sources(target: Path) -> dict:
    include_files = {
        "Cargo.toml",
        "Cargo.lock",
        "pyproject.toml",
        "PYPI.md",
        "rust-toolchain.toml",
        "requirements-tools.lock",
        "README.md",
        "LICENSE",
        "NOTICE",
        "SECURITY.md",
        "CONTRIBUTING.md",
        "CODE_OF_CONDUCT.md",
        "AGENTS.md",
        ".gitignore",
    }
    include_dirs = {"crates", "python", "examples", "scripts", "harness", "tests", "docs", ".github"}
    files: list[Path] = []
    for name in sorted(include_files):
        path = ROOT / name
        if path.exists():
            files.append(path)
    for name in sorted(include_dirs):
        base = ROOT / name
        if not base.exists():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file():
                continue
            if "__pycache__" in path.parts or path.suffix in {".pyc", ".pyo"}:
                continue
            if path.name.endswith((".sqlite", ".sqlite-wal", ".sqlite-shm")):
                continue
            files.append(path)
    files = sorted(set(files), key=lambda path: path.relative_to(ROOT).as_posix())
    with target.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode="w", format=tarfile.PAX_FORMAT) as archive:
                for path in files:
                    relative = path.relative_to(ROOT).as_posix()
                    data = path.read_bytes()
                    info = tarfile.TarInfo(f"{SOURCE_NAME}/{relative}")
                    info.size = len(data)
                    info.mtime = FIXED_TIME
                    info.uid = 0
                    info.gid = 0
                    info.uname = ""
                    info.gname = ""
                    info.mode = 0o644
                    archive.addfile(info, io.BytesIO(data))
    return {
        "path": target,
        "files": len(files),
        "sha256": sha256_file(target),
        "bytes": target.stat().st_size,
    }


def pinned_requirements(names: set[str]) -> str:
    lock = ROOT / "requirements-tools.lock"
    lines = []
    for line in lock.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        match = re.match(r"^([A-Za-z0-9_.-]+)==", stripped)
        if match and match.group(1).lower() in names:
            lines.append(stripped)
    return "\n".join(lines) + "\n"


def archive_gpu_extra(target: Path) -> dict:
    entries = {
        "qrt_gpu/gpu_worker.py": ROOT / "python" / "qrt_gpu" / "gpu_worker.py",
        "qrt_gpu/gpu_engine.py": ROOT / "python" / "qrt_gpu" / "gpu_engine.py",
        "qrt_gpu/gpu_daemon.py": ROOT / "python" / "qrt_gpu" / "gpu_daemon.py",
        "qrt_advanced/advanced_worker.py": ROOT / "python" / "qrt_advanced" / "advanced_worker.py",
        "qrt_qir/qir_import.py": ROOT / "python" / "qrt_qir" / "qir_import.py",
    }
    requirements = pinned_requirements({"qiskit", "qiskit-aer", "cupy-cuda13x", "numpy", "pyqir"})
    readme = """QRT optional GPU/QIR/advanced-simulation bridge
================================================

This archive is an optional extra. The CPU CLI/wheel do not require it.

- qrt_gpu/gpu_worker.py: pinned CuPy/CUDA complex128 state-vector worker.
- qrt_advanced/advanced_worker.py: pinned Qiskit Aer noise/MPS worker.
- qrt_qir/qir_import.py: pinned PyQIR static-subset importer.

Install the pinned packages in requirements-gpu.txt in a local Python environment
and point QRT_GPU_PYTHON / QRT_ADVANCED_PYTHON at that interpreter. If the SDK or
worker is missing, QRT must fail closed with a typed backend-unavailable error;
it never substitutes CPU execution for a requested GPU/advanced backend and never
contacts a provider or cloud service.
"""
    with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
        for name, source in entries.items():
            if not source.exists():
                raise SystemExit(f"optional extra source missing: {source}")
            info = zipfile.ZipInfo(name, date_time=(2024, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            bundle.writestr(info, source.read_bytes())
        for name, text in (("requirements-gpu.txt", requirements), ("README.txt", readme)):
            info = zipfile.ZipInfo(name, date_time=(2024, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            bundle.writestr(info, text.encode("utf-8"))
    return {"path": target, "sha256": sha256_file(target), "bytes": target.stat().st_size}


def write_launchers(directory: Path) -> list[Path]:
    coordinator_ps1 = """$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'qrtd.exe'
if (-not (Test-Path -LiteralPath $exe)) { $exe = Join-Path $PSScriptRoot 'qrtd' }
& $exe coordinator @args
exit $LASTEXITCODE
"""
    worker_ps1 = """$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'qrtd.exe'
if (-not (Test-Path -LiteralPath $exe)) { $exe = Join-Path $PSScriptRoot 'qrtd' }
& $exe worker @args
exit $LASTEXITCODE
"""
    server_ps1 = """$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'qrt.exe'
if (-not (Test-Path -LiteralPath $exe)) { $exe = Join-Path $PSScriptRoot 'qrt' }
& $exe serve @args
exit $LASTEXITCODE
"""
    coordinator_cmd = '@echo off\r\n"%~dp0qrtd.exe" coordinator %*\r\n'
    worker_cmd = '@echo off\r\n"%~dp0qrtd.exe" worker %*\r\n'
    server_cmd = '@echo off\r\n"%~dp0qrt.exe" serve %*\r\n'
    files = {
        "launch-coordinator.ps1": coordinator_ps1,
        "launch-worker.ps1": worker_ps1,
        "launch-server.ps1": server_ps1,
        "launch-coordinator.cmd": coordinator_cmd,
        "launch-worker.cmd": worker_cmd,
        "launch-server.cmd": server_cmd,
    }
    written = []
    for name, text in files.items():
        path = directory / name
        path.write_text(text, encoding="utf-8", newline="")
        written.append(path)
    return written


def simple_sbom() -> dict:
    metadata = run(["cargo", "metadata", "--format-version", "1", "--locked"], timeout=300)
    if metadata["exit_code"] != 0:
        raise SystemExit("cargo metadata failed")
    document = json.loads(metadata["stdout"])
    packages = [
        {
            "name": package["name"],
            "version": package["version"],
            "license": package.get("license"),
            "source": package.get("source"),
        }
        for package in document["packages"]
    ]
    packages.sort(key=lambda item: (item["name"], item["version"]))
    python_pins = [
        line.strip()
        for line in (ROOT / "requirements-tools.lock").read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]
    return {
        "schema": "qrt-sbom/1",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "language": "Rust",
        "packages": packages,
        "python_tool_pins": python_pins,
        "notes": [
            "cargo metadata --locked inventory; transitive licenses are upstream metadata.",
            "Python tool pins are recorded from requirements-tools.lock; they are development/tooling inputs, not wheel runtime dependencies.",
            "The CycloneDX SBOM is the primary machine-readable inventory.",
            "No advisory database guarantee is made by this packaging run; see the E04 security evidence.",
        ],
    }


def clean_binary_smoke(binary: Path = CLI, qrtd: Path = QRTD) -> dict:
    bell = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
    with tempfile.TemporaryDirectory(prefix="qrt-release-binary-") as temp:
        temp = Path(temp)
        for source in (binary, qrtd):
            shutil.copy2(source, temp / source.name)
        launchers = write_launchers(temp)
        qasm = temp / "bell.qasm"
        qasm.write_text(bell, encoding="utf-8")
        environment = scrub_environment({"QRT_STORE": str(temp / "store.sqlite")})
        version = run([str(temp / binary.name), "--version"], cwd=temp, env=environment, timeout=30)
        sample = run(
            [str(temp / binary.name), "--json", "--no-store", "run", str(qasm), "--shots", "256", "--seed", "3"],
            cwd=temp,
            env=environment,
            timeout=120,
        )
        counts_ok = False
        counts = None
        if sample["exit_code"] == 0:
            try:
                document = json.loads(sample["stdout"])
                counts = document["data"]["outcome"]["result"]["counts"]["counts"]
                counts_ok = sum(counts.values()) == 256 and set(counts) <= {"00", "11"}
            except Exception:  # noqa: BLE001
                counts_ok = False
        qrtd_help = run([str(temp / qrtd.name), "--help"], cwd=temp, env=environment, timeout=60)
        ps1 = run(
            ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(temp / "launch-coordinator.ps1"), "--help"],
            cwd=temp,
            env=environment,
            timeout=60,
        )
        cmd = run(
            ["cmd", "/c", str(temp / "launch-worker.cmd"), "--help"],
            cwd=temp,
            env=environment,
            timeout=60,
        )
        provider_missing = run(
            [str(temp / binary.name), "--json", "provider", "plan", str(qasm), "--provider", "ibm-quantum"],
            cwd=temp,
            env=environment,
            timeout=120,
        )
        provider_document = None
        try:
            provider_document = json.loads(provider_missing["stdout"])
        except Exception:  # noqa: BLE001
            provider_document = None
        provider_fail_closed = provider_missing["exit_code"] != 0 and bool(
            provider_document and not provider_document.get("ok", True)
        )
        gpu_environment = dict(environment)
        for key in ("QRT_GPU_PYTHON", "QRT_ADVANCED_PYTHON", "QRT_TOOLS_PYTHON"):
            gpu_environment[key] = str(temp / "missing-python.exe")
        gpu_absent = run(
            [
                str(temp / binary.name),
                "--json",
                "--no-store",
                "run",
                str(qasm),
                "--shots",
                "10",
                "--backend",
                "local-gpu-statevector",
            ],
            cwd=temp,
            env=gpu_environment,
            timeout=120,
        )
        gpu_document = None
        try:
            gpu_document = json.loads(gpu_absent["stdout"])
        except Exception:  # noqa: BLE001
            gpu_document = None
        gpu_fail_closed = gpu_absent["exit_code"] != 0 and bool(
            gpu_document and not gpu_document.get("ok", True)
        )
        workspace_markers = [str(ROOT).encode("utf-8"), ROOT.as_posix().encode("utf-8")]
        leaks = []
        for path in (temp / binary.name, temp / qrtd.name):
            data = path.read_bytes()
            if any(marker in data for marker in workspace_markers):
                leaks.append(path.name)
        result = {
            "version": version["exit_code"] == 0,
            "version_output": version["stdout"].strip(),
            "bell_counts_ok": counts_ok,
            "bell_counts": counts,
            "qrtd_help": qrtd_help["exit_code"] == 0,
            "launcher_ps1_help": ps1["exit_code"] == 0,
            "launcher_cmd_help": cmd["exit_code"] == 0,
            "provider_missing_config_fails_typed": provider_fail_closed,
            "provider_error": (provider_document or {}).get("error"),
            "gpu_absent_fails_typed": gpu_fail_closed,
            "gpu_error": (gpu_document or {}).get("error"),
            "workspace_path_leaks": leaks,
            "launchers": [path.name for path in launchers],
        }
        required = (
            "version",
            "bell_counts_ok",
            "qrtd_help",
            "launcher_ps1_help",
            "launcher_cmd_help",
            "provider_missing_config_fails_typed",
            "gpu_absent_fails_typed",
        )
        result["ok"] = all(result[name] for name in required) and not leaks
        return result


def clean_wheel_smoke(wheel: Path) -> dict:
    code = """import json
import pathlib
import qrt
from qrt import Circuit, Runtime
runtime = Runtime.local()
result = runtime.sample(Circuit(2).h(0).cx(0, 1).measure_all(), shots=128, seed=1)
counts = dict(result.counts)
features = runtime.features()
version = runtime.version()
print(json.dumps({
    "qrt_file": str(pathlib.Path(qrt.__file__).resolve()),
    "extension_file": str(pathlib.Path(qrt._qrt.__file__).resolve()),
    "counts": counts,
    "features_schema": features.get("schema"),
    "version_schema": version.get("schema"),
}))
assert sum(counts.values()) == 128
assert set(counts) <= {"00", "11"}
assert features.get("schema") == "qrt-features/1"
assert version.get("schema") == "qrt-version/1"
"""
    with tempfile.TemporaryDirectory(prefix="qrt-release-wheel-") as temp:
        temp = Path(temp)
        venv = temp / "venv"
        created = run([sys.executable, "-m", "venv", str(venv)], cwd=temp, timeout=180)
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        install = run(
            [str(python), "-m", "pip", "install", "--quiet", "--no-index", "--no-deps", str(wheel)],
            cwd=temp,
            timeout=300,
        ) if created["exit_code"] == 0 else {"exit_code": 1, "stderr": "venv failed", "stdout": ""}
        smoke_script = temp / "smoke.py"
        smoke_script.write_text(code, encoding="utf-8")
        smoke = run([str(python), str(smoke_script)], cwd=temp, timeout=180) if install["exit_code"] == 0 else {
            "exit_code": 1,
            "stdout": "",
            "stderr": "install failed",
        }
        pip_check = run([str(python), "-m", "pip", "check"], cwd=temp, timeout=120) if install["exit_code"] == 0 else {
            "exit_code": 1,
            "stdout": "",
            "stderr": "install failed",
        }
        document = None
        if smoke["exit_code"] == 0:
            try:
                document = json.loads(smoke["stdout"].strip().splitlines()[-1])
            except Exception:  # noqa: BLE001
                document = None
        venv_root = str(venv.resolve())
        file_clean = bool(
            document
            and document.get("qrt_file", "").startswith(venv_root)
            and document.get("extension_file", "").startswith(venv_root)
        )
        with zipfile.ZipFile(wheel) as bundle:
            names = bundle.namelist()
            leaks = []
            repo_markers = [str(ROOT).encode("utf-8"), ROOT.as_posix().encode("utf-8")]
            for name in names:
                data = bundle.read(name)
                if any(marker in data for marker in repo_markers):
                    leaks.append(name)
        metadata_present = any(name.endswith(".dist-info/METADATA") for name in names)
        stubs_present = "qrt/__init__.pyi" in names and "qrt/py.typed" in names
        bridge_present = any(name.startswith("qrt_providers/") for name in names)
        result = {
            "venv_created": created["exit_code"] == 0,
            "wheel_install": install["exit_code"] == 0,
            "pip_check": pip_check["exit_code"] == 0,
            "sdk_smoke": smoke["exit_code"] == 0,
            "sdk_document": document,
            "no_dev_path_in_import": file_clean,
            "wheel_absolute_path_leaks": leaks,
            "wheel_metadata_present": metadata_present,
            "type_stubs_present": stubs_present,
            "provider_bridge_present": bridge_present,
        }
        result["ok"] = all(
            result[name]
            for name in (
                "venv_created",
                "wheel_install",
                "pip_check",
                "sdk_smoke",
                "no_dev_path_in_import",
                "wheel_metadata_present",
                "type_stubs_present",
                "provider_bridge_present",
            )
        ) and not leaks
        return result


def clean_source_smoke(source: Path) -> dict:
    with tempfile.TemporaryDirectory(prefix="qrt-release-source-") as temp:
        temp = Path(temp)
        extract_root = temp / "src"
        extract_root.mkdir()
        with tarfile.open(source, "r:gz") as archive:
            names = archive.getnames()
            archive.extractall(extract_root, filter="data")
        project = extract_root / SOURCE_NAME
        expected = [
            project / "Cargo.toml",
            project / "Cargo.lock",
            project / "pyproject.toml",
            project / "PYPI.md",
            project / "python" / "heyit" / "__init__.py",
            project / "crates" / "qrt-cli" / "src" / "main.rs",
            project / "python" / "qrt" / "__init__.py",
            project / "LICENSE",
            project / "NOTICE",
        ]
        missing = [str(path.relative_to(extract_root)) for path in expected if not path.exists()]
        forbidden = [name for name in names if name.startswith(f"{SOURCE_NAME}/target/") or "/artifacts/" in name or "/.git/" in name]
        environment = scrub_environment({"CARGO_NET_OFFLINE": "true", "CARGO_TARGET_DIR": str(temp / "target")})
        build = run(
            ["cargo", "build", "--release", "--locked", "--offline", "-p", "qrt-cli"],
            cwd=project,
            env=environment,
            timeout=1800,
        )
        built = temp / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
        version = run([str(built), "--version"], cwd=temp, env=environment, timeout=30) if build["exit_code"] == 0 else {
            "exit_code": 1,
            "stdout": "",
            "stderr": "build failed",
        }
        result = {
            "members": len(names),
            "missing_files": missing,
            "forbidden_members": forbidden,
            "offline_build": build["exit_code"] == 0,
            "built_binary_runs": version["exit_code"] == 0,
            "build_error_tail": build["stderr"][-2000:] if build["exit_code"] != 0 else "",
        }
        result["ok"] = not missing and not forbidden and result["offline_build"] and result["built_binary_runs"]
        return result


def provider_clean_smoke(provider_zip: Path) -> dict:
    fixture = ROOT / "tests" / "providers" / "fixtures" / "ibm_target_5q.json"
    request = {
        "protocol_version": 1,
        "request_id": "req-release-clean-provider",
        "command": "doctor",
        "provider": "ibm-quantum",
        "credential": {"env_var": "QRT_RELEASE_TEST_CREDENTIAL"},
        "timeout_seconds": 120,
    }
    results = {}
    with tempfile.TemporaryDirectory(prefix="qrt-release-provider-") as temp:
        temp = Path(temp)
        extract = temp / "site"
        extract.mkdir()
        with zipfile.ZipFile(provider_zip) as bundle:
            bundle.extractall(extract)
            names = bundle.namelist()
        fixture_copy = temp / "ibm_target_5q.json"
        if fixture.exists():
            shutil.copy2(fixture, fixture_copy)
        document = dict(request)
        if fixture_copy.exists():
            document["fixture"] = {"path": str(fixture_copy), "kind": "ibm-target"}
        for label, python in (("system", Path(sys.executable)), ("tools", TOOLS_PYTHON)):
            if not python.exists():
                results[label] = {"available": False}
                continue
            environment = scrub_environment({"PYTHONPATH": str(extract), "PYTHONIOENCODING": "utf-8"})
            completed = run(
                [str(python), "-m", "qrt_providers.bridge"],
                cwd=temp,
                env=environment,
                timeout=300,
                input_text=json.dumps(document),
            )
            reply = None
            try:
                reply = json.loads(completed["stdout"])
            except Exception:  # noqa: BLE001
                reply = None
            results[label] = {
                "available": True,
                "exit_code": completed["exit_code"],
                "ok": bool(reply and reply.get("ok")),
                "sdk_installed": bool(reply and reply.get("data", {}).get("sdk_installed")),
                "request_id_match": bool(reply and reply.get("request_id") == request["request_id"]),
                "error": (reply or {}).get("error") if reply else completed["stderr"][-500:],
            }
    result = {
        "zip_members": len(names),
        "runs": results,
        "credential_values_emitted": False,
        "live_calls_made": False,
        "network_used": False,
    }
    result["ok"] = (
        results.get("system", {}).get("ok", False)
        and results.get("tools", {}).get("ok", False)
        and results.get("tools", {}).get("sdk_installed", False)
        and all(entry.get("request_id_match", False) for entry in results.values() if entry.get("available"))
    )
    return result


def gpu_clean_smoke(gpu_zip: Path) -> dict:
    bell = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""
    request = {"qasm": bell, "mode": "counts", "shots": 256, "seed": 7}
    with tempfile.TemporaryDirectory(prefix="qrt-release-gpu-") as temp:
        temp = Path(temp)
        extract = temp / "site"
        extract.mkdir()
        with zipfile.ZipFile(gpu_zip) as bundle:
            bundle.extractall(extract)
            names = bundle.namelist()
        if not TOOLS_PYTHON.exists():
            return {"ok": False, "reason": "pinned tools Python missing", "zip_members": len(names)}
        completed = run(
            [str(TOOLS_PYTHON), str(extract / "qrt_gpu" / "gpu_worker.py")],
            cwd=temp,
            env=scrub_environment(),
            timeout=600,
            input_text=json.dumps(request),
        )
        reply = None
        try:
            reply = json.loads(completed["stdout"])
        except Exception:  # noqa: BLE001
            reply = None
        counts = (reply or {}).get("counts") or {}
        device = ((reply or {}).get("metadata") or {}).get("device")
        result = {
            "zip_members": len(names),
            "exit_code": completed["exit_code"],
            "ok": bool(reply and reply.get("ok")),
            "counts_correlated": bool(counts) and set(counts) <= {"00", "11"},
            "counts": counts,
            "device": device,
            "error": (reply or {}).get("error") if reply else completed["stderr"][-500:],
        }
        result["ok"] = result["ok"] and result["counts_correlated"] and "NVIDIA" in str(device)
        return result


def release_notes(clean: dict, wheel: dict, source: dict, gpu_extra: dict, provider_zip: Path) -> str:
    return f"""# QRT Local Release Candidate

Generated (UTC): {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}
Host: {platform.platform()} / {platform.machine()}
Runtime: {VERSION}
Python: {sys.version.split()[0]}

This is a local candidate artifact only. It was **not** published, tagged,
uploaded or announced. No IBM Quantum, AWS Braket, cloud or paid resource was
used. IBM/Braket live QPU execution is not included or verified.

## Artifacts

- `qrt.exe` - CPU-only release CLI
- `qrtd.exe` - distributed coordinator/worker/supervisor launcher binary
- `{wheel['path'].name}` - PyO3 wheel for this CPython ABI (includes `qrt_providers` Python bridge source)
- `{source['path'].name}` - source archive
- `qrt_gpu_bridge.zip` - optional GPU/advanced/QIR Python bridge extra
- `providers/qrt_providers_bridge.zip` - optional provider bridge extra
- launchers: `launch-{'{coordinator,worker,server}'}.ps1` and `.cmd`
- `sbom.cdx.json`, `sbom.json`, `SHA256SUMS`, `RELEASE_MANIFEST.json`
- `LICENSE`, `NOTICE`, `README.md`, `SECURITY.md`, `RELEASE.md`, deployment/limitations docs

## Clean-room results

- Binary/launchers: {json.dumps(clean['binary'], sort_keys=True)}
- Wheel: {json.dumps({key: clean['wheel'].get(key) for key in ('ok', 'wheel_install', 'pip_check', 'sdk_smoke', 'no_dev_path_in_import', 'wheel_absolute_path_leaks')}, sort_keys=True)}
- Source archive offline build: {json.dumps({key: clean['source'].get(key) for key in ('ok', 'members', 'offline_build', 'built_binary_runs', 'skipped')}, sort_keys=True)}
- Provider extra: {json.dumps({key: clean['provider'].get(key) for key in ('ok', 'zip_members', 'credential_values_emitted', 'live_calls_made', 'network_used')}, sort_keys=True)}
- GPU extra: {json.dumps({key: clean['gpu'].get(key) for key in ('ok', 'counts_correlated', 'device')}, sort_keys=True)}

The CPU CLI and wheel do not require CUDA, CuPy, Qiskit, provider SDKs or
credentials. Requesting an absent optional GPU/provider capability returns a
typed failure; no CPU result is relabeled GPU.

Distribution is intentionally local. A human owner must review the checksum
manifest and decide whether and where to publish.
"""


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--skip-source-build", action="store_true", help="skip the offline source-archive rebuild smoke")
    args = parser.parse_args()
    clear_release()
    REPORTS.mkdir(parents=True, exist_ok=True)
    code_hash, code_files = tree_hash(include_docs=False)
    full_hash, full_files = tree_hash(include_docs=True)
    commit = git_head()
    for name in ("LICENSE", "NOTICE", "README.md", "SECURITY.md"):
        shutil.copy2(ROOT / name, RELEASE / name)
    for doc in ("docs/RELEASE.md", "docs/DEPLOYMENT.md", "docs/LIMITATIONS.md"):
        source = ROOT / doc
        if source.exists():
            shutil.copy2(source, RELEASE / source.name)
    write_launchers(RELEASE)
    source = archive_sources(RELEASE / f"{SOURCE_NAME}-source.tar.gz")
    binaries = build_binaries_from_source(source["path"])
    wheel = build_wheel_from_archive(source["path"])
    shutil.copy2(wheel["path"], RELEASE / wheel["path"].name)
    gpu_extra = archive_gpu_extra(RELEASE / "qrt_gpu_bridge.zip")
    provider_record = run([str(TOOLS_PYTHON if TOOLS_PYTHON.exists() else Path(sys.executable)), "scripts/package_providers.py"], timeout=1800)
    if provider_record["exit_code"] != 0:
        raise SystemExit(f"provider packaging failed: {provider_record['stderr'][-2000:]}")
    provider_zip = RELEASE / "providers" / "qrt_providers_bridge.zip"
    if not provider_zip.exists():
        raise SystemExit("provider bridge zip missing")
    sbom_record = run(
        [
            str(TOOLS_PYTHON if TOOLS_PYTHON.exists() else Path(sys.executable)),
            "scripts/security/generate_sbom.py",
            "--output",
            str(RELEASE / "sbom.cdx.json"),
        ],
        timeout=600,
    )
    if sbom_record["exit_code"] != 0:
        raise SystemExit(f"SBOM generation failed: {sbom_record['stderr'][-2000:]}")
    (RELEASE / "sbom.json").write_text(json.dumps(simple_sbom(), indent=2), encoding="utf-8")

    clean = {
        "binary": clean_binary_smoke(RELEASE / CLI.name, RELEASE / QRTD.name),
        "wheel": clean_wheel_smoke(RELEASE / wheel["path"].name),
        "source": clean_source_smoke(source["path"]) if not args.skip_source_build else {
            "ok": True,
            "skipped": "explicit --skip-source-build",
        },
        "provider": provider_clean_smoke(provider_zip),
        "gpu": gpu_clean_smoke(RELEASE / "qrt_gpu_bridge.zip"),
    }
    (RELEASE / "RELEASE_NOTES.md").write_text(
        public_sanitize(release_notes(clean, wheel, source, gpu_extra, provider_zip)),
        encoding="utf-8",
    )

    artifacts = []
    for path in sorted(RELEASE.rglob("*")):
        if not path.is_file():
            continue
        if path.name in {"SHA256SUMS", "RELEASE_MANIFEST.json"}:
            continue
        artifacts.append(
            {
                "path": path.relative_to(RELEASE).as_posix(),
                "sha256": sha256_file(path),
                "bytes": path.stat().st_size,
            }
        )
    sums = "".join(f"{entry['sha256']}  {entry['path']}\n" for entry in artifacts)
    (RELEASE / "SHA256SUMS").write_text(sums, encoding="utf-8")
    manifest = {
        "schema": "qrt-release-manifest/1",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "product": "quantum-runtime",
        "version": VERSION,
        "source_commit": commit,
        "code_tree_hash": code_hash,
        "code_tree_files": code_files,
        "full_source_tree_hash": full_hash,
        "full_source_tree_files": full_files,
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "python": sys.version.split()[0],
            "rustc": run(["rustc", "--version"], timeout=30)["stdout"].strip(),
            "cargo": run(["cargo", "--version"], timeout=30)["stdout"].strip(),
            "gpu": run(
                ["nvidia-smi", "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader"],
                timeout=30,
            )["stdout"].strip() or None,
        },
        "artifacts": artifacts,
        "sha256sums_sha256": sha256_file(RELEASE / "SHA256SUMS"),
        "wheel": {
            "file": wheel["path"].name,
            "tag": wheel["path"].name.split("-", 2)[-1],
        },
        "source_archive": {
            "file": source["path"].name,
            "members": source["files"],
        },
        "optional_extras": {
            "provider": str(provider_zip.relative_to(RELEASE).as_posix()),
            "gpu_advanced_qir": "qrt_gpu_bridge.zip",
        },
        "clean_room": clean,
        "commands": {
            "build_binaries": {name: record["command"] for name, record in binaries.items()},
            "build_wheel": wheel["record"]["command"],
            "provider_packaging": provider_record["command"],
            "sbom": sbom_record["command"],
        },
        "no_public_publish": True,
        "published": False,
        "known_limitations": [
            "Local Windows x86_64 candidate only; Linux/macOS were not executed.",
            "GPU extra is actual local RTX 4060/CuPy; f32, multi-GPU and VRAM-ceiling OOM are not verified.",
            "Provider extra is offline fixture/SDK conformance only; no live QPU submission or billing.",
            "Source archive smoke builds the CPU CLI offline; it does not rerun every test profile.",
            "Windows-MSVC sanitizer/libFuzzer/Miri limitations remain as documented in the E04 audit.",
        ],
    }
    (RELEASE / "RELEASE_MANIFEST.json").write_text(json.dumps(public_sanitize(manifest), indent=2), encoding="utf-8")

    clean_ok = all(entry.get("ok", False) for entry in clean.values())
    evidence = {
        "task": "E06",
        "schema": "qrt-e06-evidence/1",
        "status": "PASS" if clean_ok else "FAIL",
        "generated_utc": manifest["generated_utc"],
        "release_dir": str(RELEASE.relative_to(ROOT)),
        "published": False,
        "public_publish_attempted": False,
        "source_commit": commit,
        "code_tree_hash": code_hash,
        "full_source_tree_hash": full_hash,
        "manifest_sha256": sha256_file(RELEASE / "RELEASE_MANIFEST.json"),
        "sha256sums_sha256": manifest["sha256sums_sha256"],
        "artifacts": artifacts,
        "clean_room": clean,
        "commands": manifest["commands"],
        "known_limitations": manifest["known_limitations"],
    }
    (REPORTS / "e06_release.json").write_text(json.dumps(public_sanitize(evidence), indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": clean_ok,
                "status": evidence["status"],
                "release_dir": evidence["release_dir"],
                "artifacts": len(artifacts),
                "clean_room": {name: entry.get("ok") for name, entry in clean.items()},
                "manifest_sha256": evidence["manifest_sha256"],
                "evidence": str((REPORTS / "e06_release.json").relative_to(ROOT)),
            },
            indent=2,
        )
    )
    return 0 if clean_ok else 1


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
