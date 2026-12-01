#!/usr/bin/env python3
"""HR10 bounded planner-cache benchmark.

Reuses the HR09 stage-profile example to measure the same scopes with the plan
cache disabled and enabled, samples the child process working set, and asserts
the warm avoidable planner overhead reduction. Cache correctness tests are
registered separately in the HR1 harness as Rust unit tests.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr10_plan_cache"
RAW_PATH = RAW_DIR / "hr09_raw.json"
REPORT_PATH = REPORTS / "hr10_plan_cache.json"
EXAMPLE_NAME = "hr09_planner_profile"
EXAMPLE = ROOT / "target" / "release" / "examples" / (
    "hr09_planner_profile.exe" if os.name == "nt" else "hr09_planner_profile"
)


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sanitize(text: str) -> str:
    value = str(text)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        value = value.replace(absolute, replacement)
    return value


def sanitize_value(value):
    if isinstance(value, str):
        return sanitize(value)
    if isinstance(value, list):
        return [sanitize_value(item) for item in value]
    if isinstance(value, dict):
        return {sanitize(str(key)): sanitize_value(item) for key, item in value.items()}
    return value


def sha256_bytes(payload: bytes) -> str:
    import hashlib

    return hashlib.sha256(payload).hexdigest()


def memory_sampler(pid: int, stop: threading.Event, samples: list[int]) -> None:
    try:
        import psutil

        process = psutil.Process(pid)
    except Exception:  # noqa: BLE001
        return
    while not stop.is_set():
        try:
            info = process.memory_info()
            samples.append(int(getattr(info, "peak_wset", info.rss)))
        except Exception:  # noqa: BLE001
            break
        time.sleep(0.02)


def main() -> int:
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    build = subprocess.run(
        ["cargo", "build", "--release", "-p", "qrt-engine", "--example", EXAMPLE_NAME],
        cwd=str(ROOT),
        capture_output=True,
        timeout=900,
    )
    if build.returncode != 0:
        print(
            json.dumps(
                {
                    "ok": False,
                    "step": "build",
                    "stderr": sanitize(build.stderr.decode("utf-8", errors="replace")),
                },
                indent=2,
            )
        )
        return 1
    started = time.perf_counter()
    process = subprocess.Popen(
        [str(EXAMPLE)],
        cwd=str(ROOT),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    memory_samples: list[int] = []
    stop = threading.Event()
    sampler = threading.Thread(
        target=memory_sampler, args=(process.pid, stop, memory_samples), daemon=True
    )
    sampler.start()
    stdout, stderr = process.communicate(timeout=900)
    stop.set()
    sampler.join(timeout=5)
    duration = time.perf_counter() - started
    if process.returncode != 0:
        print(
            json.dumps(
                {
                    "ok": False,
                    "step": "run",
                    "stderr": sanitize(stderr.decode("utf-8", errors="replace")),
                },
                indent=2,
            )
        )
        return 1
    raw_text = stdout.decode("utf-8")
    raw = json.loads(raw_text)
    RAW_PATH.write_text(json.dumps(raw, indent=1), encoding="utf-8", newline="\n")

    off = raw["runtime"]["cache_off"]
    on = raw["runtime"]["cache_on"]

    def row(name: str, before: dict, after: dict) -> dict:
        p50_before = before["p50_seconds"]
        p50_after = after["p50_seconds"]
        p95_before = before["p95_seconds"]
        p95_after = after["p95_seconds"]
        reduction = None if not p50_before else 1.0 - (p50_after / p50_before)
        regression = bool(p50_before and p50_after > p50_before * 1.10)
        return {
            "name": name,
            "before_p50_seconds": p50_before,
            "after_p50_seconds": p50_after,
            "before_p95_seconds": p95_before,
            "after_p95_seconds": p95_after,
            "p50_reduction": reduction,
            "regression_gt_10pct": regression,
        }

    comparisons = {
        "planner_20_plans": row("planner_20_plans", off["planner_20_plans"], on["planner_20_plans"]),
        "bell_e2e": row("bell_e2e", off["bell_e2e"]["run_full"], on["bell_e2e"]["run_full"]),
        "adaptive_e2e": row(
            "adaptive_e2e", off["adaptive_e2e"]["run_full"], on["adaptive_e2e"]["run_full"]
        ),
        "bell_prepare_plan_compile_hash": row(
            "bell_prepare_plan_compile_hash",
            off["bell_e2e"]["prepare_plan_compile_hash"],
            on["bell_e2e"]["prepare_plan_compile_hash"],
        ),
        "adaptive_prepare_plan_compile_hash": row(
            "adaptive_prepare_plan_compile_hash",
            off["adaptive_e2e"]["prepare_plan_compile_hash"],
            on["adaptive_e2e"]["prepare_plan_compile_hash"],
        ),
    }
    profile_off = raw["profiles"]["full_registry_cache_off"]["attribution"]["counters"]
    profile_on = raw["profiles"]["full_registry_cache_on"]["attribution"]["counters"]
    cache_stats_off = off["cache_stats"]
    cache_stats_on = on["cache_stats"]
    peak_working_set = max(memory_samples) if memory_samples else None
    checks = {
        "planner_reduction_ge_50pct": (comparisons["planner_20_plans"]["p50_reduction"] or 0.0) >= 0.5,
        "bell_not_regressed_gt_10pct": not comparisons["bell_e2e"]["regression_gt_10pct"],
        "adaptive_not_regressed_gt_10pct": not comparisons["adaptive_e2e"]["regression_gt_10pct"],
        "cache_on_hits_positive": cache_stats_on["hits"] > 0,
        "cache_on_misses_bounded": cache_stats_on["misses"] <= 2,
        "cache_entries_bounded": cache_stats_on["entries"] <= cache_stats_on["max_entries"],
        "cache_bytes_bounded": cache_stats_on["bytes"] <= cache_stats_on["max_bytes"],
        "compilations_drop": profile_off["compilations"] >= 50
        and profile_on["compilations"] <= 1,
        "profile_cache_hits": profile_on["cache_hits"] >= 49,
        "planner_hash_stable_cache_on": raw["profiles"]["full_registry_cache_on"]["plan_timing"].get(
            "plan_hash_stable"
        )
        is True,
        "planner_hash_stable_cache_off": raw["profiles"]["full_registry_cache_off"]["plan_timing"].get(
            "plan_hash_stable"
        )
        is True,
    }
    report = {
        "schema": "qrt-hr10-plan-cache/1",
        "generated_utc": utc_now(),
        "ok": all(bool(value) for value in checks.values()),
        "source": {
            "git_head": subprocess.run(
                ["git", "rev-parse", "HEAD"],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip(),
            "tree_dirty": bool(
                subprocess.run(
                    ["git", "status", "--porcelain"],
                    cwd=str(ROOT),
                    capture_output=True,
                    text=True,
                    check=True,
                ).stdout.strip()
            ),
        },
        "commands": {
            "build_exit_code": build.returncode,
            "example_exit_code": process.returncode,
            "duration_seconds": duration,
            "stdout_sha256": sha256_bytes(stdout),
        },
        "raw_artifact": str(RAW_PATH.relative_to(ROOT)).replace(os.sep, "/"),
        "comparisons": comparisons,
        "cache_stats": {"before": cache_stats_off, "after": cache_stats_on},
        "profile_counters": {"before": profile_off, "after": profile_on},
        "memory": {
            "peak_working_set_bytes": peak_working_set,
            "samples": len(memory_samples),
            "cache_bytes_after": cache_stats_on["bytes"],
            "cache_entries_after": cache_stats_on["entries"],
            "max_entries": cache_stats_on["max_entries"],
            "max_bytes": cache_stats_on["max_bytes"],
        },
        "checks": checks,
        "residuals": [
            item
            for item in comparisons.values()
            if item["regression_gt_10pct"]
        ],
        "limitations": [
            "Warm in-process wall time on one uncontrolled Windows laptop; 12-15 repetitions.",
            "Peak working set is process-wide, not an isolated cache allocation measurement.",
            "Authorization, spend, tenant quota and final admission are never cached; correctness is covered by the registered Rust tests.",
        ],
    }
    curated = sanitize_value(report)
    REPORT_PATH.write_text(
        json.dumps(curated, indent=1, sort_keys=True), encoding="utf-8", newline="\n"
    )
    print(
        json.dumps(
            {
                "ok": curated["ok"],
                "report": str(REPORT_PATH.relative_to(ROOT)),
                "planner_reduction": comparisons["planner_20_plans"]["p50_reduction"],
                "bell_reduction": comparisons["bell_e2e"]["p50_reduction"],
                "adaptive_reduction": comparisons["adaptive_e2e"]["p50_reduction"],
            },
            indent=2,
        )
    )
    return 0 if curated["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
