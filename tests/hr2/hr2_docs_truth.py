#!/usr/bin/env python3
"""HR238 documentation/feature truth checks.

Verifies the owner README poem is still first, relative links resolve, the
seven-mode names appear in the command/matrix truth documents, stale
pre-HR2 statements are gone, and newly curated HR2 JSON contains no owner
absolute paths or obvious secrets.
"""
from __future__ import annotations

import json
import re
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "artifacts" / "reports" / "hr2_docs_truth.json"
POEM = [
    "Didim zancir turar, didi boynumda.",
    "Didim \u00f6l\u00fcm bardur, didi yolumda.",
    "Didim bilaz\u00fck\u00e7u? Didi qolumda.",
    "Didim qorqarmusan? U didi yaq-yaq.",
]
MODES = [
    "single",
    "split",
    "noise_aware_split",
    "redundant_validation",
    "adaptive",
    "hybrid",
    "failover",
]
LINK = re.compile(r"\[[^\]]+\]\(([^)]+)\)")
SECRET_PATTERNS = [
    re.compile(r"AKIA[0-9A-Z]{16}"),
    re.compile(r"SEKRET-[A-Z0-9-]+"),
    re.compile(r"(?i)(api[_-]?token|secret[_-]?key)\s*[:=]\s*[A-Za-z0-9/+_-]{16,}"),
]


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def check_poem() -> list[str]:
    problems = []
    lines = (ROOT / "README.md").read_text(encoding="utf-8").splitlines()
    head = [line.strip().lstrip("\ufeff") for line in lines[:4]]
    if head != POEM:
        problems.append(f"README poem changed or reordered: {head!r}")
    return problems


def check_links() -> tuple[list[str], list[dict]]:
    problems = []
    checked = []
    files = [ROOT / "README.md"] + sorted((ROOT / "docs").rglob("*.md"))
    for path in files:
        text = path.read_text(encoding="utf-8")
        for target in LINK.findall(text):
            target = target.strip()
            if not target or target.startswith(("#", "http://", "https://", "mailto:")):
                continue
            target = target.split("#", 1)[0].strip()
            if not target:
                continue
            if "<" in target or ">" in target:
                continue
            resolved = (path.parent / target).resolve()
            checked.append({"file": path.relative_to(ROOT).as_posix(), "target": target, "exists": resolved.exists()})
            if not resolved.exists():
                problems.append(f"{path.relative_to(ROOT).as_posix()}: broken link {target}")
    return problems, checked


def check_truth() -> list[str]:
    problems = []
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    commands = (ROOT / "docs" / "COMMANDS.md").read_text(encoding="utf-8")
    matrix = (ROOT / "docs" / "FEATURE_MATRIX.md").read_text(encoding="utf-8")
    stale = [
        "The inherited SR roadmap file is absent from this checkout",
        "SR gates are reported as unverified, not passed",
        "Split runs require `--split-shots",
        "The other allocation labels are accepted by the typed schema but are not",
    ]
    for phrase in stale:
        for name, text in (("README.md", readme), ("docs/COMMANDS.md", commands), ("docs/FEATURE_MATRIX.md", matrix)):
            if phrase in text:
                problems.append(f"{name}: stale pre-HR2 phrase remains: {phrase!r}")
    for name, text in (("README.md", readme), ("docs/COMMANDS.md", commands), ("docs/FEATURE_MATRIX.md", matrix)):
        missing = [mode for mode in MODES if mode not in text]
        if missing:
            problems.append(f"{name}: missing allocation names {missing}")
    if "noise_aware_split" not in commands or "automatic" not in commands.lower():
        problems.append("docs/COMMANDS.md lacks the automatic/heterogeneous seven-mode truth")
    if "HR2_CERTIFICATION.md" not in readme:
        problems.append("README does not reference the HR2 certification report")
    return problems


def check_evidence_sanitized() -> list[str]:
    problems = []
    absolute = re.compile(r"[A-Za-z]:\\\\Users\\\\[^\\\\\s\"']+|[A-Za-z]:\\Users\\[^\\\s\"']+|/home/[^/\s\"']+")
    for path in sorted((ROOT / "artifacts" / "reports").glob("hr2_*.json")):
        text = path.read_text(encoding="utf-8", errors="replace")
        relative = path.relative_to(ROOT).as_posix()
        for match in absolute.findall(text):
            problems.append(f"{relative}: owner absolute path leaked: {match[:80]}")
        for pattern in SECRET_PATTERNS:
            if pattern.search(text):
                problems.append(f"{relative}: possible secret pattern {pattern.pattern}")
    return problems


def main() -> int:
    problems = []
    problems.extend(check_poem())
    link_problems, links = check_links()
    problems.extend(link_problems)
    problems.extend(check_truth())
    problems.extend(check_evidence_sanitized())
    report = {
        "schema": "qrt-hr2-docs-truth/1",
        "generated_utc": utc_now(),
        "status": "PASS" if not problems else "FAIL",
        "problems": problems,
        "poem_first": not check_poem(),
        "links_checked": len(links),
        "modes_checked": MODES,
        "stale_phrases_checked": 4,
        "curated_evidence_glob": "artifacts/reports/hr2_*.json",
        "limitations": [
            "Link checking is file-existence only; it does not validate external URLs.",
            "Command truth is exercised separately by tests/docs/check_docs.py.",
            "The evidence scan targets curated HR2 JSON, not private raw logs under artifacts/runs.",
        ],
    }
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": not problems, "report": str(REPORT.relative_to(ROOT)), "problems": problems[:20]}, indent=2))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
