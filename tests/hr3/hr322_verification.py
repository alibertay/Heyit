#!/usr/bin/env python3
"""HR322 fresh fault, dependency, security and clean-room verification.

Executes inherited real-process security/TLS/fuzz/advisory/SBOM/unsafe suites,
the clean-room release CLI + wheel install with all seven public modes, actual
local GPU/Aer/CUDA-Q targets, offline provider interception and documentation
truth checks. Historical HR2 artifacts are restored after the run; fresh copies
are kept under hr322_* names so HR2 history is not rewritten.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def source_identity() -> tuple[str | None, str | None]:
    import importlib.util

    spec = importlib.util.spec_from_file_location("qrt_harness_hr322", ROOT / "harness" / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    tree = module.source_tree_fingerprint()
    current = module.current_source_fingerprint()
    return tree.get("sha256"), current.get("fingerprint")


REPORTS = ROOT / "artifacts" / "reports"
OUT = REPORTS / "hr322_verification.json"
PRESERVE = [
    "hr2_security.json",
    "hr2_clean_room.json",
    "hr2_docs_truth.json",
    "hr2_public_surfaces.json",
    "hr2_sr53_surfaces.json",
    "e03_docs_check.json",
    "providers_offline_tests.json",
    "providers_egress_trap.json",
    "providers_runtime_egress_trap.json",
    "providers_capability_matrix.json",
    "providers_runtime_tests.json",
    "providers_sdk.json",
    "e04_dependency_advisories.json",
    "e04_fuzz.json",
    "e04_sbom.json",
    "e04_security_audit.json",
    "sbom.cdx.json",
    "gpu_parity.json",
    "gpu_probe.json",
    "gpu_benchmark.json",
    "distributed_tls_topology.json",
    "hr28_audit.json",
    "hr28_boundaries.json",
    "hr28_public_scan.json",
    "hr18_cudaq.json",
]


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_file(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sanitize_text(text: str) -> str:
    for old, new in (
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ):
        text = text.replace(old, new)
    text = re.sub(r"[A-Za-z]:\\Users\\[^\\\r\n\"']+", "<home>", text)
    text = re.sub(r"/home/[^/\s\"']+", "<home>", text)
    return text


def sanitize(value):
    if isinstance(value, str):
        return sanitize_text(value)
    if isinstance(value, list):
        return [sanitize(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize(item) for key, item in value.items()}
    return value


def run(name: str, argv: list[str], timeout: int) -> dict:
    started = time.perf_counter()
    environment = os.environ.copy()
    environment.setdefault(
        "QRT_TOOLS_PYTHON",
        str(ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")),
    )
    try:
        completed = subprocess.run(
            [str(part) for part in argv],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            env=environment,
        )
        return {
            "name": name,
            "command": sanitize_text(" ".join(str(part) for part in argv)),
            "exit_code": completed.returncode,
            "ok": completed.returncode == 0,
            "timed_out": False,
            "seconds": round(time.perf_counter() - started, 3),
            "stdout_tail": sanitize_text(completed.stdout[-5000:]),
            "stderr_tail": sanitize_text(completed.stderr[-4000:]),
        }
    except subprocess.TimeoutExpired:
        return {
            "name": name,
            "command": sanitize_text(" ".join(str(part) for part in argv)),
            "exit_code": None,
            "ok": False,
            "timed_out": True,
            "seconds": round(time.perf_counter() - started, 3),
        }


def load(path: Path) -> dict:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:  # noqa: BLE001
        return {}


def main() -> int:
    REPORTS.mkdir(parents=True, exist_ok=True)
    backups: dict[str, bytes] = {}
    for name in PRESERVE:
        path = REPORTS / name
        if path.is_file():
            backups[name] = path.read_bytes()
    try:
        commands = [
            run("security-fault-tls-fuzz-advisory", [sys.executable, "tests/hr2/hr2_security.py"], 2400),
            run("clean-room-release-wheel", [sys.executable, "tests/hr2/hr2_clean_room.py"], 2400),
            run("docs-truth", [sys.executable, "tests/hr2/hr2_docs_truth.py"], 600),
            run("docs-command-checks", [sys.executable, "tests/docs/check_docs.py"], 900),
            run(
                "cudaq-wsl-qpp-cpu-nvidia",
                [str(ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")), "tests/advanced/cudaq_wsl_tests.py"],
                900,
            ),
            run("sdk-api", [sys.executable, "tests/sdk/test_sdk.py"], 600),
            run("provider-lifecycle", ["cargo", "test", "-p", "qrt-engine", "--test", "provider_lifecycle"], 900),
            run(
                "provider-runtime-egress-trap",
                [
                    str(ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")),
                    "tests/providers/provider_runtime_egress_trap.py",
                ],
                600,
            ),
        ]

        fresh = {}
        for source, target in (
            ("hr2_security.json", "hr322_security.json"),
            ("hr2_clean_room.json", "hr322_clean_room.json"),
            ("hr2_docs_truth.json", "hr322_docs_truth.json"),
            ("e03_docs_check.json", "hr322_docs_check.json"),
            ("hr18_cudaq.json", "hr322_cudaq.json"),
            ("providers_runtime_egress_trap.json", "hr322_provider_runtime_egress_trap.json"),
        ):
            source_path = REPORTS / source
            if source_path.is_file():
                data = source_path.read_bytes()
                (REPORTS / target).write_bytes(data)
                fresh[target] = sanitize(load(source_path))

        security = fresh.get("hr322_security.json", {})
        clean_room = fresh.get("hr322_clean_room.json", {})
        docs = fresh.get("hr322_docs_truth.json", {})
        docs_check = fresh.get("hr322_docs_check.json", {})
        cudaq = fresh.get("hr322_cudaq.json", {})
        runtime_egress = fresh.get("hr322_provider_runtime_egress_trap.json", {})

        problems = []
        if not all(command["ok"] for command in commands):
            problems.extend(command["name"] for command in commands if not command["ok"])
        if security.get("status") != "PASS":
            problems.append("security suite did not pass")
        if (security.get("advisories") or {}).get("high_critical"):
            problems.append("high/critical dependency advisory present")
        if (security.get("egress") or {}).get("blocked_network_attempts"):
            problems.append("provider egress trap recorded a network attempt")
        if (security.get("egress") or {}).get("live_calls_made"):
            problems.append("provider egress trap recorded a live call")
        if not (security.get("egress") or {}).get("ok"):
            problems.append("egress trap status is not ok")
        if runtime_egress and runtime_egress.get("live_calls_made"):
            problems.append("provider runtime egress trap recorded a live call")
        if clean_room.get("status") != "PASS":
            problems.append("clean-room build/install did not pass")
        if (clean_room.get("gpu") or {}).get("ok") is not True:
            problems.append("clean-room real GPU execution did not pass")
        if (clean_room.get("aer") or {}).get("ok") is not True:
            problems.append("clean-room real Aer execution did not pass")
        if cudaq.get("ok") is not True:
            problems.append("CUDA-Q qpp-cpu/nvidia actual execution did not pass")
        if docs.get("status") != "PASS":
            problems.append("HR2 docs truth check did not pass")
        if docs_check.get("ok") is not True:
            problems.append("documentation command check did not pass")

        sdk_modes = None
        for check in clean_room.get("checks") or []:
            if check.get("name") == "sdk-all-seven-modes" and check.get("ok"):
                try:
                    sdk_modes = json.loads((check.get("stdout_tail") or "").splitlines()[-1])
                except Exception:  # noqa: BLE001
                    sdk_modes = None
        if not sdk_modes or len(sdk_modes) != 7:
            problems.append("clean-room SDK did not complete all seven modes")

        scan_targets = [
            REPORTS / "hr322_security.json",
            REPORTS / "hr322_clean_room.json",
            REPORTS / "hr322_docs_truth.json",
            REPORTS / "hr322_docs_check.json",
            REPORTS / "hr322_cudaq.json",
            REPORTS / "hr322_provider_runtime_egress_trap.json",
            REPORTS / "hr322_verification.json",
        ]
        privacy_hits = []
        for path in scan_targets:
            if not path.is_file():
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
            for pattern in (r"[A-Za-z]:\\Users\\", r"/home/[A-Za-z0-9._-]+/", r"/Users/[A-Za-z0-9._-]+/"):
                if re.search(pattern, text):
                    privacy_hits.append(path.name)
                    break
        if privacy_hits:
            problems.append(f"curated HR322 artifacts contain personal paths: {sorted(set(privacy_hits))}")

        limitations = list(security.get("limitations") or []) + list(clean_room.get("limitations") or [])
        limitations.append("TLS evidence is loopback multi-process, not a physical multi-host/WAN deployment")
        limitations.append("Provider paths remain intercepted offline; no live credential or QPU call was made")
        limitations.append("No claims are made about Windows/Linux distribution or public release")

        source_tree, source_fingerprint = source_identity()
        report = {
            "schema": "qrt-hr322-verification/1",
            "ok": not problems,
            "generated_utc": utc_now(),
            "source_tree_sha256": source_tree,
            "source_fingerprint": source_fingerprint,
            "commands": commands,
            "security": {
                "status": security.get("status"),
                "problems": security.get("problems"),
                "advisories": security.get("advisories"),
                "unsafe_inventory": security.get("unsafe_inventory"),
                "sbom": security.get("sbom"),
                "tls_result_count": security.get("tls_result_count"),
                "fuzz_status": security.get("fuzz_status"),
                "egress": security.get("egress"),
                "artifact_sha256": sha256_file(REPORTS / "hr322_security.json"),
            },
            "clean_room": {
                "status": clean_room.get("status"),
                "problems": clean_room.get("problems"),
                "artifacts": clean_room.get("artifacts"),
                "gpu": clean_room.get("gpu"),
                "aer": clean_room.get("aer"),
                "cudaq": {
                    "test_ok": cudaq.get("ok"),
                    "checks": cudaq.get("checks"),
                    "metrics": cudaq.get("metrics"),
                    "clean_room_status": (clean_room.get("cudaq") or {}).get("status"),
                },
                "all_seven_modes": sdk_modes,
                "artifact_sha256": sha256_file(REPORTS / "hr322_clean_room.json"),
            },
            "docs": {
                "docs_truth_ok": docs.get("ok"),
                "docs_check_ok": docs_check.get("ok"),
                "truth_artifact_sha256": sha256_file(REPORTS / "hr322_docs_truth.json"),
                "check_artifact_sha256": sha256_file(REPORTS / "hr322_docs_check.json"),
            },
            "provider_runtime_egress_trap": runtime_egress,
            "privacy_scan": {"ok": not privacy_hits, "hits": sorted(set(privacy_hits))},
            "unsafe_or_abi_unresolved": (security.get("unsafe_inventory") or {}).get("unexpected"),
            "problems": problems,
            "limitations": sanitize(limitations),
        }
        OUT.write_text(json.dumps(sanitize(report), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    finally:
        for name, data in backups.items():
            (REPORTS / name).write_bytes(data)
    print(json.dumps(sanitize({"ok": not problems, "artifact": str(OUT.relative_to(ROOT)), "problems": problems}), indent=2))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
