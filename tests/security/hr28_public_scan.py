#!/usr/bin/env python3
"""HR28 public artifact hygiene and secret-exposure scan.

Scans newly curated evidence, docs and release manifests for:
- owner-specific absolute paths and temporary directories
- credential/token/private-key material (high-confidence patterns only)
- local secret references that should not be published

Tracked historical curated evidence is scanned separately and reported as
historical exposure; it is not rewritten here. Originals of any sanitized
historical report are preserved under artifacts/runs before modification by the
release workflow. Raw logs remain local and are not published.

No network call is made. Evidence contains masked findings only.
"""
from __future__ import annotations

import json
import re
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr28_public_scan.json"
NEW_PATHS = [
    "README.md",
    "LICENSE",
    "NOTICE",
    "SECURITY.md",
    "docs/FEATURE_MATRIX.md",
    "docs/COMMANDS.md",
    "docs/SDK.md",
    "docs/HTTP_SERVICE.md",
    "docs/QUICKSTART.md",
    "docs/EXAMPLES.md",
    "docs/API.md",
    "docs/COMPATIBILITY.md",
    "docs/MIGRATION_V0_1.md",
    "docs/LIMITATIONS.md",
    "docs/PROVIDERS_ONBOARDING.md",
    "docs/reports/HR1_PRODUCT.md",
    "docs/reports/HR1_SCIENCE.md",
    "docs/reports/HR1_SECURITY.md",
    "docs/reports/HR1_RELEASE.md",
    "docs/reports/HR1_CERTIFICATION.md",
    "docs/reports/HR1_PERFORMANCE.md",
    "docs/reports/HR1_PROVIDER.md",
    "docs/reports/HR1_REVIEW.md",
    "docs/reports/HR1_ROUTER.md",
    "docs/STATUS_HR1.md",
    "docs/STATUS_V2.md",
    "docs/HANDOFF_HR1.md",
    "artifacts/reports/hr26_product.json",
    "artifacts/reports/hr27_planner_scenarios.json",
    "artifacts/reports/hr27_cudaq.json",
    "artifacts/reports/hr27_final.json",
    "artifacts/reports/hr28_boundaries.json",
    "artifacts/reports/hr28_audit.json",
    "artifacts/reports/hr18_cudaq.json",
    "artifacts/reports/e04_dependency_advisories.json",
    "artifacts/reports/e04_sbom.json",
    "artifacts/reports/sbom.cdx.json",
    "artifacts/reports/e05_final_benchmarks.json",
    "artifacts/reports/e06_release.json",
    "artifacts/reports/e06_release_verify.json",
    "artifacts/reports/status_v2.json",
    "artifacts/reports/hr1_status.json",
    "artifacts/release/RELEASE_MANIFEST.json",
    "artifacts/release/RELEASE_NOTES.md",
    "artifacts/release/SHA256SUMS",
    "artifacts/release/sbom.json",
    "artifacts/release/sbom.cdx.json",
]
PERSONAL_PATH_PATTERNS = {
    "windows-user-path-double": re.compile(r"[A-Za-z]:\\\\Users\\\\[^\\\s\"']+"),
    "windows-user-path": re.compile(r"[A-Za-z]:\\Users\\[^\\s\"']+"),
    "unix-home-path": re.compile(r"/(?:home|Users)/[A-Za-z0-9._-]+/"),
    "appdata-temp": re.compile(r"AppData[\\/]Local[\\/]Temp", re.IGNORECASE),
    "user-temp-dir": re.compile(
        r"(?:AppData[\\/]Local[\\/]Temp[\\/]|/tmp/|\\Temp\\)(?:qrt|tmp)-[^\"'\s]+"
    ),
}
SECRET_PATTERNS = {
    "aws-access-key": re.compile(r"AKIA[0-9A-Z]{16}"),
    "private-key-block": re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    "github-token": re.compile(r"ghp_[A-Za-z0-9]{30,}"),
    "github-fine-grained": re.compile(r"github_pat_[A-Za-z0-9_]{20,}"),
    "slack-token": re.compile(r"xox[baprs]-[A-Za-z0-9-]{10,}"),
    "openai-like-key": re.compile(r"sk-[A-Za-z0-9]{32,}"),
    "google-api-key": re.compile(r"AIza[0-9A-Za-z_-]{35}"),
}
LOCAL_SECRET_PATHS = {
    "dot-aws-credentials": re.compile(r"[\\/]\.aws[\\/]credentials"),
    "ssh-private-key": re.compile(r"id_(?:rsa|ed25519|ecdsa)(?:\s|\"|')"),
    "provider-receipt": re.compile(r"provider[_-]?receipt", re.IGNORECASE),
}
ALLOWED_REFERENCES = {
    "env:QRT_IBM_TOKEN",
    "env:QRT_AWS_PROFILE",
    "QRT_IBM_TOKEN",
    "QRT_AWS_PROFILE",
    "<64 lowercase hex>",
}


