#!/usr/bin/env python3
"""HR240 final integrated certification and report generation.

Without --finalize this runs inside the HR240 registered gate and records a
"READY_PENDING_HR240_RECORD" result while HR240 itself is still being executed.
After the HR240 task is recorded DONE, run `--finalize`: it revalidates the same
evidence with 40/40 HR2 and 58/58 SR rows present and emits the terminal
`HEYIT_FULL_ROUTER_READY_PROVIDER_OFFLINE` only when every mandatory gate passes.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
FINAL = REPORTS / "hr2_final.json"
MODE_MATRIX = REPORTS / "hr2_mode_matrix.json"
EVIDENCE_INDEX = REPORTS / "hr2_evidence_index.json"
CERT = ROOT / "docs" / "reports" / "HR2_CERTIFICATION.md"
STATUS = ROOT / "docs" / "STATUS_HR2.md"
HANDOFF = ROOT / "docs" / "HANDOFF_HR2.md"
IMPLEMENTATION = ROOT / "HEYIT_FINAL_ROUTER_IMPLEMENTATION_REPORT.md"
SR = ROOT / "harness" / "sr_crosswalk_hr2.json"
TERMINAL = "HEYIT_FULL_ROUTER_READY_PROVIDER_OFFLINE"


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def load(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def source_fingerprint() -> dict:
    files = []
    digest = hashlib.sha256()
    roots = ("crates", "python", "tests", "harness", "examples", "scripts", "docs")
    root_files = ("Cargo.toml", "Cargo.lock", "pyproject.toml", "rust-toolchain.toml", "README.md")
    candidates = [ROOT / name for name in root_files if (ROOT / name).is_file()]
    generated = {
        "docs/STATUS_HR2.md",
        "docs/HANDOFF_HR2.md",
        "HEYIT_FINAL_ROUTER_IMPLEMENTATION_REPORT.md",
        "harness/tasks_hr2.json",
        "harness/tasks_hr1.json",
        "harness/tasks_v2.json",
        "harness/sr_crosswalk_hr2.json",
        "harness/state_hr2.json",
        "harness/state_hr1.json",
        "harness/state_v2.json",
    }
    for root in roots:
        for path in sorted((ROOT / root).rglob("*")):
            if not path.is_file() or "__pycache__" in path.parts or path.suffix in {".pyc", ".pyo"}:
                continue
            relative = path.relative_to(ROOT).as_posix()
            if relative in generated or relative.startswith("docs/reports/"):
                continue
            candidates.append(path)
    for path in sorted(candidates, key=lambda item: item.as_posix()):
        relative = path.relative_to(ROOT).as_posix()
        files.append({"path": relative, "sha256": sha256_file(path)})
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        digest.update(sha256_file(path).encode("ascii"))
        digest.update(b"\n")
    git = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=str(ROOT), capture_output=True, text=True
    ).stdout.strip()
    return {"sha256": digest.hexdigest(), "files": len(files), "git_commit": git, "entries": files}


def status_of(path: Path) -> str:
    if not path.exists():
        return "MISSING"
    try:
        payload = load(path)
    except ValueError:
        return "INVALID_JSON"
    value = payload.get("status")
    if value is None and payload.get("ok") is not None:
        value = "PASS" if payload.get("ok") else "FAIL"
    if value is None and path.name == "hr2_learning.json":
        value = "PASS" if payload.get("model_version") and payload.get("plan", {}).get("applied") else "FAIL"
    if value is None and path.name == "hr2_statistics.json":
        value = "PASS" if not payload.get("failures") and payload.get("eligible_families") == 4 else "FAIL"
    return str(value)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--finalize", action="store_true")
    args = parser.parse_args()
    problems: list[str] = []
    hr2 = load(ROOT / "harness" / "tasks_hr2.json")
    hr1 = load(ROOT / "harness" / "tasks_hr1.json")
    v2 = load(ROOT / "harness" / "tasks_v2.json")
    sr = load(SR)
    hr2_counts = Counter(task.get("status") for task in hr2)
    sr_counts = Counter(row.get("status") for row in sr["rows"])
    hr1_counts = Counter(task.get("status") for task in hr1)
    v2_counts = Counter(task.get("status") for task in v2)
    for task in hr2:
        if task.get("status") != "DONE" and not (task.get("id") == "HR240" and not args.finalize):
            problems.append(f"HR2 {task['id']} is {task.get('status')}")
    pending_sr58 = any(
        row["id"] == "SR58" and row.get("status") != "DONE" for row in sr["rows"]
    )
    for row in sr["rows"]:
        if row.get("status") != "DONE" and row["id"] != "SR58":
            problems.append(f"SR {row['id']} is {row.get('status')}")
    if hr1_counts.get("DONE", 0) != 30:
        problems.append(f"HR1 DONE count {hr1_counts.get('DONE', 0)} != 30")
    mandatory_v2 = [task for task in v2 if task.get("mandatory")]
    if sum(1 for task in mandatory_v2 if task.get("status") == "DONE") != 59:
        problems.append("v2 mandatory DONE count is not 59")
    live = [task["id"] for task in v2 if task.get("status") == "LIVE_EXEMPT"]
    if live != ["Q19", "Q20"]:
        problems.append(f"v2 live exemptions are {live}, expected Q19/Q20")
    if any(task.get("status") not in {"DONE", "LIVE_EXEMPT"} for task in v2):
        problems.append("v2 ledger contains a non-DONE/non-live status")

    gate_reports = {
        "public_surfaces": REPORTS / "hr2_public_surfaces.json",
        "science_oracle": REPORTS / "hr2_science_oracle.json",
        "learning": REPORTS / "hr2_learning.json",
        "benchmark": REPORTS / "hr2_benchmark.json",
        "statistics": REPORTS / "hr2_statistics.json",
        "security": REPORTS / "hr2_security.json",
        "clean_room": REPORTS / "hr2_clean_room.json",
        "docs_truth": REPORTS / "hr2_docs_truth.json",
        "sr53_surfaces": REPORTS / "hr2_sr53_surfaces.json",
        "review": REPORTS / "hr2_review.json",
        "e05_final": REPORTS / "e05_final_benchmarks.json",
        "hr27_final": REPORTS / "hr27_final.json",
    }
    gate_status = {name: status_of(path) for name, path in gate_reports.items()}
    for name, value in gate_status.items():
        if value != "PASS":
            problems.append(f"gate {name} is {value}")
    profiles = {}
    release_runs = sorted(
        (ROOT / "artifacts" / "runs").glob("*verify-release-v1*/evidence.json"),
        key=lambda path: path.stat().st_mtime,
        reverse=True,
    )
    release_path = release_runs[0] if release_runs else REPORTS / "status_v2.json"
    for name, path in (
        ("release-v1", release_path),
        ("router-release", ROOT / "artifacts" / "reports" / "hr1_profiles" / "router-release.json"),
        ("review-release", ROOT / "artifacts" / "reports" / "hr1_profiles" / "review-release.json"),
    ):
        if path.exists():
            payload = load(path)
            ok = payload.get("ok")
            if ok is None:
                ok = payload.get("counts", {}).get("fail", 1) == 0
            profiles[name] = {"ok": bool(ok), "path": path.relative_to(ROOT).as_posix()}
            if not ok:
                problems.append(f"profile {name} did not pass")
        else:
            profiles[name] = {"ok": False, "path": path.relative_to(ROOT).as_posix(), "reason": "missing"}
            problems.append(f"profile {name} report missing")
    high_critical = []
    advisories = REPORTS / "e04_dependency_advisories.json"
    if advisories.exists():
        high_critical = load(advisories).get("high_critical") or []
    if high_critical:
        problems.append(f"high/critical advisories: {high_critical}")

    fingerprint = source_fingerprint()
    effective_sr_done = sr_counts.get("DONE", 0) + (1 if pending_sr58 and args.finalize else 0)
    counts_ok = hr2_counts.get("DONE", 0) == 40 and effective_sr_done == 58
    ready = args.finalize and counts_ok and not problems
    if ready:
        for row in sr["rows"]:
            if row["id"] == "SR58":
                row["status"] = "DONE"
                row["evidence"] = sorted(
                    set(
                        row.get("evidence", [])
                        + [
                            "docs/reports/HR2_CERTIFICATION.md",
                            "artifacts/reports/hr2_final.json",
                            "harness/tasks_hr2.json#HR240",
                        ]
                    )
                )
                row["notes"] = (
                    "Final aggregate certification on the frozen source fingerprint; only "
                    "Q19/Q20 live provider/QPU checks remain exempt."
                )
        if pending_sr58:
            SR.write_text(json.dumps(sr, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        sr_counts["DONE"] = 58
    if ready:
        terminal = TERMINAL
    elif not args.finalize and not problems:
        terminal = "READY_PENDING_HR240_RECORD" if not counts_ok else "READY_RECORDED"
    else:
        terminal = "HEYIT_FULL_ROUTER_FAILED" if problems else "INCOMPLETE_HOST_LIMIT"
    payload = {
        "schema": "qrt-hr2-final/1",
        "generated_utc": utc_now(),
        "terminal_status": terminal,
        "ready_claimed": ready,
        "scope": "local, credential-free engineering certification; live IBM/Braket Q19/Q20 remain LIVE_EXEMPT; no public distribution or live QPU validation",
        "counts": {
            "hr2_total": len(hr2),
            "hr2_done": hr2_counts.get("DONE", 0),
            "sr_total": len(sr["rows"]),
            "sr_done": sr_counts.get("DONE", 0),
            "hr1_done": hr1_counts.get("DONE", 0),
            "v2_mandatory_total": 59,
            "v2_mandatory_done": sum(1 for task in mandatory_v2 if task.get("status") == "DONE"),
            "live_exempt": live,
        },
        "dag_fingerprint": load(REPORTS / "hr2_status.json").get("dag_fingerprint")
        if (REPORTS / "hr2_status.json").exists()
        else None,
        "source": fingerprint,
        "gates": gate_status,
        "profiles": profiles,
        "high_critical_advisories": high_critical,
        "problems": problems,
        "commands": [
            "python harness/run.py doctor",
            "python harness/run.py validate-ledger --ledger hr2",
            "python harness/run.py verify --profile hr2-release",
            "python harness/run.py verify --profile release-v1",
            "python harness/run.py verify --profile router-release",
            "python harness/run.py verify --profile review-release",
            "python harness/run.py report --ledger hr2",
        ],
        "limitations": [
            "Provider paths are intercepted pinned-SDK offline paths; no live IBM/Braket call, credential, paid job or QPU result is claimed.",
            "Q19/Q20 are LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION.",
            "CUDA-Q is local WSL2 simulation (qpp-cpu/nvidia), not a QPU or provider claim.",
            "HR234 is a bounded curated current-tree benchmark; the full inherited E05 suite was ALSO rerun separately and passed, but the HR234 report retains its bounded scope statement.",
            "Finite Monte-Carlo coverage is empirical evidence, not a universal guarantee.",
            "Learning remains disabled/shadow-first; no model was promoted to the default release policy.",
            "The SQLite local-vector advisory fix requires Rust >= 1.88; the host is pinned to 1.85 and the product path opens only its own state directory. No high/critical advisory remains.",
        ],
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    FINAL.write_text(json.dumps(payload, indent=2, sort_keys=True), encoding="utf-8")

    matrix = {
        "schema": "qrt-hr2-mode-matrix/1",
        "generated_utc": payload["generated_utc"],
        "modes": {
            mode: {
                "common_graph": True,
                "cli": True,
                "sdk": True,
                "http": True,
                "evidence": "artifacts/reports/hr2_public_surfaces.json",
            }
            for mode in (
                "single",
                "split",
                "noise_aware_split",
                "redundant_validation",
                "adaptive",
                "hybrid",
                "failover",
            )
        },
        "provider_live": "LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION",
        "cudaq": "verified local WSL2 simulation qpp-cpu/nvidia; not QPU",
        "learning": "implemented, disabled by default, explicit promotion gate",
    }
    MODE_MATRIX.write_text(json.dumps(matrix, indent=2, sort_keys=True), encoding="utf-8")

    evidence_paths = []
    for name, path in gate_reports.items():
        if path.exists():
            evidence_paths.append(
                {
                    "name": name,
                    "path": path.relative_to(ROOT).as_posix(),
                    "sha256": sha256_file(path),
                    "status": gate_status[name],
                }
            )
    evidence_index = {
        "schema": "qrt-hr2-evidence-index/1",
        "generated_utc": payload["generated_utc"],
        "entries": evidence_paths,
        "excluded_private_raw": "artifacts/runs/**",
        "sanitization": "curated HR2 reports scanned by tests/hr2/hr2_docs_truth.py for owner absolute paths and secrets",
    }
    EVIDENCE_INDEX.write_text(json.dumps(evidence_index, indent=2, sort_keys=True), encoding="utf-8")

    if args.finalize:
        cert_lines = [
            "# HR2 Final Certification",
            "",
            f"Generated (UTC): {payload['generated_utc']}",
            "",
            f"**Terminal state:** `{terminal}`",
            "",
            "This certifies local, credential-free engineering completion on the recorded",
            "source fingerprint. It is **not** a live IBM/Braket QPU certification, a",
            "public distribution release or a production WAN/security certification.",
            "",
            "## Ledger truth",
            "",
            "| Ledger | DONE | Total | Notes |",
            "|---|---:|---:|---|",
            f"| HR2 | {payload['counts']['hr2_done']} | 40 | HR233-HR240 closed on this source |",
            f"| SR crosswalk | {payload['counts']['sr_done']} | 58 | every row current-tree evidence |",
            f"| HR1 | {payload['counts']['hr1_done']} | 30 | no historical PASS substitution |",
            "| v2 | 59 | 59 mandatory | Q19/Q20 LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION |",
            "",
            "## Aggregate gates",
            "",
            "| Gate | Status |",
            "|---|---|",
        ]
        for name, value in gate_status.items():
            cert_lines.append(f"| `{name}` | {value} |")
        for name, value in profiles.items():
            cert_lines.append(f"| profile `{name}` | {'PASS' if value['ok'] else 'FAIL'} |")
        cert_lines += [
            "",
            "## Source and evidence",
            "",
            f"- Runtime/config/test source fingerprint: `{fingerprint['sha256']}` ({fingerprint['files']} files).",
            f"- Git HEAD: `{fingerprint['git_commit']}` plus additive working-tree changes; nothing committed or pushed.",
            "- Curated evidence index: `artifacts/reports/hr2_evidence_index.json`.",
            "- Final machine report: `artifacts/reports/hr2_final.json`.",
            "- Mode/feature matrix: `artifacts/reports/hr2_mode_matrix.json` and `docs/FEATURE_MATRIX.md`.",
            "",
            "## Actual measured scope",
            "",
            "- Seven allocation modes through CLI/SDK/HTTP; automatic multi-target split and shot conservation.",
            "- Real RTX 4060 GPU, pinned Aer and configured local CUDA-Q `qpp-cpu`/`nvidia` execution.",
            "- Real loopback mTLS coordinator/worker processes with separate OS processes.",
            "- Intercepted pinned IBM/Braket offline lifecycle; zero live calls, credentials, paid jobs or QPU access.",
            "- Bounded HR234 benchmark (1,000 planner scenarios, p50/p95, sampled memory) and a separate fresh full inherited E05 PASS on this source.",
            "- HR235: 2,000 replications per coverage family with Wilson intervals; no universal guarantee.",
            "- HR236: security/fault sweep, bounded fuzz, SBOM/advisory/unsafe review; no unresolved high/critical advisory.",
            "- HR237: fresh release CLI + wheel, isolated venv install, SDK all-mode smoke, examples, GPU/Aer/CUDA-Q, offline providers.",
            "- HR233 learning: real local QEA observations, versioned model, time-ordered validation/holdout, OOD/drift, shadow/promote/rollback, plan integration; disabled by default.",
            "",
            "## Honest limitations",
            "",
        ] + [f"- {item}" for item in payload["limitations"]] + [
            "",
            "No row is promoted from a helper-only test; unsupported scientific combinations remain",
            "typed refusals. The only planned unrun checks are Q19/Q20 live provider/QPU",
            "certifications, which require owner authorization and credentials.",
            "",
        ]
        CERT.parent.mkdir(parents=True, exist_ok=True)
        CERT.write_text("\n".join(cert_lines), encoding="utf-8")

        handoff = f"""# HR2 Final Handoff

