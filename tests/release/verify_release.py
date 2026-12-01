#!/usr/bin/env python3
"""Independent E06 verification of the local release candidate.

Recomputes checksums from the release directory, validates the manifest and tree
hashes, and reruns clean-room binary/wheel/source/provider/GPU smokes. No network,
provider credential or public publish is used.
"""
from __future__ import annotations

import json
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RELEASE = ROOT / "artifacts" / "release"
REPORTS = ROOT / "artifacts" / "reports"
sys.path.insert(0, str(ROOT))
from scripts.release import build_release as build  # noqa: E402


def verify_checksums() -> dict:
    sums = RELEASE / "SHA256SUMS"
    if not sums.exists():
        return {"ok": False, "error": "SHA256SUMS missing", "entries": 0}
    entries = []
    seen = set()
    failures = []
    for line in sums.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        parts = line.split("  ", 1)
        if len(parts) != 2:
            failures.append({"line": line, "reason": "malformed"})
            continue
        expected, relative = parts
        path = RELEASE / relative
        seen.add(relative)
        if not path.exists():
            failures.append({"path": relative, "reason": "missing"})
            continue
        actual = build.sha256_file(path)
        entries.append({"path": relative, "expected": expected, "actual": actual})
        if actual != expected:
            failures.append({"path": relative, "reason": "hash mismatch", "expected": expected, "actual": actual})
    present = {
        path.relative_to(RELEASE).as_posix()
        for path in RELEASE.rglob("*")
        if path.is_file() and path.name not in {"SHA256SUMS", "RELEASE_MANIFEST.json"}
    }
    unlisted = sorted(present - seen)
    return {
        "ok": not failures and not unlisted,
        "entries": len(entries),
        "failures": failures,
        "unlisted_files": unlisted,
    }


def verify_manifest() -> dict:
    path = RELEASE / "RELEASE_MANIFEST.json"
    if not path.exists():
        return {"ok": False, "error": "RELEASE_MANIFEST.json missing"}
    manifest = json.loads(path.read_text(encoding="utf-8"))
    failures = []
    if manifest.get("schema") != "qrt-release-manifest/1":
        failures.append("unexpected manifest schema")
    if manifest.get("published") is not False or manifest.get("no_public_publish") is not True:
        failures.append("manifest does not state local-only/no-publish")
    if manifest.get("sha256sums_sha256") != build.sha256_file(RELEASE / "SHA256SUMS"):
        failures.append("manifest SHA256SUMS hash mismatch")
    for entry in manifest.get("artifacts", []):
        file_path = RELEASE / entry["path"]
        if not file_path.exists():
            failures.append(f"artifact missing: {entry['path']}")
        elif build.sha256_file(file_path) != entry["sha256"]:
            failures.append(f"artifact hash mismatch: {entry['path']}")
    code_hash, code_files = build.tree_hash(include_docs=False)
    full_hash, full_files = build.tree_hash(include_docs=True)
    if manifest.get("code_tree_hash") != code_hash:
        failures.append("manifest code_tree_hash does not match current tree")
    if manifest.get("full_source_tree_hash") != full_hash:
        failures.append("manifest full_source_tree_hash does not match current tree")
    wheel = manifest.get("wheel", {}).get("file")
    source = manifest.get("source_archive", {}).get("file")
    for relative in (wheel, source):
        if not relative or not (RELEASE / relative).exists():
            failures.append(f"manifest references missing file: {relative}")
    return {
        "ok": not failures,
        "failures": failures,
        "manifest_sha256": build.sha256_file(path),
        "code_tree_hash": code_hash,
        "code_tree_files": code_files,
        "full_source_tree_hash": full_hash,
        "full_source_tree_files": full_files,
        "artifact_count": len(manifest.get("artifacts", [])),
        "published": manifest.get("published"),
        "wheel": wheel,
        "source_archive": source,
    }


def main() -> int:
    started = time.perf_counter()
    checks = {
        "checksums": verify_checksums(),
        "manifest": verify_manifest(),
    }
    manifest = json.loads((RELEASE / "RELEASE_MANIFEST.json").read_text(encoding="utf-8")) if (RELEASE / "RELEASE_MANIFEST.json").exists() else {}
    wheel_name = manifest.get("wheel", {}).get("file")
    source_name = manifest.get("source_archive", {}).get("file")
    if wheel_name:
        checks["wheel_clean_room"] = build.clean_wheel_smoke(RELEASE / wheel_name)
    if source_name:
        checks["source_clean_room"] = build.clean_source_smoke(RELEASE / source_name)
    provider_zip = RELEASE / "providers" / "qrt_providers_bridge.zip"
    if provider_zip.exists():
        checks["provider_clean_room"] = build.provider_clean_smoke(provider_zip)
    gpu_zip = RELEASE / "qrt_gpu_bridge.zip"
    if gpu_zip.exists():
        checks["gpu_clean_room"] = build.gpu_clean_smoke(gpu_zip)
    checks["binary_clean_room"] = build.clean_binary_smoke(RELEASE / "qrt.exe", RELEASE / "qrtd.exe")
    status = "PASS" if all(entry.get("ok", False) for entry in checks.values()) else "FAIL"
    evidence = {
        "task": "E06",
        "schema": "qrt-e06-verification/1",
        "status": status,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "duration_seconds": round(time.perf_counter() - started, 3),
        "release_dir": str(RELEASE.relative_to(ROOT)),
        "checks": checks,
        "published": False,
        "public_publish_attempted": False,
        "network_used_for_publish": False,
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    output = REPORTS / "e06_release_verify.json"
    output.write_text(json.dumps(build.public_sanitize(evidence), indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": status == "PASS",
                "status": status,
                "checks": {name: entry.get("ok", False) for name, entry in checks.items()},
                "evidence": str(output.relative_to(ROOT)),
                "duration_seconds": evidence["duration_seconds"],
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
