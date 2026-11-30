#!/usr/bin/env python3
"""Package and verify the versioned provider bridge.

Creates a deterministic zip of ``python/qrt_providers`` with a checksum
manifest, then invokes the extracted bridge with the system interpreter (no SDK
required) and, when available, the pinned tools interpreter. No provider
credentials are read and no network is used.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGE_SOURCE = ROOT / "python" / "qrt_providers"
OUTPUT_DIR = ROOT / "artifacts" / "release" / "providers"
REPORTS = ROOT / "artifacts" / "reports"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
FIXTURE = ROOT / "tests" / "providers" / "fixtures" / "ibm_target_5q.json"
BELL = ROOT / "examples" / "bell.qasm"

INCLUDED_SUFFIXES = {".py"}
INCLUDED_NAMES = {"README.md"}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def build_zip() -> tuple[Path, dict[str, str]]:
    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)
    archive = OUTPUT_DIR / "qrt_providers_bridge.zip"
    manifest: dict[str, str] = {}
    files = sorted(
        path
        for path in PACKAGE_SOURCE.rglob("*")
        if path.is_file()
        and (path.suffix in INCLUDED_SUFFIXES or path.name in INCLUDED_NAMES)
        and "__pycache__" not in path.parts
    )
    if not files:
        raise SystemExit("provider bridge source files are missing")
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
        for path in files:
            relative = path.relative_to(PACKAGE_SOURCE.parent).as_posix()
            data = path.read_bytes()
            info = zipfile.ZipInfo(relative, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            bundle.writestr(info, data)
            manifest[relative] = sha256_bytes(data)
    return archive, manifest


def invoke(extract_root: Path, python: Path, request: dict) -> dict:
    environment = os.environ.copy()
    environment["PYTHONPATH"] = str(extract_root)
    environment["PYTHONIOENCODING"] = "utf-8"
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    environment.pop("QRT_PROVIDERS_CONFIG", None)
    completed = subprocess.run(
        [str(python), "-m", "qrt_providers.bridge"],
        input=json.dumps(request).encode("utf-8"),
        capture_output=True,
        timeout=600,
        env=environment,
        cwd=str(ROOT),
    )
    if completed.returncode != 0:
        raise SystemExit(
            f"packaged bridge failed ({completed.returncode}): "
            f"{completed.stdout[-2000:]!r} {completed.stderr[-2000:]!r}"
        )
    reply = json.loads(completed.stdout.decode("utf-8"))
    if reply.get("request_id") != request["request_id"]:
        raise SystemExit("packaged bridge reply request id mismatch")
    return reply


def doctor_request(provider: str, with_fixture: bool) -> dict:
    document = {
        "protocol_version": 1,
        "request_id": f"req-package-doctor-{provider}",
        "command": "doctor",
        "provider": provider,
        "credential": {"env_var": "QRT_PACKAGE_TEST_CREDENTIAL"},
        "timeout_seconds": 120,
    }
    if with_fixture:
        document["fixture"] = {
            "path": str(FIXTURE),
            "kind": "ibm-target" if provider == "ibm-quantum" else "braket-device",
        }
    return document


def main() -> int:
    archive, manifest = build_zip()
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-provider-package-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        extract_root = temp / "site"
        extract_root.mkdir()
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(extract_root)
        for relative, digest in manifest.items():
            extracted = extract_root / relative
            if sha256_bytes(extracted.read_bytes()) != digest:
                raise SystemExit(f"packaged file checksum mismatch: {relative}")
        checks.append("checksums-verified")

        reply = invoke(extract_root, Path(sys.executable), doctor_request("ibm-quantum", False))
        if not reply.get("ok"):
            raise SystemExit(f"system-python packaged doctor failed: {reply}")
        checks.append("system-python-doctor")
        if reply["data"]["sdk_installed"]:
            checks.append("system-python-sdk-detected")

        if TOOLS_PYTHON.exists():
            reply = invoke(extract_root, TOOLS_PYTHON, doctor_request("ibm-quantum", True))
            if not reply.get("ok") or not reply["data"]["sdk_installed"]:
                raise SystemExit(f"tools-python packaged doctor failed: {reply}")
            versions = reply["data"]["sdk"].get("versions", {})
            if versions.get("qiskit") != "2.6.2":
                raise SystemExit(f"unexpected packaged Qiskit version: {versions}")
            checks.append("tools-python-sdk-pinned")
            checks.append("packaged-offline-capabilities")
        else:
            checks.append("tools-python-unavailable")

        wheel_candidates = sorted(
            (ROOT / "dist").glob("qrt_runtime-*.whl"), key=lambda path: path.stat().st_mtime
        )
        if wheel_candidates:
            with zipfile.ZipFile(wheel_candidates[-1]) as wheel:
                names = wheel.namelist()
            bridge_in_wheel = any(name.startswith("qrt_providers/") for name in names)
            if not bridge_in_wheel:
                raise SystemExit(
                    "the built wheel does not contain qrt_providers; rebuild with maturin"
                )
            checks.append("wheel-contains-bridge")

    REPORTS.mkdir(parents=True, exist_ok=True)
    evidence = {
        "ok": True,
        "suite": "provider-packaging",
        "archive": str(archive.relative_to(ROOT)),
        "archive_sha256": sha256_bytes(archive.read_bytes()),
        "files": manifest,
        "checks": checks,
        "credential_values_emitted": False,
        "live_calls_made": False,
        "network_used": False,
        "note": "Fresh network SDK installation is intentionally not executed; pinned SDKs come from the locked tools environment recorded by U04.",
    }
    (REPORTS / "providers_packaging.json").write_text(
        json.dumps(evidence, indent=2), encoding="utf-8"
    )
    manifest_path = OUTPUT_DIR / "SHA256SUMS"
    manifest_path.write_text(
        "".join(f"{digest}  {name}\n" for name, digest in sorted(manifest.items())),
        encoding="utf-8",
    )
    print(json.dumps({key: evidence[key] for key in ("ok", "archive", "checks")}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
