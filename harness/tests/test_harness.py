import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
RUN_PATH = ROOT / "harness" / "run_v1.py"

spec = importlib.util.spec_from_file_location("qrt_harness", RUN_PATH)
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


def task(task_id, deps, scope="mandatory-local", status="TODO", checks=("echo", "ok")):
    return {
        "id": task_id,
        "title": f"task {task_id}",
        "depends_on": list(deps),
        "scope": scope,
        "status": status,
        "acceptance": ["criterion"],
        "checks": [list(checks)],
        "attempts": 0,
        "evidence": [],
        "blockers": [],
        "last_commit": None,
        "next_action": None,
    }


def base_tasks():
    return [
        task("H01", []),
        task("H02", ["H01"]),
        task("R01", [], scope="research"),
    ]


class LedgerValidationTests(unittest.TestCase):
    def test_valid_ledger(self):
        errors, warnings = harness.validate_tasks(base_tasks(), ["H01", "H02", "R01"])
        self.assertEqual(errors, [])
        self.assertEqual(warnings, [])

    def test_missing_and_extra_ids(self):
        errors, _ = harness.validate_tasks(base_tasks(), ["H01", "H02", "R01", "H03"])
        self.assertTrue(any("missing canonical" in error for error in errors))
        errors, _ = harness.validate_tasks(base_tasks(), ["H01", "H02"])
        self.assertTrue(any("unexpected task ids" in error for error in errors))

    def test_duplicate_ids(self):
        tasks = base_tasks()
        tasks.append(task("H01", []))
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("not unique" in error for error in errors))

    def test_missing_dependency_and_cycle(self):
        tasks = base_tasks()
        tasks[0]["depends_on"] = ["NOPE"]
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("does not exist" in error for error in errors))
        tasks = base_tasks()
        tasks[0]["depends_on"] = ["H02"]
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("cycle" in error for error in errors))

    def test_empty_acceptance_and_bad_status(self):
        tasks = base_tasks()
        tasks[0]["acceptance"] = []
        tasks[1]["status"] = "SOMEDAY"
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("acceptance" in error for error in errors))
        self.assertTrue(any("invalid status" in error for error in errors))

    def test_done_requires_passing_evidence(self):
        tasks = base_tasks()
        tasks[0]["status"] = "DONE"
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("DONE requires evidence" in error for error in errors))
        tasks[0]["evidence"] = [{
            "status": "pass",
            "exit_code": 0,
            "command": "echo ok",
            "log_sha256": "a" * 64,
        }]
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertEqual(errors, [])
        tasks[0]["evidence"][0]["exit_code"] = 1
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("non-zero exit" in error for error in errors))

    def test_mandatory_blocks_and_defer_rules(self):
        tasks = base_tasks()
        tasks[0]["status"] = "BLOCKED_EXTERNAL"
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("requires a blocker" in error for error in errors))
        tasks[0]["blockers"] = ["no hardware"]
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertEqual(errors, [])
        tasks[0]["status"] = "DEFERRED_EXPERIMENTAL"
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("mandatory tasks cannot be deferred" in error for error in errors))

    def test_optional_defer_requires_rationale(self):
        tasks = base_tasks()
        tasks[2]["status"] = "DEFERRED_EXPERIMENTAL"
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertTrue(any("requires a rationale" in error for error in errors))
        tasks[2]["blockers"] = ["not worth the complexity in v1"]
        errors, _ = harness.validate_tasks(tasks, None)
        self.assertEqual(errors, [])


