import copy
import hashlib
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
spec = importlib.util.spec_from_file_location("qrt_harness_hr2", ROOT / "harness" / "run.py")
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


def fresh_tasks():
    tasks = copy.deepcopy(harness.load_hr2_tasks())
    for task in tasks:
        task["status"] = "TODO"
        task["evidence"] = []
        task["blockers"] = []
        task["attempts"] = 0
        task["last_tested_tree"] = None
    return tasks


def passing_evidence(path: Path) -> dict:
    return {
        "command": "python tests/hr2/hr2_audit.py",
        "exit_code": 0,
        "status": "pass",
        "log_sha256": "a" * 64,
        "evidence_file": str(path.relative_to(ROOT)),
        "evidence_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
    }


class HR2HarnessTests(unittest.TestCase):
    def test_real_hr2_ledger_is_valid(self):
        tasks = harness.load_hr2_tasks()
        errors, _ = harness.hr2_validate(tasks, check_crosswalk=True)
        self.assertEqual(errors, [], errors)
        self.assertEqual(len(tasks), 40)
        self.assertEqual(tasks[0]["id"], "HR201")
        self.assertEqual(tasks[-1]["id"], "HR240")

    def test_crosswalk_has_all_sr_rows(self):
        errors, summary = harness.sr_crosswalk_validate(harness.load_hr2_tasks())
        self.assertEqual(errors, [], errors)
        self.assertEqual(summary["row_count"], 58)

    def test_missing_and_duplicate_ids_are_rejected(self):
        tasks = fresh_tasks()
        broken = tasks[:-1]
        errors, _ = harness.hr2_validate(broken)
        self.assertTrue(any("missing ids" in error for error in errors), errors)
        duplicate = copy.deepcopy(tasks)
        duplicate[-1]["id"] = "HR201"
        errors, _ = harness.hr2_validate(duplicate)
        self.assertTrue(
            any("missing ids" in error or "not unique" in error for error in errors),
            errors,
        )

    def test_done_without_evidence_is_rejected(self):
        tasks = fresh_tasks()
        task = next(item for item in tasks if item["id"] == "HR201")
        task["status"] = "DONE"
        errors, _ = harness.hr2_validate(tasks)
        self.assertTrue(any("DONE without evidence" in error for error in errors), errors)

    def test_done_while_dependency_todo_is_rejected(self):
        tasks = fresh_tasks()
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "evidence.json"
            path.write_text('{"ok": true}\n', encoding="utf-8")
            task = next(item for item in tasks if item["id"] == "HR202")
            task["status"] = "DONE"
            task["evidence"] = [passing_evidence(path)]
            task["attempts"] = 1
            task["implementation_files"] = ["harness/run.py"]
            errors, _ = harness.hr2_validate(tasks)
            self.assertTrue(
                any("DONE while dependency HR201" in error for error in errors), errors
            )

    def test_cycle_is_rejected(self):
        tasks = fresh_tasks()
        next(item for item in tasks if item["id"] == "HR201")["depends_on"] = ["HR202"]
        errors, _ = harness.hr2_validate(tasks)
        self.assertTrue(any("cycle" in error for error in errors), errors)

    def test_eligibility_and_status_render(self):
        tasks = fresh_tasks()
        ready = {task["id"] for task in harness.hr2_eligible(tasks)}
        self.assertIn("HR201", ready)
        self.assertNotIn("HR202", ready)
        status = harness.build_hr2_status(tasks, generated_utc="2026-12-01T00:00:00Z")
        markdown = harness.render_hr2_status_markdown(status)
        self.assertIn("| Total HR2 tasks | 40 |", markdown)
        self.assertIn("HR201", markdown)

    def test_crosswalk_rejects_unknown_hr2_task(self):
        tasks = harness.load_hr2_tasks()
        payload = json.loads(harness.HR2_SR_PATH.read_text(encoding="utf-8"))
        payload["rows"][0]["hr2_tasks"] = ["HR999"]
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "sr.json"
            path.write_text(json.dumps(payload), encoding="utf-8")
            original = harness.HR2_SR_PATH
            harness.HR2_SR_PATH = path
            try:
                errors, _ = harness.sr_crosswalk_validate(tasks)
            finally:
                harness.HR2_SR_PATH = original
            self.assertTrue(any("unknown HR2 task" in error for error in errors), errors)


if __name__ == "__main__":
    unittest.main()
