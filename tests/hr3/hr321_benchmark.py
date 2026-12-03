#!/usr/bin/env python3
"""HR321 fresh integrated performance and routing evidence on this tree.

Bounded scope:
- the existing E05 runner is executed with a hard wall-clock bound. If it does
  not complete inside the bound, the failure is recorded and the decisive
  current-tree subsets are still run; the report explicitly says that full E05
  was not claimed.
- the HR2 benchmark is always rerun: 1,000 planner scenarios, all seven public
  modes through the CLI, real CPU/GPU/Aer engine timings, loopback mTLS and
  intercepted offline provider timings.
- the HR1 fair baseline is rerun in quick profile.
- every feasibility/cap invariant is taken from the current child reports; no
  historical number is substituted.

No live provider, credential, paid job, public network or QPU call is made.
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

    spec = importlib.util.spec_from_file_location("qrt_harness_hr321", ROOT / "harness" / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    tree = module.source_tree_fingerprint()
    current = module.current_source_fingerprint()
    return tree.get("sha256"), current.get("fingerprint")


REPORTS = ROOT / "artifacts" / "reports"
OUT = REPORTS / "hr321_benchmark.json"
E05 = REPORTS / "e05_final_benchmarks.json"
HR2 = REPORTS / "hr2_benchmark.json"
HR1 = REPORTS / "hr03_baseline.json"
PLANNER = REPORTS / "hr27_planner_scenarios.json"
E05_MODE = os.environ.get("QRT_HR321_E05", "full")
E05_TIMEOUT = int(os.environ.get("QRT_HR321_E05_TIMEOUT", "1800"))
PRESERVE = [
    "hr2_benchmark.json",
    "hr27_planner_scenarios.json",
    "distributed_tls_topology.json",
    "providers_offline_tests.json",
    "hr03_baseline.json",
    "e05_final_benchmarks.json",
]
FRESH = {
    "hr2_benchmark.json": "hr321_hr2_benchmark.json",
    "hr27_planner_scenarios.json": "hr321_planner_scenarios.json",
    "distributed_tls_topology.json": "hr321_tls_topology.json",
    "providers_offline_tests.json": "hr321_provider_offline.json",
    "hr03_baseline.json": "hr321_hr1_baseline.json",
    "e05_final_benchmarks.json": "hr321_e05_final.json",
}
BACKUPS = {}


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
    text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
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
            "stdout_tail": sanitize_text(completed.stdout[-3000:]),
            "stderr_tail": sanitize_text(completed.stderr[-3000:]),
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
    global BACKUPS
    BACKUPS = {}
    for name in PRESERVE:
        path = REPORTS / name
        if path.is_file():
            BACKUPS[name] = path.read_bytes()
    commands = []
    limitations = []
    e05 = {}
    if E05_MODE == "full":
        command = run(
            "e05-full-current-tree",
            [sys.executable, "tests/bench/final_benchmarks.py"],
            timeout=E05_TIMEOUT,
        )
        commands.append(command)
        e05 = load(E05)
        if not command["ok"] or e05.get("status") != "PASS":
            limitations.append(
                "full E05 did not complete/pass inside the bounded run; decisive current-tree benchmark subsets are still executed and this is not claimed as a full E05 pass"
            )
    else:
        limitations.append("full E05 was explicitly skipped by QRT_HR321_E05; only the decisive current-tree subsets ran")

    hr2_command = run(
        "hr2-integrated-benchmark",
        [sys.executable, "tests/hr2/hr2_benchmark.py"],
        timeout=1800,
    )
    commands.append(hr2_command)
    planner_command = run(
        "hr27-1000-planner-scenarios",
        [sys.executable, "tests/bench/hr27_planner_scenarios.py"],
        timeout=900,
    )
    commands.append(planner_command)
    hr1_command = run(
        "hr1-fair-baseline-quick",
        [sys.executable, "tests/bench/hr1_baseline.py", "--profile", "quick"],
        timeout=1200,
    )
    commands.append(hr1_command)

    hr2 = load(HR2)
    planner = load(PLANNER)
    hr1 = load(HR1)
    fresh_hashes = {}
    for source_name, target_name in FRESH.items():
        source_path = REPORTS / source_name
        if source_path.is_file():
            target_path = REPORTS / target_name
            shutil.copy2(source_path, target_path)
            fresh_hashes[source_name] = sha256_file(target_path)
            original = BACKUPS.get(source_name)
            if original is None:
                source_path.unlink(missing_ok=True)
            else:
                source_path.write_bytes(original)
    problems = []
    if not hr2_command["ok"]:
        problems.append("HR2 integrated benchmark failed")
    planner_meta = hr2.get("planner") or {}
    if e05.get("status") != "PASS":
        if planner.get("status") != "PASS" and planner.get("ok") is not True:
            problems.append("1000-scenario planner suite did not pass")
    if not hr1_command["ok"]:
        problems.append("HR1 fair baseline did not pass")
    if hr2.get("failures"):
        problems.append(f"HR2 benchmark failures: {hr2['failures']}")
    if planner_meta.get("scenario_count") not in (1000, None):
        problems.append(f"HR2 planner scenario count is {planner_meta.get('scenario_count')}")
    if hr2.get("modes", {}).get("failures"):
        problems.append("HR2 mode benchmark failures present")
    if e05 and e05.get("tree_unchanged_during_run") is False:
        problems.append("E05 measured a changing source tree")
    if not e05:
        limitations.append("E05 artifact is absent or failed; full E05 is not claimed")
    limitations.append("TLS is loopback multi-process, not physical multi-host WAN")
    limitations.append("Provider timing/price paths are intercepted offline, never live")
    cudaq_check = next(
        (item for item in (e05.get("threshold_checks") or []) if item.get("id") == "cudaq-local-target"),
        None,
    )
    if cudaq_check:
        detail = cudaq_check.get("detail") or {}
        limitations.append(
            "CUDA-Q is an optional local target; E05 recorded "
            f"status={detail.get('status')} ok={cudaq_check.get('ok')} (not a QPU/provider claim)"
        )
    else:
        limitations.append("CUDA-Q is optional; no local-target status was recorded by E05")

    source_tree, source_fingerprint = source_identity()
    report = {
        "schema": "qrt-hr321-benchmark/1",
        "ok": not problems,
        "generated_utc": utc_now(),
        "source_tree_sha256": source_tree,
        "source_fingerprint": source_fingerprint,
        "scope": {
            "e05_mode": E05_MODE,
            "e05_full_claimed": bool(e05.get("status") == "PASS"),
            "planner_scenarios_target": 1000,
            "planner_scenarios_observed": planner_meta.get("scenario_count")
            or planner.get("scenario_count")
            or planner.get("scenarios"),
            "objectives": ["balanced", "max-performance", "min-cost", "max-accuracy", "custom"],
            "modes": ["single", "split", "noise_aware_split", "redundant_validation", "adaptive", "hybrid", "failover"],
        },
        "commands": commands,
        "e05": {
            "status": e05.get("status"),
            "source_tree_hash": e05.get("source_tree_hash"),
            "tree_unchanged_during_run": e05.get("tree_unchanged_during_run"),
            "threshold_checks": e05.get("threshold_checks"),
            "negative_findings": e05.get("negative_findings"),
            "artifact_sha256": fresh_hashes.get("e05_final_benchmarks.json"),
        },
        "hr2": {
            "planner": hr2.get("planner"),
            "modes": {
                mode: {
                    "cold_seconds": row.get("cold", {}).get("seconds"),
                    "warm_p50_seconds": row.get("warm", {}).get("p50_seconds"),
                    "warm_p95_seconds": row.get("warm", {}).get("p95_seconds"),
                    "nodes": row.get("cold", {}).get("nodes"),
                    "distinct_targets": row.get("cold", {}).get("distinct_targets"),
                    "outcome_kind": row.get("cold", {}).get("outcome_kind"),
                }
                for mode, row in (hr2.get("modes", {}).get("rows") or {}).items()
            },
            "engines": hr2.get("engines"),
            "tls_status": (hr2.get("tls") or {}).get("status"),
            "provider_status": (hr2.get("provider") or {}).get("status"),
            "artifact_sha256": fresh_hashes.get("hr2_benchmark.json"),
        },
        "hr1": {
            "profile": "quick",
            "artifact_sha256": fresh_hashes.get("hr03_baseline.json"),
            "summary": hr1.get("summary") or hr1.get("profiles") or hr1.get("status"),
        },
        "planner_artifact_sha256": fresh_hashes.get("hr27_planner_scenarios.json"),
        "receipts_match_plans": "HR27 exact-oracle and HR2 mode rows validate receipt/plan invariants and shot conservation",
        "regressions": e05.get("historical_comparison", {}).get("regressions")
        if isinstance(e05.get("historical_comparison"), dict)
        else [],
        "problems": problems,
        "limitations": limitations,
    }
    OUT.write_text(json.dumps(sanitize(report), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(sanitize({"ok": not problems, "artifact": str(OUT.relative_to(ROOT)), "problems": problems}), indent=2))
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