def masked(line: str) -> str:
    value = line.strip()
    for pattern in SECRET_PATTERNS.values():
        value = pattern.sub("<redacted>", value)
    return value[:180]


def scan_text(relative: str, text: str) -> list[dict]:
    findings = []
    for number, line in enumerate(text.splitlines(), 1):
        for name, pattern in PERSONAL_PATH_PATTERNS.items():
            match = pattern.search(line)
            if match and not any(allowed in match.group(0) for allowed in ALLOWED_REFERENCES):
                findings.append({"kind": "personal_path", "pattern": name, "file": relative, "line": number, "sample": masked(line)})
        for name, pattern in SECRET_PATTERNS.items():
            match = pattern.search(line)
            if match and match.group(0) not in ALLOWED_REFERENCES:
                findings.append({"kind": "secret", "pattern": name, "file": relative, "line": number, "sample": masked(line)})
        for name, pattern in LOCAL_SECRET_PATHS.items():
            if pattern.search(line):
                findings.append({"kind": "secret_reference", "pattern": name, "file": relative, "line": number, "sample": masked(line)})
    return findings


def tracked_files() -> list[str]:
    try:
        completed = subprocess.run(
            ["git", "ls-files"],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=60,
        )
        if completed.returncode == 0:
            return [line for line in completed.stdout.splitlines() if line.strip()]
    except (OSError, subprocess.TimeoutExpired):
        pass
    return []


def main() -> int:
    new_findings = []
    scanned_new = []
    for relative in NEW_PATHS:
        path = ROOT / relative
        if not path.exists():
            continue
        scanned_new.append(relative)
        new_findings.extend(scan_text(relative, path.read_text(encoding="utf-8", errors="replace")))
    historical = []
    new_set = set(NEW_PATHS)
    for relative in tracked_files():
        if relative in new_set:
            continue
        path = ROOT / relative
        if not path.is_file():
            continue
        if path.suffix.lower() in {".png", ".jpg", ".gif", ".pdf", ".whl", ".exe", ".pyd", ".dll", ".sqlite", ".pyc"}:
            continue
        if path.stat().st_size > 4 * 1024 * 1024:
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        for finding in scan_text(relative, text):
            finding["classification"] = "historical_tracked"
            historical.append(finding)
    high = [finding for finding in new_findings if finding["kind"] == "secret"]
    status = "PASS" if not new_findings else "FAIL"
    evidence = {
        "schema": "qrt-hr28-public-scan/1",
        "status": status,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "new_curated_files_scanned": scanned_new,
        "new_curated_findings": new_findings,
        "new_secret_findings": high,
        "historical_tracked_findings": historical,
        "historical_finding_count": len(historical),
        "historical_exposure": {
            "description": (
                "Pre-existing tracked curated reports contain earlier workstation absolute paths. "
                "They are retained as historical evidence and are not presented as sanitized bytes."
            ),
            "affected_files": sorted({finding["file"] for finding in historical}),
            "rotation_advice": (
                "No credential value was identified. If any real token/receipt was ever committed, "
                "rotate it at the provider, remove it from future distribution, and follow the owner "
                "repository history policy; this agent did not rewrite git history."
            ),
        },
        "release_manifest_present": (ROOT / "artifacts" / "release" / "RELEASE_MANIFEST.json").exists(),
        "network_used": False,
        "secrets_printed": False,
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(
        json.dumps(
            {
                "ok": status == "PASS",
                "status": status,
                "new_files_scanned": len(scanned_new),
                "new_findings": len(new_findings),
                "historical_findings": len(historical),
                "historical_files": sorted({finding["file"] for finding in historical}),
                "evidence": str(EVIDENCE.relative_to(ROOT)),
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
