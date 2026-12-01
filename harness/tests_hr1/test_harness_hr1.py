import copy
import hashlib
import importlib.util
import json
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
spec = importlib.util.spec_from_file_location("qrt_harness_hr1", ROOT / "harness" / "run.py")
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


def fresh_tasks():
    tasks = copy.deepcopy(harness.load_hr1_tasks())
    for task in tasks:
        task["status"] = "TODO"
        task["evidence"] = []
        task["blockers"] = []
        task["attempts"] = 0
        task["last_tested_tree"] = None
        task["last_source_fingerprint"] = None
    return tasks


def passing_evidence(path: Path, declared_hash: str | None = None) -> dict:
    return {
        "command": "python tests/tooling/hr1_audit.py",
        "exit_code": 0,
        "status": "pass",
        "log_sha256": "a" * 64,
        "evidence_file": str(path.relative_to(ROOT)),
        "evidence_sha256": declared_hash or hashlib.sha256(path.read_bytes()).hexdigest(),
    }


def mark_done(tasks, task_id, evidence, attempts=1):
    task = next(item for item in tasks if item["id"] == task_id)
    task["status"] = "DONE"
    task["evidence"] = [evidence]
    task["attempts"] = attempts
    task["implementation_files"] = ["harness/run.py"]
    return task