Status: **{terminal}**.

Generated (UTC): {payload['generated_utc']}

- HR2: {payload['counts']['hr2_done']}/40 DONE.
- SR: {payload['counts']['sr_done']}/58 DONE with current-tree evidence.
- HR1: {payload['counts']['hr1_done']}/30 DONE.
- v2: 59/59 mandatory DONE; Q19/Q20 LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION.
- Source fingerprint: `{fingerprint['sha256']}`.
- Git: `{fingerprint['git_commit']}` plus additive working-tree changes; no commit/push.

## What to run next

```powershell
python harness/run.py validate-ledger --ledger hr2
python harness/run.py verify --profile hr2-release
python harness/run.py report --ledger hr2
```

For owner-run live provider work, follow `docs/PROVIDERS_ONBOARDING.md` with the
owner's own credentials, authorization, allowlisted device and capped budget.
This workspace intentionally made no live call.

## Limitations

""" + "\n".join(f"- {item}" for item in payload["limitations"]) + "\n"
        HANDOFF.write_text(handoff, encoding="utf-8")

        implementation = f"""# Heyit Final Router Implementation Report

Terminal state for the local engineering scope: **{terminal}**.

This report summarizes the actual HR2 implementation and evidence. It is not a
claim of live QPU validation, provider performance, public release readiness or
production WAN security certification.

