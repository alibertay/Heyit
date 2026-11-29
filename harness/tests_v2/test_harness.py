import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
spec = importlib.util.spec_from_file_location("qrt_harness_v2", ROOT / "harness" / "run.py")
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


def task(task_id, deps=(), status="TODO", mandatory=True, sources=None):
    return {
        "id": task_id,
        "title": task_id,
        "depends_on": list(deps),
        "scope": "mandatory" if mandatory else "live-exempt",
        "mandatory": mandatory,
        "status": status,
        "acceptance": ["acceptance"],
        "checks": [],
        "attempts": 0,
        "evidence": [],
        "blockers": [],
        "last_commit": None,
        "next_action": None,
        "source_task_ids": sources or ["H01"],
        "last_tested_tree": None,
        "task_class": "implementation",
        "research_decision": None,
    }


class V2HarnessTests(unittest.TestCase):
    def test_real_ledger_is_valid(self):
        tasks = harness.load_tasks()
        v1 = harness.load_json(harness.V1_TASKS_PATH)
        errors, warnings = harness.v2_validate(tasks, v1)
        self.assertEqual(errors, [], errors)

    def test_done_requires_evidence(self):
        tasks = [task("U01")]
        tasks[0]["status"] = "DONE"
        errors, _ = harness.v2_validate(tasks)
        self.assertTrue(any("DONE without evidence" in e for e in errors))

    def test_cycle_and_missing_dependency(self):
        tasks = [task("U01", ["U02"]), task("U02", ["U01"])]
        errors, _ = harness.v2_validate(tasks)
        self.assertTrue(any("cycle" in e for e in errors))
        tasks = [task("U01", ["NOPE"])]
        errors, _ = harness.v2_validate(tasks)
        self.assertTrue(any("missing dependency" in e for e in errors))

    def test_live_exempt_policy(self):
        tasks = [task("Q19", status="LIVE_EXEMPT", mandatory=False)]
        tasks[0]["blockers"] = ["NOT_RUN_NO_AUTHORIZATION"]
        errors, _ = harness.v2_validate(tasks)
        self.assertTrue(any("61 tasks" in e for e in errors))
        tasks[0]["blockers"] = []
        errors, _ = harness.v2_validate(tasks)
        self.assertTrue(any("NOT_RUN_NO_AUTHORIZATION" in e for e in errors))

    def test_mandatory_gate_and_eligibility(self):
        tasks = [task("U01", status="DONE"), task("U02", ["U01"]), task("Q19", status="LIVE_EXEMPT", mandatory=False)]
        tasks[0]["evidence"] = [{"status": "pass", "exit_code": 0, "log_sha256": "a" * 64, "command": "x"}]
        ready = harness.eligible_tasks(tasks)
        self.assertEqual([t["id"] for t in ready], ["U02"])
        problems = harness.mandatory_gate(tasks)
        self.assertTrue(any("U02" in p for p in problems))
        self.assertFalse(any("Q19" in p for p in problems))

    def test_command_timeout_fails_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            result = harness.execute(
                ["python", "-c", "import time; time.sleep(2)"],
                Path(temp), 0.2, harness.system_facts(),
            )
            self.assertEqual(result["status"], "timeout")

    def test_state_roundtrip(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "state.json"
            harness.atomic_write_json(path, {"a": 1})
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"a": 1})


if __name__ == "__main__":
    unittest.main()
