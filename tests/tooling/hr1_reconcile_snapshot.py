#!/usr/bin/env python3
"""Write the HR02 v2 status before/after reconciliation snapshot.

No status is changed here. The script reads the current v2 ledger and records
which rows were rerun individually, which evidence was used, and why the
remaining rows were not promoted.
"""
from __future__ import annotations

import hashlib
import json
import re
from datetime import datetime, timezone
from pathlib import Path

PERSONAL_PATH = re.compile(r"[A-Za-z]:\\Users\\[^\\\s\"']+|/home/[^/\s\"']+|/Users/[^/\s\"']+")

ROOT = Path(__file__).resolve().parents[2]
LEDGER = ROOT / "harness" / "tasks_v2.json"
OUT = ROOT / "artifacts" / "reports" / "hr02_status_reconciliation.json"
BEFORE = {f"E{index:02d}": "TODO" for index in range(1, 9)}
REASONS = {
    "E01": {
        "decision": "PROMOTED_AFTER_RERUN",
        "reason": "CLI/HTTP/SDK parity and feature paths reran successfully on the current tree.",
        "checks": ["tests/e2e/test_api_parity.py", "tests/sdk/test_sdk.py", "tests/e2e/test_cli.py", "tests/e2e/test_http.py"],
    },
    "E02": {
        "decision": "PROMOTED_AFTER_RERUN",
        "reason": "Multi-user TLS/auth/ownership/quota suite reran successfully. The initially registered security_v2.py path does not exist; it was removed rather than treated as a pass.",
        "checks": ["tests/security/test_http_multiuser.py"],
    },
    "E03": {
        "decision": "PROMOTED_AFTER_RERUN",
        "reason": "Documentation command checker reran in a clean local environment.",
        "checks": ["tests/docs/check_docs.py"],
    },
    "E04": {
        "decision": "PROMOTED_AFTER_RERUN",
        "reason": "Fuzz, SBOM, offline OSV snapshot and security suites reran successfully. The full audit_v2 driver was not rerun because it performs a live OSV network query; the pinned offline snapshot was used instead.",
        "checks": ["tests/security/fuzz_v2.py", "scripts/security/generate_sbom.py", "scripts/security/osv_check.py --offline", "tests/security/security_suite.py"],
    },
    "E05": {
        "decision": "NOT_PROMOTED",
        "reason": "Prior PASS evidence exists at fcee573, but rerunning the E05 driver would overwrite preserved historical FINAL_BENCHMARKS/raw artifacts. The new HR03 protocol is the foundation baseline; full rerun belongs to HR27.",
        "checks": [],
    },
    "E06": {
        "decision": "NOT_PROMOTED",
        "reason": "Prior release evidence exists at fcee573, but E06 depends on E05 and was not rerun on the current tree.",
        "checks": [],
    },
    "E07": {
        "decision": "NOT_PROMOTED",
        "reason": "Depends on E06; fresh reviewer pass belongs to HR29.",
        "checks": [],
    },
    "E08": {
        "decision": "NOT_PROMOTED",
        "reason": "Depends on E07; final certification belongs to HR30. Q19/Q20 remain LIVE_EXEMPT and are not passes.",
        "checks": [],
    },
}


def sanitize(text: str) -> str:
    value = str(text).replace(str(ROOT), "<repo>")
    value = value.replace(str(Path.home()), "<home>")
    value = PERSONAL_PATH.sub("<home>", value)
    return value


def sha256_file(path: Path) -> str | None:
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    tasks = json.loads(LEDGER.read_text(encoding="utf-8"))
    by_id = {task["id"]: task for task in tasks}
    after = {task_id: by_id[task_id]["status"] for task_id in BEFORE if task_id in by_id}
    rows = []
    for task_id, before_status in BEFORE.items():
        task = by_id.get(task_id, {})
        entry = {
            "id": task_id,
            "before": before_status,
            "after": after.get(task_id),
            "changed": before_status != after.get(task_id),
            **REASONS[task_id],
            "attempts": task.get("attempts", 0),
            "evidence": [
                {
                    "run_id": item.get("run_id"),
                    "command": sanitize(item.get("command")),
                    "exit_code": item.get("exit_code"),
                    "status": item.get("status"),
                    "log_sha256": item.get("log_sha256"),
                }
                for item in task.get("evidence", [])
            ],
            "evidence_log_sha256_valid": all(
                bool(re.fullmatch(r"[0-9a-f]{64}", str(item.get("log_sha256") or "")))
                for item in task.get("evidence", [])
            ),
        }
        rows.append(entry)
    document = {
        "schema": "qrt-hr02-reconciliation/1",
        "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "scope": "v2 E01-E08 stale status review",
        "before_status_source": "harness/tasks_v2.json as observed at HR01 start",
        "after_status_source": "harness/tasks_v2.json after individual reruns",
        "bulk_promotion": False,
        "promotion_policy": "Only rows with an actual rerun and passing evidence changed. No prose-only promotion.",
        "changed_rows": [row["id"] for row in rows if row["changed"]],
        "unchanged_rows": [row["id"] for row in rows if not row["changed"]],
        "rows": rows,
        "artifacts": {
            "ledger_sha256": sha256_file(LEDGER),
            "e05_prior_evidence_sha256": sha256_file(ROOT / "artifacts" / "reports" / "e05_final_benchmarks.json"),
            "e06_prior_evidence_sha256": sha256_file(ROOT / "artifacts" / "reports" / "e06_release.json"),
            "historical_final_benchmarks_sha256": sha256_file(ROOT / "docs" / "reports" / "FINAL_BENCHMARKS.md"),
        },
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({
        "ok": True,
        "artifact": str(OUT.relative_to(ROOT)),
        "before": BEFORE,
        "after": after,
        "changed_rows": document["changed_rows"],
        "bulk_promotion": False,
    }, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