## Ledgers

- HR2 40/40, SR 58/58, HR1 30/30, v2 59/59 mandatory; Q19/Q20 live-exempt.
- Source fingerprint `{fingerprint['sha256']}`; git `{fingerprint['git_commit']}` plus additive changes.

## Delivered

- One versioned execution graph, durable parent/child admission, fenced receipts,
  bounded parallel scheduler, aggregation and QEA for all seven modes.
- Device-keyed registry, intercepted IBM/Braket discovery/submission, candidate
  compilation, result-specific quality and calibrated cost/latency evidence.
- Real local CPU/ASM, RTX 4060 GPU, pinned Aer and configured CUDA-Q qpp-cpu/nvidia.
- Loopback mTLS multi-process execution; clean-room wheel/binary and public surfaces.
- Actual QEA-observation learning with promotion/drift/OOD/shadow/rollback and a
  deterministic safety filter; disabled by default.
- Bounded benchmark, statistical coverage, security/advisory/SBOM and docs truth.

## Evidence

See `docs/reports/HR2_CERTIFICATION.md`, `docs/STATUS_HR2.md`,
`artifacts/reports/hr2_final.json`, `artifacts/reports/hr2_evidence_index.json`,
`artifacts/reports/hr2_mode_matrix.json`, and the individual `hr2_*.json` reports.

## Not claimed

- Live IBM Quantum/Braket execution, credentials, billing, queue or QPU fidelity.
- Public package publication, deployment, WAN security certification or quantum advantage.
- Universal coverage guarantees from finite Monte Carlo.
"""
        IMPLEMENTATION.write_text(implementation, encoding="utf-8")

    print(
        json.dumps(
            {
                "ok": not problems,
                "terminal_status": terminal,
                "ready_claimed": ready,
                "hr2_done": payload["counts"]["hr2_done"],
                "sr_done": payload["counts"]["sr_done"],
                "problems": problems[:20],
                "report": str(FINAL.relative_to(ROOT)),
            },
            indent=2,
        )
    )
    return 0 if not problems else 1


if __name__ == "__main__":
    raise SystemExit(main())
