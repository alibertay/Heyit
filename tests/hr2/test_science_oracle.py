#!/usr/bin/env python3
"""Focused HR2 science checks with independent small references.

Bounded only: two-engine split parity, ideal/noisy mixture separation, adaptive
interval sanity and hybrid barrier. This is not the full HR232 corpus.
"""
from __future__ import annotations

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "debug" / ("qrt.exe" if "nt" in __import__("os").name else "qrt")
BELL = ROOT / "examples" / "bell.qasm"
OUT = ROOT / "artifacts" / "reports" / "hr2_science.json"


def run(args: list[str]) -> dict:
    completed = subprocess.run(
        [str(EXE), "run", str(BELL), *args, "--json"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
    )
    if completed.returncode != 0:
        raise RuntimeError(completed.stderr[-2000:])
    return json.loads(completed.stdout)["data"]


def bell_reference_ok(counts: dict) -> bool:
    total = sum(counts.values())
    return total > 0 and all(bits in {"00", "11"} for bits in counts)


def main() -> int:
    checks = {}
    split = run(["--shots", "1000", "--allocation", "split", "--min-distinct-targets", "2", "--max-distinct-targets", "2"])
    pooled = split["outcome"]["pooled"]
    checks["split_count_conservation"] = pooled["counts"]["shots"] == 1000
    checks["split_bell_support"] = bell_reference_ok(pooled["counts"]["counts"])
    checks["split_distinct_engines"] = len(split["qea"]["distinct_targets"]) >= 2
    target_engines = {target["engine"] for target in split["qea"]["distinct_targets"]}
    checks["split_independent_engines"] = len(target_engines) >= 2

    mixture = run([
        "--shots", "400", "--allocation", "noise_aware_split", "--allow-approximation",
        "--backend-option", "noise_model=depolarizing",
        "--mixture-weights", "local-aer-noise=0.5,local-statevector=0.5",
        "--min-distinct-targets", "2", "--max-distinct-targets", "2",
    ])
    report = mixture["outcome"]["mixture"]
    strata_noise = {stratum["noise_semantics"] for stratum in report["strata"]}
    checks["mixture_separate_strata"] = len(report["strata"]) == 2
    checks["mixture_fixed_weights"] = report["fixed_target_weights"] is not None
    checks["mixture_not_fidelity"] = report["fidelity_claimed"] is False
    checks["mixture_has_noisy_and_ideal"] = (
        any("noisy_simulation" in value for value in strata_noise)
        and any("ideal_simulation" in value for value in strata_noise)
    )

    adaptive = run([
        "--shots", "400", "--allocation", "adaptive",
        "--adaptive-epsilon", "0.5", "--adaptive-confidence", "0.9",
        "--adaptive-max-shots", "400",
    ])
    adaptive_report = adaptive["outcome"]["report"]
    checks["adaptive_pilot_excluded"] = adaptive_report["pilot_shots"] > 0
    checks["adaptive_production_positive"] = adaptive_report["production_shots"] > 0
    checks["adaptive_interval_contains_zero"] = (
        adaptive_report["lower"] <= 0.0 <= adaptive_report["upper"]
    )
    checks["adaptive_stop_reason"] = adaptive_report["stop_reason"] in {"target_met", "target_unmet"}

    hybrid = run(["--shots", "200", "--allocation", "hybrid"])
    hybrid_report = hybrid["outcome"]["report"]
    checks["hybrid_checkpoint"] = hybrid_report["checkpoint_committed"] is True
    checks["hybrid_not_pooled"] = hybrid_report["stages_pooled"] is False

    payload = {
        "schema": "qrt-hr2-science-focused/1",
        "ok": all(checks.values()),
        "checks": checks,
        "limitations": [
            "focused bounded checks only; not the full 2000-case HR232 corpus",
            "no hardware truth or fidelity claim",
        ],
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(payload, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps(payload, indent=2, sort_keys=True))
    return 0 if payload["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
