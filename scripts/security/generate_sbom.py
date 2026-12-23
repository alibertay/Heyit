#!/usr/bin/env python3
"""Generate a CycloneDX 1.5 JSON SBOM from the locked Rust and Python inputs.

Rust components come from `cargo metadata --locked`; Python tool components come
from `requirements-tools.lock` pins. The output is written to
`artifacts/reports/sbom.cdx.json` by default and contains no credentials.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import tomllib
import re
import subprocess
import sys
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8-sig"))["workspace"]["package"]["version"]
LOCK = ROOT / "requirements-tools.lock"
PIN = re.compile(r"^([A-Za-z0-9_.-]+)==([A-Za-z0-9_.+-]+)")


def cargo_packages() -> list[dict]:
    completed = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=True,
    )
    metadata = json.loads(completed.stdout)
    packages = []
    for package in metadata["packages"]:
        packages.append(
            {
                "type": "library",
                "name": package["name"],
                "version": package["version"],
                "purl": f"pkg:cargo/{package['name']}@{package['version']}",
                "licenses": (
                    [{"license": {"id": package["license"]}}]
                    if package.get("license")
                    else []
                ),
                "properties": [
                    {"name": "qrt:ecosystem", "value": "cargo"},
                    {"name": "qrt:source", "value": package.get("source") or "workspace"},
                ],
            }
        )
    return packages


def python_packages() -> list[dict]:
    packages = []
    if not LOCK.exists():
        return packages
    for line in LOCK.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        match = PIN.match(line)
        if not match:
            continue
        name, version = match.groups()
        packages.append(
            {
                "type": "library",
                "name": name,
                "version": version,
                "purl": f"pkg:pypi/{name}@{version}",
                "properties": [
                    {"name": "qrt:ecosystem", "value": "pypi"},
                    {"name": "qrt:source", "value": "requirements-tools.lock"},
                ],
            }
        )
    return packages


def expression_disallowed(text: str) -> bool:
    disallowed = ("GPL", "AGPL", "SSPL")
    normalized = text.upper()
    if " OR " in normalized:
        alternatives = normalized.split(" OR ")
        return all(
            any(marker in alternative for marker in disallowed)
            for alternative in alternatives
        )
    return any(marker in normalized for marker in disallowed)


def license_findings(components: list[dict]) -> dict:
    flagged = []
    unknown = 0
    for component in components:
        licenses = component.get("licenses") or []
        if not licenses:
            unknown += 1
            continue
        for entry in licenses:
            text = entry.get("license", {}).get("id", "")
            if expression_disallowed(text):
                flagged.append({"name": component["name"], "license": text})
    return {"unknown_license_metadata": unknown, "disallowed": flagged}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--output",
        default=str(ROOT / "artifacts" / "reports" / "sbom.cdx.json"),
    )
    args = parser.parse_args()
    components = cargo_packages() + python_packages()
    components.sort(key=lambda item: (item["properties"][0]["value"], item["name"], item["version"]))
    document = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": f"urn:uuid:{uuid.uuid4()}",
        "version": 1,
        "metadata": {
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "tools": [{"vendor": "QRT", "name": "scripts/security/generate_sbom.py", "version": "1"}],
            "component": {
                "type": "application",
                "name": "quantum-runtime",
                "version": VERSION,
                "purl": f"pkg:cargo/qrt-cli@{VERSION}",
            },
        },
        "components": components,
    }
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(document, indent=2), encoding="utf-8")
    findings = license_findings(components)
    try:
        output_label = output.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        output_label = output.name
    summary = {
        "output": output_label,
        "components": len(components),
        "cargo_components": sum(
            1 for c in components if c["properties"][0]["value"] == "cargo"
        ),
        "python_components": sum(
            1 for c in components if c["properties"][0]["value"] == "pypi"
        ),
        "sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
        "license_findings": findings,
    }
    evidence = ROOT / "artifacts" / "reports" / "e04_sbom.json"
    evidence.write_text(json.dumps({"ok": not findings["disallowed"], **summary}, indent=2), encoding="utf-8")
    print(json.dumps({"ok": not findings["disallowed"], **summary}, indent=2))
    return 0 if not findings["disallowed"] else 1


if __name__ == "__main__":
    sys.exit(main())
