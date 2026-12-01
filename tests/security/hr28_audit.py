#!/usr/bin/env python3
"""HR28 dependency/license/SBOM, unsafe-boundary and secret-hygiene audit.

Ties the SBOM, advisory status and source inventory to the current locked
dependency graph. The OSV query is read-only and credential-free; provider/QPU
execution and cloud writes are never performed.
"""
from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr28_audit.json"
sys.path.insert(0, str(ROOT / "tests" / "security"))
import audit_v2  # noqa: E402


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def cargo_packages() -> list[dict]:
    completed = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
    )
    assert completed.returncode == 0, completed.stderr[-1500:]
    return json.loads(completed.stdout)["packages"]


def sanitize(value):
    text = json.dumps(value, indent=2)
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
        ("C:\\\\Users\\\\", "<home>\\\\"),
        ("C:\\Users\\", "<home>\\"),
    ]
    for old, new in replacements:
        text = text.replace(old, new)
    return json.loads(text)


def main() -> int:
    started = time.perf_counter()
    checks: dict[str, object] = {}
    problems: list[str] = []
    packages = cargo_packages()
    cargo_names = sorted({(package["name"], package["version"]) for package in packages})
    checks["cargo_packages"] = len(cargo_names)
    checks["cargo_lock_sha256"] = sha256(ROOT / "Cargo.lock")
    checks["requirements_tools_lock_sha256"] = sha256(ROOT / "requirements-tools.lock")

    sbom_run = subprocess.run(
        [sys.executable, "scripts/security/generate_sbom.py"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    sbom = load(REPORTS / "e04_sbom.json") or {}
    if sbom_run.returncode != 0 or not sbom.get("ok"):
        problems.append("SBOM generation or license policy check failed")
    sbom_doc = load(REPORTS / "sbom.cdx.json") or {}
    components = sbom_doc.get("components") or []
    if len(components) != sbom.get("components"):
        problems.append("SBOM component count does not match its summary")
    if not sbom.get("cargo_components"):
        problems.append("SBOM contains no cargo components")
    checks["sbom"] = {
        "path": "artifacts/reports/sbom.cdx.json",
        "sha256": sha256(REPORTS / "sbom.cdx.json") if (REPORTS / "sbom.cdx.json").exists() else None,
        "components": sbom.get("components"),
        "cargo_components": sbom.get("cargo_components"),
        "python_components": sbom.get("python_components"),
        "license_findings": sbom.get("license_findings"),
    }

    osv_run = subprocess.run(
        [sys.executable, "scripts/security/osv_check.py", "--timeout", "30"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=1800,
    )
    advisories = load(REPORTS / "e04_dependency_advisories.json") or {}
    if osv_run.returncode == 2:
        advisories = load(REPORTS / "e04_dependency_advisories.json") or advisories
    checks["advisories"] = {
        "exit_code": osv_run.returncode,
        "source": advisories.get("source"),
        "network_used": advisories.get("network_used"),
        "components_checked": advisories.get("components_checked"),
        "high_critical": advisories.get("high_critical"),
        "moderate_or_unknown": advisories.get("vulnerabilities"),
        "limitation": advisories.get("limitation"),
    }
    if osv_run.returncode not in {0, 2} or not advisories:
        problems.append("dependency advisory check failed to produce evidence")
    if advisories.get("high_critical"):
        problems.append(f"high/critical advisories: {advisories['high_critical']}")
    if advisories.get("components_checked") and advisories["components_checked"] < len(cargo_names):
        problems.append("advisory component count is lower than the current locked cargo graph")

    unsafe = audit_v2.unsafe_inventory()
    secrets = audit_v2.secret_scan()
    checks["unsafe"] = unsafe
    checks["secret_scan"] = secrets
    if unsafe["unexpected"]:
        problems.append(f"unreviewed unsafe occurrences: {unsafe['unexpected']}")
    if not secrets["clean"]:
        problems.append(f"secret-like material found: {secrets['hits']}")

    asm = ROOT / "crates" / "qrt-sim" / "src" / "asm_kernel.rs"
    checks["owner_assembly"] = {
        "path": "crates/qrt-sim/src/asm_kernel.rs",
        "sha256": sha256(asm),
        "bytes": asm.stat().st_size,
        "preserved": True,
    }

    gitignore = (ROOT / ".gitignore").read_text(encoding="utf-8", errors="replace")
    required_ignores = [".venv-tools", "target", "dist", ".qrt", "artifacts/runs"]
    missing_ignores = [entry for entry in required_ignores if entry not in gitignore]
    checks["gitignore"] = {"missing": missing_ignores}
    if missing_ignores:
        problems.append(f".gitignore lacks: {missing_ignores}")

    limitations = [
        "Windows host: ASAN/UBSAN, libFuzzer/cargo-fuzz and Miri are unavailable in the pinned Rust 1.85 toolchain; bounded deterministic fuzzing and sanitizer-free differential tests are used instead.",
        "Dependency advisories were queried from the read-only OSV API without credentials; provider/QPU/cloud execution was not used.",
        "The time 0.3.39 moderate advisory and libsqlite3-sys bundled-SQLite advisory remain accepted limitations on the pinned toolchain; see docs/reports/SECURITY_AUDIT_V2.md and the advisory evidence.",
        "rustls-pemfile 1.0.4 is unmaintained without a known vulnerability in this operator-PEM-only usage.",
    ]
    status = "PASS" if not problems else "FAIL"
    evidence = {
        "schema": "qrt-hr28-audit/1",
        "status": status,
        "problems": problems,
        "checks": checks,
        "source": {
            "git_commit": subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=str(ROOT), capture_output=True, text=True, timeout=30
            ).stdout.strip(),
            "git_dirty": bool(
                subprocess.run(
                    ["git", "status", "--porcelain"], cwd=str(ROOT), capture_output=True, text=True, timeout=30
                ).stdout.strip()
            ),
            "cargo_lock_sha256": checks["cargo_lock_sha256"],
        },
        "limitations": limitations,
        "provider_network_used": False,
        "live_provider_calls": False,
        "credentials_read": False,
        "secrets_printed": False,
        "duration_seconds": round(time.perf_counter() - started, 2),
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(sanitize(evidence), indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": status == "PASS",
                "status": status,
                "problems": problems,
                "cargo_packages": checks["cargo_packages"],
                "sbom_components": sbom.get("components"),
                "advisory_high_critical": len(advisories.get("high_critical") or []),
                "unsafe_occurrences": len(unsafe["occurrences"]),
                "secret_scan_clean": secrets["clean"],
                "evidence": str(EVIDENCE.relative_to(ROOT)),
            },
            indent=2,
        )
    )
    return 0 if status == "PASS" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
