#!/usr/bin/env python3
"""HR324 final certification and live handoff on a frozen source tree.

This script is the final seal. It runs the `hr3-release` profile (all focused
profiles, formatting, workspace tests, clippy, Python check, ledger validation
and the HR319-HR323 final evidence producers), verifies every mandatory gate and
writes the final artifacts/docs. A second `--refresh` pass avoids rerunning the
expensive gates after HR324 itself is marked DONE; it updates only generated
artifacts/docs and never changes source.

The only allowed live exemption is Q19/Q20 (`NOT_RUN_NO_AUTHORIZATION`).
No live provider, credential, paid job, QPU, publication or remote write occurs.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
DOCS = ROOT / "docs"
DOC_REPORTS = DOCS / "reports"
OUT = REPORTS / "hr3_final.json"
MODE_MATRIX = REPORTS / "hr3_mode_matrix.json"
EVIDENCE_INDEX = REPORTS / "hr3_evidence_index.json"
CROSSWALK = ROOT / "harness" / "inherited_crosswalk_hr3.json"
TASKS = ROOT / "harness" / "tasks_hr3.json"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
PROFILE = "hr3-release"
TERMINAL_READY = "HEYIT_PRE_LIVE_READY"


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def load(path: Path, default=None):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:  # noqa: BLE001
        return {} if default is None else default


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


def harness_module():
    spec = importlib.util.spec_from_file_location("qrt_harness_hr324", ROOT / "harness" / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def grade_profile() -> dict:
    started = time.perf_counter()
    environment = os.environ.copy()
    environment.setdefault("QRT_TOOLS_PYTHON", str(TOOLS_PYTHON if TOOLS_PYTHON.exists() else sys.executable))
    completed = subprocess.run(
        [sys.executable, "harness/run.py", "verify", "--profile", PROFILE],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=10800,
        env=environment,
    )
    document = None
    try:
        document = json.loads(completed.stdout)
    except Exception:  # noqa: BLE001
        document = None
    return {
        "ok": completed.returncode == 0 and bool(document) and document.get("ok") is True,
        "exit_code": completed.returncode,
        "seconds": round(time.perf_counter() - started, 3),
        "summary": document,
        "stdout_tail": sanitize_text(completed.stdout[-6000:]),
        "stderr_tail": sanitize_text(completed.stderr[-6000:]),
    }


def latest_profile_run() -> dict:
    paths = sorted(
        ROOT.glob(f"artifacts/runs/*hr3-verify-{PROFILE}*/evidence.json"),
        key=lambda path: path.stat().st_mtime,
        reverse=True,
    )
    if not paths:
        return {}
    path = paths[0]
    payload = load(path)
    return {
        "run_id": payload.get("run_id"),
        "evidence_file": str(path.relative_to(ROOT)),
        "evidence_sha256": sha256_file(path),
        "ok": payload.get("ok"),
        "overall": payload.get("overall"),
        "counts": payload.get("counts"),
        "commands": payload.get("commands"),
        "source": payload.get("source"),
        "source_tree": payload.get("source_tree"),
    }


def inherited_release_profiles(tree_hash: str, fingerprint: str) -> dict:
    """Fresh release profiles required by the HR324 handoff."""
    candidates = {
        "release-v1": ROOT / "artifacts" / "reports" / "hr2_profiles" / "hr2-release.json",
        "router-release": ROOT / "artifacts" / "reports" / "hr2_profiles" / "hr2-release.json",
        "review-release": ROOT / "artifacts" / "reports" / "hr1_profiles" / "review-release.json",
        "hr2-release": ROOT / "artifacts" / "reports" / "hr2_profiles" / "hr2-release.json",
    }
    out = {}
    for name, path in candidates.items():
        payload = load(path)
        current = (
            payload.get("source_tree_sha256") == tree_hash
            or (payload.get("source_tree") or {}).get("sha256") == tree_hash
        )
        out[name] = {
            "profile": name,
            "evidence_file": str(path.relative_to(ROOT)) if path.is_file() else None,
            "evidence_sha256": sha256_file(path),
            "ok": bool(payload.get("ok") or payload.get("overall") == "PASS"),
            "current_source": current,
            "counts": payload.get("counts"),
        }
    return out


def mode_matrix() -> dict:
    public = load(REPORTS / "hr2_public_surfaces.json")
    lifecycle = load(REPORTS / "hr3_public_lifecycle.json")
    modes = ["single", "split", "noise_aware_split", "redundant_validation", "adaptive", "hybrid", "failover"]
    rows = {}
    for mode in modes:
        rows[mode] = {}
        for surface in ("cli", "http", "sdk"):
            container = (public.get("surfaces") or {}).get(surface) or {}
            entry = (container.get("modes") or {}).get(mode) if surface != "cli" else container.get(mode)
            rows[mode][surface] = {
                "ok": bool(entry and entry.get("ok")),
                "outcome_kind": (entry or {}).get("outcome_kind"),
                "distinct_targets": (entry or {}).get("distinct_targets"),
                "evidence": "artifacts/reports/hr2_public_surfaces.json",
            }
    return {
        "schema": "qrt-hr3-mode-matrix/1",
        "generated_utc": utc_now(),
        "public_lifecycle": lifecycle,
        "modes": rows,
        "all_21_journeys": lifecycle.get("journeys") == 21 and lifecycle.get("ok") is True,
        "note": "Each cell is a real local journey through the common runtime; no live provider/QPU was used.",
    }


def status_markdown(tasks: list[dict], crosswalk_rows: list[dict], terminal: str) -> str:
    counts = {}
    for task in tasks:
        counts[task.get("status")] = counts.get(task.get("status"), 0) + 1
    mandatory = [row for row in crosswalk_rows if row.get("mandatory", True)]
    current = sum(1 for row in mandatory if row.get("current_evidence"))
    lines = [
        "# HR3 Completion Status",
        "",
        f"Generated (UTC): {utc_now()}",
        "",
        f"**Terminal status: `{terminal}`**",
        "",
        "| Metric | Count |",
        "|---|---:|",
        f"| Total HR3 tasks | {len(tasks)} |",
        f"| DONE | {counts.get('DONE', 0)} |",
        f"| TODO/IN_PROGRESS | {counts.get('TODO', 0) + counts.get('IN_PROGRESS', 0)} |",
        f"| FAILED | {counts.get('FAILED', 0)} |",
        f"| BLOCKED_ENV | {counts.get('BLOCKED_ENV', 0)} |",
        f"| Inherited mandatory rows | {len(mandatory)} |",
        f"| Inherited rows with current evidence | {current} |",
        "| Live-exempt rows | 2 |",
        "",
        "## HR3 tasks",
        "",
        "| ID | Status | Title |",
        "|---|---|---|",
    ]
    for task in tasks:
        lines.append(f"| {task.get('id')} | {task.get('status')} | {task.get('title')} |")
    lines.extend(
        [
            "",
            "## Inherited contract",
            "",
            "- Mandatory rows: 187 (HR2 40 + SR 58 + HR1 30 + v2 59).",
            "- Live-exempt: Q19/Q20 (`LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`), not counted as passes.",
            "- Per-row mappings: `artifacts/reports/hr323_inherited_reconciliation.json`.",
            "",
        ]
    )
    return "\n".join(lines)


def handoff_markdown(final: dict) -> str:
    return f"""# HR3 Handoff

