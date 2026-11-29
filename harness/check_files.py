#!/usr/bin/env python3
"""Validate mandatory documentation and artifacts for harness checks.

This intentionally checks existence and minimum content rather than executing
markdown. Missing items fail closed; the GPU probe is marked externally blocked.
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

REQUIREMENTS: dict[str, list[str]] = {
    "H01": [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".gitignore",
        "docs/ROADMAP.md",
        "README.md",
    ],
    "H03": [
        "docs/ARCHITECTURE.md",
        "docs/COMPATIBILITY.md",
        "docs/SECURITY_MODEL.md",
        "docs/spec/SEMANTICS.md",
        "docs/spec/RESULTS.md",
        "docs/spec/POLICY.md",
        "docs/adr/README.md",
        "docs/adr/0001-crate-layout.md",
        "docs/adr/0002-sync-threads.md",
        "docs/adr/0003-assembly-kernel.md",
        "LICENSE",
        "SECURITY.md",
        "CONTRIBUTING.md",
        "CODE_OF_CONDUCT.md",
    ],
    "H04": [
        ".github/workflows/ci.yml",
        "docs/DEPENDENCIES.md",
        "docs/BUILD.md",
        "harness/config.json",
    ],
    "S04": [
        "tests/oracle/oracle.py",
        "tests/oracle/README.md",
    ],
    "P05": [
        "docs/reports/PLANNER_EVALUATION.md",
        "artifacts/benchmarks/planner_evaluation.json",
    ],
    "A05": [
        "docs/reports/ADAPTIVE_SAMPLING.md",
        "artifacts/benchmarks/adaptive_comparison.json",
    ],
    "G01": [
        "docs/reports/GPU.md",
    ],
    "G02": [
        "docs/reports/GPU.md",
        "docs/adr/0004-gpu-bridge.md",
    ],
    "Q01": [
        "docs/spec/PROVIDER_BRIDGE.md",
        "tests/fixtures/provider_contract.json",
    ],
    "Q07": [
        "docs/reports/NOISE_PROXY.md",
    ],
    "D05": [
        "docs/EXAMPLES.md",
        "examples/bell.qasm",
        "examples/ghz.qasm",
        "examples/bell_preparation.qasm",
        "examples/rotation.qasm",
        "examples/vqe.py",
    ],
    "D06": [
        "docs/reports/QIR_FEASIBILITY.md",
    ],
    "T03": [
        "docs/reports/BASELINE.md",
        "artifacts/benchmarks/raw/quick.json",
    ],
    "T04": [
        "docs/reports/RESEARCH_FINDINGS.md",
    ],
    "T06": [
        "docs/reports/CERTIFICATION.md",
        "artifacts/reports/certification.json",
        "docs/HANDOFF.md",
        "artifacts/reports/status.json",
    ],
    "B01": [
        "docs/spec/BACKEND_CONTRACT.md",
    ],
}

MIN_BYTES = {
    "docs/ARCHITECTURE.md": 800,
    "docs/spec/SEMANTICS.md": 800,
    "docs/SECURITY_MODEL.md": 500,
    "docs/reports/CERTIFICATION.md": 800,
}


def fail(message: str) -> int:
    print(json.dumps({"ok": False, "error": message}, indent=2))
    return 1


def probe_gpu() -> int:
    import os

    cuda_path = os.environ.get("CUDA_PATH")
    present = bool(cuda_path)
    if not present and sys.platform.startswith("windows"):
        present = Path(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "nvcuda.dll").exists()
    detail = (
        "CUDA presence was detected, but no cuStateVec adapter is built or verified; GPU verification remains BLOCKED_EXTERNAL."
        if present
        else "No CUDA/cuQuantum SDK or driver detected; GPU verification is BLOCKED_EXTERNAL."
    )
    print(json.dumps({"ok": False, "blocked": True, "detail": detail}, indent=2))
    return 77


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        return fail("usage: check_files.py TASK_OR_PROBE")
    target = argv[1]
    if target == "probe-gpu":
        return probe_gpu()
    requirements = REQUIREMENTS.get(target)
    if requirements is None:
        return fail(f"no documentation requirements registered for {target}")
    missing = []
    too_small = []
    for relative in requirements:
        path = ROOT / relative
        if not path.exists():
            missing.append(relative)
            continue
        minimum = MIN_BYTES.get(relative, 1)
        if path.stat().st_size < minimum:
            too_small.append(f"{relative} ({path.stat().st_size} < {minimum} bytes)")
    if missing or too_small:
        return fail(self_describe := "; ".join(
            (["missing: " + ", ".join(missing)] if missing else [])
            + (["too small: " + ", ".join(too_small)] if too_small else [])
        )) or 1
    print(json.dumps({"ok": True, "task": target, "checked": len(requirements)}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