class CommandAndEvidenceTests(unittest.TestCase):
    def test_command_success_failure_and_timeout(self):
        with tempfile.TemporaryDirectory() as temp:
            run_dir = Path(temp)
            facts = harness.system_facts()
            ok = harness.execute_command(["python", "-c", "print('ok')"], run_dir, 30, facts)
            self.assertEqual(ok["status"], "pass")
            self.assertEqual(ok["exit_code"], 0)
            self.assertTrue((ROOT / ok["stdout_path"]).exists())
            bad = harness.execute_command(["python", "-c", "raise SystemExit(3)"], run_dir, 30, facts)
            self.assertEqual(bad["status"], "fail")
            self.assertEqual(bad["exit_code"], 3)
            slow = harness.execute_command(
                ["python", "-c", "import time; time.sleep(2)"], run_dir, 0.2, facts
            )
            self.assertEqual(slow["status"], "timeout")
            self.assertIsNone(slow["exit_code"])
            self.assertTrue(slow["timed_out"])

    def test_missing_executable_fails_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            result = harness.execute_command(
                ["definitely-not-a-real-executable-qrt"],
                Path(temp),
                5,
                harness.system_facts(),
            )
            self.assertEqual(result["status"], "fail")
            self.assertEqual(result["exit_code"], 127)

    def test_redaction_removes_secret_patterns(self):
        text = "API_KEY=super-secret-value\nAuthorization: Bearer abcdefghijklmnopqrstuvwxyz\n"
        redacted = harness.redact(text)
        self.assertNotIn("super-secret-value", redacted)
        self.assertNotIn("abcdefghijklmnopqrstuvwxyz", redacted)
        self.assertIn("[REDACTED]", redacted)

    def test_atomic_write_and_corrupt_checkpoint(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "state.json"
            harness.atomic_write_json(path, {"a": 1})
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"a": 1})
            path.write_text("{not json", encoding="utf-8")
            with self.assertRaises(json.JSONDecodeError):
                harness.load_json(path)


class SchedulingAndReportTests(unittest.TestCase):
    def test_next_respects_dependencies_and_scope(self):
        tasks = base_tasks()
        ready = harness.eligible_tasks(tasks)
        self.assertEqual([t["id"] for t in ready], ["H01", "R01"])
        tasks[0]["status"] = "DONE"
        tasks[1]["status"] = "TODO"
        ready = harness.eligible_tasks(tasks)
        self.assertEqual([t["id"] for t in ready], ["H02", "R01"])

    def test_blocked_dependency_chain_is_reported(self):
        tasks = base_tasks()
        tasks[0]["status"] = "BLOCKED_EXTERNAL"
        tasks[0]["blockers"] = ["no authorized GPU"]
        chains = harness.blocked_chains(tasks)
        self.assertIn("H01", chains)
        self.assertIn("H02", chains)
        self.assertTrue(any("dependency H01" in reason for reason in chains["H02"]))

    def test_mandatory_gate_lists_non_done(self):
        tasks = base_tasks()
        problems = harness.ledger_mandatory_gate(tasks)
        self.assertTrue(any("H01" in problem for problem in problems))
        tasks[0]["status"] = "DONE"
        tasks[1]["status"] = "DONE"
        problems = harness.ledger_mandatory_gate(tasks)
        self.assertEqual(problems, [])

    def test_status_report_is_evidence_derived(self):
        tasks = base_tasks()
        tasks[0]["status"] = "DONE"
        tasks[0]["evidence"] = [{
            "status": "pass",
            "exit_code": 0,
            "command": "echo ok",
            "log_sha256": "b" * 64,
        }]
        tasks[2]["status"] = "BLOCKED_EXTERNAL"
        tasks[2]["blockers"] = ["external"]
        markdown = harness.build_status_markdown(tasks)
        self.assertIn("QRT Status", markdown)
        self.assertIn("mandatory-local", markdown)
        self.assertIn("R01", markdown)
        self.assertIn("blocked", markdown.lower())

    def test_no_checks_warns_but_does_not_fake_pass(self):
        tasks = base_tasks()
        tasks[0]["checks"] = []
        errors, warnings = harness.validate_tasks(tasks, None)
        self.assertEqual(errors, [])
        self.assertTrue(any("no automated checks" in warning for warning in warnings))


if __name__ == "__main__":
    unittest.main()