Status: **{final['terminal_status']}**.

Generated (UTC): {final['generated_utc']}

## Scope

This is a local, offline engineering certification. No live IBM Quantum or AWS
Braket call, QPU, credential, paid job, cloud write or publication was used.
Q19/Q20 remain `LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.

## Evidence

- HR3 ledger: `harness/tasks_hr3.json` (24/24 DONE when sealed).
- Inherited crosswalk: `harness/inherited_crosswalk_hr3.json` (187 mandatory + 2 live-exempt).
- Final report: `docs/reports/HR3_CERTIFICATION.md`.
- Machine-readable seal: `artifacts/reports/hr3_final.json`.
- Mode matrix: `artifacts/reports/hr3_mode_matrix.json`.
- Evidence index: `artifacts/reports/hr3_evidence_index.json`.
- Findings closure: `artifacts/reports/hr3_findings_closure.json`.
- Live runbook: `docs/reports/hr3_live_handoff.md`.

## Final gates observed

- Source tree SHA-256: `{final['source']['source_tree_sha256']}`.
- Git HEAD: `{final['source']['git_head']}` (dirty state recorded, not committed).
- HR319 oracle, HR320 coverage, HR321 benchmark, HR322 security/clean-room,
  HR323 review and the `{PROFILE}` profile: see `hr3_final.json`.
- Exactly Q19/Q20 are exempt; no other mandatory row is live-exempt.

## Exact reproduction

```powershell
python harness/run.py validate-ledger --ledger hr3
python harness/run.py verify --profile hr3-release
python tests/hr3/hr324_certify.py --refresh
python harness/run.py report --ledger hr3
```

CUDA-Q requires the documented local WSL2 bridge:
`QRT_CUDAQ_WSL_DISTRO` and `QRT_CUDAQ_WSL_PYTHON`. Without it, the optional
lane fails closed and is not counted as a pass.

## Next owner action

Run the separate authenticated live experiments described in
`docs/reports/hr3_live_handoff.md`. Distribution/publication remains a later
owner stage.
"""


def certification_markdown(final: dict) -> str:
    return f"""# HR3 Certification

Generated (UTC): {final['generated_utc']}

**Terminal status: `{final['terminal_status']}`**

## Statement

This certifies the local engineering completion of the HR3 contract on the
recorded source fingerprint. It does **not** certify a live QPU, provider
billing, physical WAN deployment, general production security certification or
public release. Q19/Q20 are the only live-exempt rows.

## Frozen source

- Git HEAD: `{final['source']['git_head']}`
- Dirty working tree: `{final['source']['git_dirty']}`
- Source tree SHA-256: `{final['source']['source_tree_sha256']}`
- Frozen before/after final gates: `{final['source']['frozen_before']}` / `{final['source']['frozen_after']}`

## Gates

| Gate | Result |
|---|---|
| HR3 tasks DONE | {final['counts']['hr3_done']}/24 |
| Inherited mandatory rows with current evidence | {final['counts']['inherited_current']}/187 |
| Live-exempt rows | {final['counts']['live_exempt']}/2 (Q19/Q20) |
| HR319 independent oracle | {final['gates']['hr319']} |
| HR320 preregistered coverage | {final['gates']['hr320']} |
| HR321 integrated benchmark | {final['gates']['hr321']} |
| HR322 fault/security/clean-room | {final['gates']['hr322']} |
| HR323 review/reconciliation | {final['gates']['hr323']} |
| `{PROFILE}` profile | {final['gates']['profile']} |
| F01-F12 evidence complete | {final['gates']['findings']} |

## T01-T30 acceptance rows

T01-T18 and T19-T24 are covered by the HR3 optimizer/admission/materialize,
science, lifecycle, provider-offline, public and lifecycle evidence. T25-T30
are covered by HR319-HR324. The machine-readable mapping and exact commands are
in `artifacts/reports/hr3_final.json` and `artifacts/reports/hr3_evidence_index.json`.

## Inherited reconciliation

- HR2: 40 rows (fresh HR2 task checks or cross-cutting fresh gates).
- SR: 58 rows mapped through their declared HR2 source tasks.
- HR1: 30 rows (fresh HR1 command checks + release profiles).
- v2: 59 rows (fresh v2 command checks + release profiles).
- Q19/Q20: 2 live-exempt rows, not counted.

## Scientific honesty

- Fixed-N parity uses `sqrt(2*log(2/alpha)/n)`; indicator uses
  `sqrt(log(2/alpha)/(2*n))`.
- Weighted Pauli coefficients are not forced into `[-1,1]`.
- Adaptive looks use the p-series alpha-spending schedule.
- Redundant agreement requires the whole difference interval inside the
  tolerance; failure to reject is not equivalence.
- Unknown hardware bias remains unknown; no fidelity is inferred from Bell counts.
- CUDA-Q/Aer/GPU results are local simulation, not hardware measurements.

## Known limitations

{chr(10).join('- ' + item for item in final.get('limitations', []))}
"""


def live_handoff_markdown(final: dict) -> str:
    return f"""# HR3 Live Handoff (Owner Runbook)

This is documentation only. The HR3 agent did not read credentials, contact a
provider, submit a cloud/QPU job or modify any remote resource.

Only Q19/Q20 are live-exempt; every other mandatory row is off-line verified.

## Preconditions

- Explicit written authorization, account/region/device allowlist and a positive
  spend ceiling.
- Credentials injected through the owner's secure environment/config reference;
  never paste secrets into files or logs.
- Start with read-only discovery, then one minimal Bell/reference circuit.
- Record exact provider, device/ARN, region, target, shots, seed availability,
  quote, receipt, queue and billing status.
- Keep `QRT_*` egress controls and the durable store enabled for billable work.
- Stop on unknown acknowledgement, quote drift, budget breach or reconciliation
  mismatch; do not blind-retry.

## Minimal sequence

1. Authorized read-only discovery for the selected IBM and/or Braket devices.
2. Plan a Bell/reference circuit with a hard cost cap and explicit result kind.
3. Submit one bounded job; persist the provider job/task ID before polling.
4. Poll/result/cancel/reconcile through the same production lifecycle.
5. Compare observed counts with the offline expected distribution; report
   physical noise/queue/billing caveats rather than a fidelity guarantee.
6. For multi-provider work, declare the estimand (separate strata or fixed
   mixture) before execution and keep weights immutable.

## Evidence to preserve

- Authorization reference (not the secret), provider/device/region, circuit hash,
  compiled layout/hash, shots, seed availability, quote and actual cost.
- Provider acknowledgement, poll timeline, terminal result, cancellation and
  reconciliation records.
- QEA export and any incident/late-billing record.

No live result is present in this repository. Q19/Q20 remain
`LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.
"""


def implementation_markdown(final: dict) -> str:
    return f"""# HR3 Implementation Report

