#!/usr/bin/env python3
"""HR320 preregistered coverage run on the actual graph estimators.

The preregistration file is written before the Rust coverage test starts. The
test injects deterministic synthetic observation streams through the production
stratified estimator and through the real adaptive/redundant graph scheduler.
No legacy-only estimator result is counted and no hardware-bias claim is made.
"""
from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def source_identity() -> tuple[str | None, str | None]:
    import importlib.util

    spec = importlib.util.spec_from_file_location("qrt_harness_hr320", ROOT / "harness" / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    tree = module.source_tree_fingerprint()
    current = module.current_source_fingerprint()
    return tree.get("sha256"), current.get("fingerprint")


REPORTS = ROOT / "artifacts" / "reports"
PREREG = REPORTS / "hr320_preregistration.json"
RAW = REPORTS / "hr320_coverage_raw.json"
OUT = REPORTS / "hr320_coverage.json"
REPLICATIONS = 2000
CONFIDENCE = 0.95
ACCEPTANCE = "Wilson 95% lower bound >= 0.92 for every family; theoretical Hoeffding/union/alpha-spending bounds remain primary"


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


def main() -> int:
    families = [
        "graph_fixed_parity",
        "graph_fixed_parity_boundary_low_count",
        "graph_indicator_probability",
        "graph_weighted_pauli",
        "graph_fixed_mixture_unequal_shots",
        "graph_bounded_bias",
        "graph_adaptive_stopped",
        "graph_adaptive_early_stop",
        "graph_redundant_simultaneous",
    ]
    preregistration = {
        "schema": "qrt-hr320-preregistration/1",
        "registered_utc": utc_now(),
        "hypotheses": [
            "The production fixed-N Hoeffding/union intervals cover the declared bounded truth with at least nominal long-run frequency under independent synthetic streams.",
            "The adaptive graph alpha-spending path covers the declared truth under repeated looks.",
            "The redundant graph simultaneous pairwise interval family covers all zero differences for equivalent independent targets.",
        ],
        "families": families,
        "replications_per_family": REPLICATIONS,
        "confidence": CONFIDENCE,
        "seed_domain": "0x5152544832 deterministic LCG streams; no post-run seed tuning",
        "success_criteria": ACCEPTANCE,
        "inference_notes": [
            "Fixed-N parity uses sqrt(2*log(2/alpha)/n).",
            "Indicator uses sqrt(log(2/alpha)/(2*n)).",
            "Stratified/weighted terms use a Bonferroni union across independent strata.",
            "Repeated adaptive looks use the p-series alpha-spending schedule.",
            "The redundant family requires all pairwise difference intervals to cover zero, not merely a failure to reject.",
        ],
        "synthetic_declaration": "The Bernoulli streams and mock bit-flip graph targets are synthetic controlled streams, not hardware measurements.",
        "artifact_policy": "Do not change the declared families, seeds, confidence or acceptance after observing the run.",
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    PREREG.write_text(json.dumps(preregistration, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    prereg_hash = sha256_file(PREREG)

    completed = subprocess.run(
        ["cargo", "test", "-p", "qrt-engine", "--test", "hr320_graph_coverage"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=1800,
    )
    if completed.returncode != 0:
        print(completed.stdout[-5000:])
        print(completed.stderr[-5000:], file=sys.stderr)
        return completed.returncode
    raw = json.loads(RAW.read_text(encoding="utf-8"))
    rows = raw.get("rows") or []
    errors = []
    by_family = {row.get("family"): row for row in rows}
    for family in families:
        row = by_family.get(family)
        if row is None:
            errors.append(f"missing family {family}")
            continue
        if row.get("replications") != REPLICATIONS:
            errors.append(f"{family}: replications {row.get('replications')} != {REPLICATIONS}")
        if not (0 <= row.get("covered", -1) <= REPLICATIONS):
            errors.append(f"{family}: invalid covered count")
        if row.get("wilson_lower_95", 0.0) < 0.92:
            errors.append(f"{family}: Wilson lower below preregistered screen")
    if any(row.get("coverage", 0.0) < 0.92 for row in rows):
        errors.append("at least one family has raw coverage below 0.92")
    source_tree, source_fingerprint = source_identity()
    report = {
        "schema": "qrt-hr320-coverage/1",
        "ok": not errors,
        "generated_utc": utc_now(),
        "source_tree_sha256": source_tree,
        "source_fingerprint": source_fingerprint,
        "preregistration": {
            "artifact": str(PREREG.relative_to(ROOT)),
            "sha256": prereg_hash,
            "families": families,
            "replications_per_family": REPLICATIONS,
            "confidence": CONFIDENCE,
            "acceptance": ACCEPTANCE,
        },
        "raw_artifact": str(RAW.relative_to(ROOT)),
        "raw_sha256": sha256_file(RAW),
        "rows": rows,
        "real_local_engine": raw.get("real_local_engine"),
        "errors": errors,
        "limitations": raw.get("limitations", []),
        "theory": raw.get("protocol", {}),
        "synthetic_declaration": raw.get("protocol", {}).get("synthetic"),
    }
    OUT.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps({"ok": not errors, "artifact": str(OUT.relative_to(ROOT)), "rows": len(rows), "errors": errors}, indent=2))
    return 0 if not errors else 1


if __name__ == "__main__":
    raise SystemExit(main())