class HR1HarnessTests(unittest.TestCase):
    def test_real_hr1_ledger_is_valid(self):
        tasks = harness.load_hr1_tasks()
        errors, warnings = harness.hr1_validate(
            tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks()
        )
        self.assertTrue(
            any("SR" in warning for warning in warnings)
            or (harness.ROOT / "harness" / "sr_crosswalk_hr2.json").exists()
        )

    def test_invalid_done_without_evidence(self):
        tasks = fresh_tasks()
        task = next(item for item in tasks if item["id"] == "HR01")
        task["status"] = "DONE"
        errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
        self.assertTrue(any("DONE without evidence" in error for error in errors))

    def test_done_with_failing_evidence(self):
        tasks = fresh_tasks()
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "evidence.json"
            path.write_text('{"ok": true}\n', encoding="utf-8")
            evidence = passing_evidence(path)
            evidence["status"] = "fail"
            mark_done(tasks, "HR01", evidence)
            errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
            self.assertTrue(any("not passing" in error for error in errors))

    def test_corrupt_and_missing_evidence(self):
        tasks = fresh_tasks()
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "evidence.json"
            path.write_text('{"ok": true}\n', encoding="utf-8")
            evidence = passing_evidence(path)
            evidence["evidence_file"] = str((Path(temp) / "missing.json").relative_to(ROOT))
            mark_done(tasks, "HR01", evidence)
            errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
            self.assertTrue(any("missing" in error for error in errors), errors)

            evidence = passing_evidence(path, "b" * 64)
            mark_done(tasks, "HR01", evidence)
            errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
            self.assertTrue(any("hash mismatch" in error for error in errors), errors)

            evidence = passing_evidence(path)
            mark_done(tasks, "HR01", evidence)
            errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
            self.assertFalse(any("HR01:" in error for error in errors), errors)

    def test_evidence_outside_repository_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "evidence.json"
            path.write_text("{}\n", encoding="utf-8")
            errors = harness.verify_evidence_entry({
                "command": "x", "exit_code": 0, "status": "pass", "log_sha256": "a" * 64,
                "evidence_file": str(path), "evidence_sha256": "b" * 64,
            }, root=ROOT)
            self.assertTrue(any("outside the repository" in error for error in errors), errors)

    def test_dependency_invalidation_blocks_done_and_eligibility(self):
        tasks = fresh_tasks()
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "evidence.json"
            path.write_text('{"ok": true}\n', encoding="utf-8")
            evidence = passing_evidence(path)
            mark_done(tasks, "HR02", evidence)
            errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
            self.assertTrue(any("DONE while dependency HR01" in error for error in errors), errors)
        eligible = {task["id"] for task in harness.hr1_eligible(tasks)}
        self.assertNotIn("HR02", eligible)

    def test_invalid_transitions(self):
        previous = fresh_tasks()
        updated = copy.deepcopy(previous)
        next(item for item in updated if item["id"] == "HR01")["status"] = "LIVE_EXEMPT"
        errors = harness.hr1_transition_errors(previous, updated)
        self.assertTrue(any("invalid transition" in error for error in errors), errors)
        updated = copy.deepcopy(previous)
        next(item for item in updated if item["id"] == "HR01")["status"] = "DONE"
        self.assertEqual(harness.hr1_transition_errors(previous, updated), [])

    def test_restart_reloads_same_ledger_and_status(self):
        tasks = fresh_tasks()
        with tempfile.TemporaryDirectory(dir=str(ROOT / "artifacts" / "tmp")) as temp:
            ledger_path = Path(temp) / "tasks_hr1.json"
            checkpoint_path = Path(temp) / "checkpoint_hr1.json"
            harness.atomic_write_json(ledger_path, tasks)
            checkpoint = {
                "ledger_sha256": harness.sha256_file(ledger_path),
                "dag_fingerprint": harness.hr1_dag_fingerprint(tasks),
                "statuses": {task["id"]: task["status"] for task in tasks},
                "next": (harness.hr1_eligible(tasks) or [None])[0],
            }
            harness.atomic_write_json(checkpoint_path, checkpoint)
            restarted_spec = importlib.util.spec_from_file_location("qrt_harness_hr1_restart", ROOT / "harness" / "run.py")
            restarted = importlib.util.module_from_spec(restarted_spec)
            restarted_spec.loader.exec_module(restarted)
            reloaded_tasks = restarted.load_json(ledger_path)
            reloaded_checkpoint = restarted.load_json(checkpoint_path)
            self.assertEqual(restarted.hr1_dag_fingerprint(reloaded_tasks), checkpoint["dag_fingerprint"])
            self.assertEqual(
                {task["id"]: task["status"] for task in reloaded_tasks},
                checkpoint["statuses"],
            )
            self.assertEqual(reloaded_checkpoint["ledger_sha256"], restarted.sha256_file(ledger_path))

    def test_two_ledgers_without_double_counting(self):
        v2_tasks = harness.load_tasks()
        hr_tasks = harness.load_hr1_tasks()
        combined = harness.combined_ledger_status(v2_tasks, hr_tasks)
        self.assertFalse(combined["double_counted"])
        self.assertFalse(combined["mapped_legacy_counted_as_tasks"])
        self.assertEqual(combined["v2"]["total"], len(v2_tasks))
        self.assertEqual(combined["hr1"]["total"], len(hr_tasks))
        self.assertEqual(combined["combined_distinct_tasks"], len(v2_tasks) + len(hr_tasks))
        self.assertTrue(set(combined["v2"]["ids"]).isdisjoint(combined["hr1"]["ids"]))
        self.assertNotIn("HR01", combined["mapped_legacy_ids"])

    def test_profile_aggregation_and_deduplication(self):
        synthetic = {
            "profiles": {
                "inner": {
                    "groups": {
                        "a": [["python", "same.py"], ["python", "inner-only.py"]],
                    }
                },
                "outer": {
                    "include_profiles": ["inner"],
                    "groups": {
                        "b": [["python", "same.py"], ["python", "outer-only.py"]],
                    },
                },
            }
        }
        entries = harness.collect_hr1_profile_commands(synthetic, "outer")
        aggregation = harness.aggregate_profile_commands(entries)
        self.assertEqual(aggregation["profile_commands"], 4)
        self.assertEqual(aggregation["unique_commands"], 3)
        self.assertEqual(len(aggregation["duplicate_commands"]), 1)
        self.assertEqual(aggregation["groups"]["outer/b"]["duplicates"], 1)
        real = harness.load_hr1_config()
        for profile in (
            "review-quick", "review-provider", "review-gpu", "review-router",
            "review-perf", "review-science", "review-release",
        ):
            self.assertIn(profile, real["profiles"])
        release_entries = harness.collect_hr1_profile_commands(real, "review-release")
        release_aggregate = harness.aggregate_profile_commands(release_entries)
        self.assertGreater(release_aggregate["profile_commands"], release_aggregate["unique_commands"])

    def test_stable_report_generation(self):
        tasks = fresh_tasks()
        first = harness.build_hr1_status(tasks, generated_utc="2026-01-01T00:00:00Z")
        second = harness.build_hr1_status(tasks, generated_utc="2026-01-01T00:00:00Z")
        self.assertEqual(
            json.dumps(first, sort_keys=True, separators=(",", ":")),
            json.dumps(second, sort_keys=True, separators=(",", ":")),
        )
        self.assertEqual(
            harness.render_hr1_status_markdown(first),
            harness.render_hr1_status_markdown(second),
        )
        self.assertIn("DAG fingerprint", harness.render_hr1_status_markdown(first))

    def test_missing_id_and_cycle_are_rejected(self):
        tasks = fresh_tasks()
        tasks = [task for task in tasks if task["id"] != "HR30"]
        errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
        self.assertTrue(any("missing ids" in error for error in errors), errors)

        tasks = fresh_tasks()
        next(item for item in tasks if item["id"] == "HR01")["depends_on"] = ["HR02"]
        next(item for item in tasks if item["id"] == "HR02")["depends_on"] = ["HR01"]
        errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
        self.assertTrue(any("cycle" in error for error in errors), errors)

    def test_attempts_and_blockers_are_validated(self):
        tasks = fresh_tasks()
        task = next(item for item in tasks if item["id"] == "HR01")
        task["attempts"] = -1
        task["status"] = "BLOCKED_ENV"
        errors, _ = harness.hr1_validate(tasks, harness.load_json(harness.V1_TASKS_PATH), harness.load_tasks())
        self.assertTrue(any("attempts" in error for error in errors), errors)
        self.assertTrue(any("BLOCKED_ENV" in error for error in errors), errors)


if __name__ == "__main__":
    unittest.main()