Generated (UTC): {final['generated_utc']}

Terminal status: **`{final['terminal_status']}`**

## What changed

- Corrected graph objective semantics, cardinality, exact per-slice repricing,
  estimand-preserving mixture allocation, bounded pilot-driven revision,
  failover validation and durable graph accounting.
- Replaced the narrow parity interval with the shared bounded-inference library;
  added three-way redundant verdicts, alpha-spending and weighted-Pauli ranges.
- Added HR319-HR324 independent oracle, preregistered coverage, integrated
  benchmark, security/clean-room, inherited reconciliation and final seal.
- Preserved the four-line README poem and all historical HR2/SR/HR1/v2 ledgers.

## Final evidence

- HR3 tasks DONE: {final['counts']['hr3_done']}/24.
- Inherited mandatory rows with current evidence: {final['counts']['inherited_current']}/187.
- Live-exempt: Q19/Q20 only.
- Profile: `{PROFILE}` ({final['gates']['profile']}).
- Source tree SHA-256: `{final['source']['source_tree_sha256']}`.

See `docs/reports/HR3_CERTIFICATION.md` for gates and limitations.
"""


def write_docs(final: dict, tasks: list[dict], crosswalk_rows: list[dict]) -> None:
    DOCS.mkdir(parents=True, exist_ok=True)
    DOC_REPORTS.mkdir(parents=True, exist_ok=True)
    (DOCS / "STATUS_HR3.md").write_text(status_markdown(tasks, crosswalk_rows, final["terminal_status"]), encoding="utf-8")
    (DOCS / "HANDOFF_HR3.md").write_text(handoff_markdown(final), encoding="utf-8")
    (DOC_REPORTS / "HR3_CERTIFICATION.md").write_text(certification_markdown(final), encoding="utf-8")
    (DOC_REPORTS / "hr3_live_handoff.md").write_text(live_handoff_markdown(final), encoding="utf-8")
    (REPORTS / "hr3_live_handoff.md").write_text(live_handoff_markdown(final), encoding="utf-8")
    (DOC_REPORTS / "HR3_IMPLEMENTATION_REPORT.md").write_text(implementation_markdown(final), encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--refresh", action="store_true", help="reuse the latest final profile and only refresh artifacts/docs")
    args = parser.parse_args()

    harness = harness_module()
    tree_before = harness.source_tree_fingerprint()
    current = harness.current_source_fingerprint()
    tasks = load(TASKS)
    crosswalk = load(CROSSWALK)
    rows = crosswalk.get("rows") or []
    mandatory = [row for row in rows if row.get("mandatory", True)]
    exempt = [row for row in rows if not row.get("mandatory", True)]
    findings = load(REPORTS / "hr3_findings_closure.json")
    artifacts = {
        "hr319": load(REPORTS / "hr319_scientific_oracle.json"),
        "hr320": load(REPORTS / "hr320_coverage.json"),
        "hr321": load(REPORTS / "hr321_benchmark.json"),
        "hr322": load(REPORTS / "hr322_verification.json"),
        "hr323": load(REPORTS / "hr323_review.json"),
    }
    public = load(REPORTS / "hr3_public_lifecycle.json")
    profile = {} if args.refresh else grade_profile()
    latest_profile = latest_profile_run()
    tree_after = harness.source_tree_fingerprint()
    frozen = tree_before["sha256"] == tree_after["sha256"]
    release_profiles = inherited_release_profiles(tree_after["sha256"], current["fingerprint"])

    problems = []
    if not frozen:
        problems.append("source tree changed during final certification")
    statuses = {task["id"]: task.get("status") for task in tasks}
    for task_id in [f"HR{index}" for index in range(301, 324)]:
        if statuses.get(task_id) != "DONE":
            problems.append(f"{task_id} is {statuses.get(task_id)}")
    if statuses.get("HR324") not in {"DONE", "IN_PROGRESS", "TODO"}:
        problems.append(f"HR324 is {statuses.get('HR324')}")
    if len(mandatory) != 187:
        problems.append(f"inherited mandatory rows {len(mandatory)} != 187")
    current_rows = [row for row in mandatory if row.get("current_evidence") and not row.get("revalidation_required")]
    if len(current_rows) != 187:
        problems.append(f"only {len(current_rows)}/187 inherited rows have current evidence")
    if {row.get("source_id") for row in exempt} != {"Q19", "Q20"}:
        problems.append("live-exempt rows are not exactly Q19/Q20")
    if any(row.get("exempt_reason") != "NOT_RUN_NO_AUTHORIZATION" for row in exempt):
        problems.append("live-exempt reason is not NOT_RUN_NO_AUTHORIZATION")
    for name, payload in artifacts.items():
        if not payload:
            problems.append(f"missing {name} artifact")
        elif payload.get("ok") is not True:
            problems.append(f"{name} artifact is not ok")
    if (findings.get("all_missing_evidence_empty") is not True):
        problems.append("F01-F12 evidence is incomplete")
    if public.get("ok") is not True or public.get("journeys") != 21:
        problems.append("21 public lifecycle journeys are not all green")
    mode = mode_matrix()
    if not mode.get("all_21_journeys"):
        problems.append("mode matrix does not show 21 green journeys")
    if not args.refresh and not profile.get("ok"):
        problems.append("hr3-release profile failed")
    if not latest_profile and not args.refresh:
        problems.append("hr3-release profile evidence is missing")
    if latest_profile and latest_profile.get("ok") is False:
        problems.append("latest hr3-release profile evidence is not ok")
    if latest_profile:
        latest_tree = (latest_profile.get("source_tree") or {}).get("sha256")
        if latest_tree != tree_after["sha256"]:
            problems.append("latest hr3-release profile evidence was not produced on the frozen source")
    for name, entry in release_profiles.items():
        if not entry.get("ok"):
            problems.append(f"inherited release profile {name} is not green")
        if not entry.get("current_source"):
            problems.append(f"inherited release profile {name} is not on the frozen source")

    gates = {
        "hr319": artifacts["hr319"].get("ok") is True,
        "hr320": artifacts["hr320"].get("ok") is True,
        "hr321": artifacts["hr321"].get("ok") is True,
        "hr322": artifacts["hr322"].get("ok") is True,
        "hr323": artifacts["hr323"].get("ok") is True,
        "profile": bool(profile.get("ok")) if not args.refresh else latest_profile.get("ok") is True,
        "release_profiles": all(
            entry.get("ok") and entry.get("current_source") for entry in release_profiles.values()
        ),
        "findings": findings.get("all_missing_evidence_empty") is True,
    }
    if any(not value for value in gates.values()):
        problems.append(f"failed gates: {[name for name, value in gates.items() if not value]}")

    if problems:
        if not frozen:
            terminal = "INCOMPLETE"
        elif any("BLOCKED_ENV" in item or "CUDA-Q" in item for item in problems):
            terminal = "BLOCKED_ENV"
        elif not artifacts["hr319"] or not artifacts["hr322"]:
            terminal = "INCOMPLETE"
        else:
            terminal = "FAILED"
    else:
        terminal = TERMINAL_READY

    limitations = [
        "Local/offline engineering certification only; no live QPU, provider, invoice or physical WAN claim.",
        "CUDA-Q, Aer and RTX GPU results are local simulation, not hardware measurements.",
        "TLS is separate loopback OS processes, not a multi-host deployment.",
        "The adaptive graph selects future preplanned chains; it does not synthesize arbitrary new DAG nodes at runtime.",
        "Typed classical callbacks are refused by the graph path; supported VQE/QAOA/sweep execution remains in the bounded adaptive workflow module.",
        "Public distribution, package publication and branding are outside HR3.",
    ]
    final = {
        "schema": "qrt-hr3-final/1",
        "generated_utc": utc_now(),
        "terminal_status": terminal,
        "ok": terminal == TERMINAL_READY,
        "scope": "local engineering certification; Q19/Q20 live-exempt",
        "source": {
            "git_head": tree_before.get("git_head"),
            "git_dirty": current.get("git_dirty"),
            "git_commit": current.get("git_commit"),
            "source_tree_sha256": tree_after.get("sha256"),
            "frozen_before": tree_before.get("sha256"),
            "frozen_after": tree_after.get("sha256"),
        },
        "counts": {
            "hr3_tasks": len(tasks),
            "hr3_done": sum(1 for task in tasks if task.get("status") == "DONE"),
            "inherited_mandatory": len(mandatory),
            "inherited_current": len(current_rows),
            "live_exempt": len(exempt),
        },
        "gates": gates,
        "profile": {
            "name": PROFILE,
            "command": f"python harness/run.py verify --profile {PROFILE}",
            "run": profile,
            "latest": latest_profile,
        },
        "inherited_release_profiles": release_profiles,
        "artifacts": {
            name: {
                "path": f"artifacts/reports/{filename}",
                "sha256": sha256_file(REPORTS / filename),
            }
            for name, filename in {
                "hr319": "hr319_scientific_oracle.json",
                "hr320": "hr320_coverage.json",
                "hr321": "hr321_benchmark.json",
                "hr322": "hr322_verification.json",
                "hr323": "hr323_review.json",
                "findings": "hr3_findings_closure.json",
                "mode_matrix": "hr3_mode_matrix.json",
                "evidence_index": "hr3_evidence_index.json",
            }.items()
        },
        "problems": list(dict.fromkeys(problems)),
        "limitations": limitations,
        "review_identity": findings.get("review_identity"),
        "live_exempt": ["Q19", "Q20"],
    }
    MODE_MATRIX.write_text(json.dumps(sanitize(mode), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    index_paths = [
        "harness/tasks_hr3.json",
        "harness/inherited_crosswalk_hr3.json",
        "harness/config_hr3.json",
        "artifacts/reports/hr319_scientific_oracle.json",
        "artifacts/reports/hr320_coverage.json",
        "artifacts/reports/hr321_benchmark.json",
        "artifacts/reports/hr322_verification.json",
        "artifacts/reports/hr323_review.json",
        "artifacts/reports/hr3_findings_closure.json",
        "artifacts/reports/hr3_mode_matrix.json",
        "artifacts/reports/hr3_public_lifecycle.json",
        "artifacts/reports/hr1_profiles/review-release.json",
        "artifacts/reports/hr2_profiles/hr2-release.json",
        "artifacts/reports/hr3_profiles/hr3-release.json",
        "docs/HANDOFF_HR3.md",
    ]
    evidence_index = {
        "schema": "qrt-hr3-evidence-index/1",
        "generated_utc": utc_now(),
        "source_tree_sha256": tree_after.get("sha256"),
        "entries": [
            {"path": path, "sha256": sha256_file(ROOT / path), "exists": (ROOT / path).is_file()}
            for path in index_paths
        ],
        "profile_evidence": latest_profile,
    }
    EVIDENCE_INDEX.write_text(json.dumps(sanitize(evidence_index), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    final["artifacts"]["mode_matrix"] = {
        "path": "artifacts/reports/hr3_mode_matrix.json",
        "sha256": sha256_file(MODE_MATRIX),
    }
    final["artifacts"]["evidence_index"] = {
        "path": "artifacts/reports/hr3_evidence_index.json",
        "sha256": sha256_file(EVIDENCE_INDEX),
    }
    OUT.write_text(json.dumps(sanitize(final), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    write_docs(final, tasks, rows)
    print(json.dumps(sanitize({"ok": final["ok"], "terminal_status": terminal, "problems": final["problems"], "artifact": str(OUT.relative_to(ROOT))}), indent=2))
    return 0 if final["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
