#!/usr/bin/env python3
"""Fraud-refusal self-tests for the HR3 harness validator."""
from __future__ import annotations

import copy
import hashlib
import importlib.util
import json
import os
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("qrt_harness_hr3", ROOT / "harness" / "run.py")
run = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(run)

TASKS = json.loads((ROOT / "harness" / "tasks_hr3.json").read_text(encoding="utf-8"))


def clone():
    tasks = copy.deepcopy(TASKS)
    for task in tasks:
        task["status"] = "TODO"
        task["evidence"] = []
        task["attempts"] = 0
        task["blockers"] = []
    return tasks


def errors(tasks):
    found, _ = run.hr3_validate(tasks, check_evidence=False, check_crosswalk=False)
    return found


def one_entry(evidence_file: str | None, sha: str | None, status="pass", exit_code=0) -> dict:
    entry = {
        "run_id": "selftest",
        "command": "python -c pass",
        "exit_code": exit_code,
        "status": status,
        "log_sha256": "a" * 64,
        "source_tree_sha256": run.source_tree_fingerprint()["sha256"],
    }
    if evidence_file is not None:
        entry["evidence_file"] = evidence_file
        entry["evidence_sha256"] = sha
    return entry


def main() -> int:
    checks: list[tuple[str, bool]] = []

    def check(name: str, condition: bool) -> None:
        checks.append((name, bool(condition)))

    check("valid ledger passes structural validation", errors(clone()) == [])

    tasks = clone()
    tasks.pop()
    check("deleted row is rejected", any("missing ids" in error for error in errors(tasks)))

    tasks = clone()
    tasks[0]["status"] = "MAYBE"
    check("unknown status is rejected", any("invalid HR3 status" in error for error in errors(tasks)))

    tasks = clone()
    tasks[0]["depends_on"] = ["HR302"]
    tasks[1]["depends_on"] = ["HR301"]
    check("dependency cycle is rejected", any("cycle" in error.lower() for error in errors(tasks)))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = []
    tasks[0]["evidence"] = []
    check("DONE without checks/evidence is rejected", len(errors(tasks)) > 0)

    tasks = clone()
    tasks[0]["status"] = "BLOCKED_ENV"
    tasks[0]["blockers"] = []
    check("blocked mandatory task without reason is rejected", any("BLOCKED_ENV" in error for error in errors(tasks)))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    tasks[0]["evidence"] = [one_entry(None, None)]
    check("fake PASS without curated evidence file is rejected", any("evidence_file" in error for error in errors(tasks)))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    tasks[0]["evidence"] = [one_entry(None, None, status="skip")]
    found, _ = run.hr3_validate(tasks, check_evidence=True, check_crosswalk=False)
    check("skipped evidence is rejected", any("not passing" in error for error in found))

    evidence_dir = ROOT / "artifacts" / "runs" / f"hr3-selftest-{os.getpid()}"
    evidence_dir.mkdir(parents=True, exist_ok=True)
    evidence_file = evidence_dir / "evidence.json"
    evidence_file.write_text("{}", encoding="utf-8")
    relative = evidence_file.relative_to(ROOT).as_posix()
    digest = hashlib.sha256(evidence_file.read_bytes()).hexdigest()

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    tasks[0]["evidence"] = [one_entry(relative, digest)]
    found, _ = run.hr3_validate(tasks, check_evidence=True, check_crosswalk=False)
    check("matching evidence file passes", not any("evidence" in error for error in found))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    tasks[0]["evidence"] = [one_entry(relative, "b" * 64)]
    found, _ = run.hr3_validate(tasks, check_evidence=True, check_crosswalk=False)
    check("incorrect evidence hash is rejected", any("hash mismatch" in error for error in found))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    stale = one_entry(relative, digest)
    stale["source_tree_sha256"] = "0" * 64
    tasks[0]["evidence"] = [stale]
    found, _ = run.hr3_validate(tasks, check_evidence=True, check_crosswalk=False)
    check("stale source tree evidence is rejected", any("stale" in error for error in found))

    tasks = clone()
    tasks[0]["status"] = "DONE"
    tasks[0]["attempts"] = 1
    tasks[0]["checks"] = [["python", "-c", "pass"]]
    tasks[0]["evidence"] = [one_entry(relative, digest)]
    tasks[1]["status"] = "DONE"
    tasks[1]["evidence"] = []
    tasks[1]["checks"] = [["python", "-c", "pass"]]
    found, _ = run.hr3_validate(tasks, check_evidence=True, check_crosswalk=False)
    check("DONE dependency without evidence is rejected", any("HR302" in error for error in found))

    payload = json.loads((ROOT / "harness" / "inherited_crosswalk_hr3.json").read_text(encoding="utf-8"))
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "crosswalk.json"
        mutated = copy.deepcopy(payload)
        for row in mutated["rows"]:
            if row.get("source_id") == "Q19":
                row["mandatory"] = True
                row["status"] = "DONE"
        path.write_text(json.dumps(mutated), encoding="utf-8")
        old = run.HR3_CROSSWALK_PATH
        run.HR3_CROSSWALK_PATH = path
        try:
            found, _ = run.hr3_crosswalk_validate()
        finally:
            run.HR3_CROSSWALK_PATH = old
        check("live exemption counted as success is rejected", len(found) > 0)

    with tempfile.TemporaryDirectory() as tmp:
        old = run.HR3_CROSSWALK_PATH
        run.HR3_CROSSWALK_PATH = Path(tmp) / "missing.json"
        try:
            found, _ = run.hr3_crosswalk_validate()
        finally:
            run.HR3_CROSSWALK_PATH = old
        check("missing inherited crosswalk is rejected", len(found) > 0)

    failures = [name for name, ok in checks if not ok]
    evidence_file.unlink(missing_ok=True)
    evidence_dir.rmdir()
    print(json.dumps({
        "ok": not failures,
        "checks": [{"name": name, "ok": ok} for name, ok in checks],
        "failures": failures,
    }, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    raise SystemExit(main())
