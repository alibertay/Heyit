#!/usr/bin/env python3
"""Process-level CLI end-to-end checks: JSON envelopes, exit codes, jobs and
explicit error semantics. Uses only stdlib and the built qrt binary."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
PREP = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
h q[0];
cx q[0], q[1];
"""


def run(args, timeout=120, env=None):
    environment = os.environ.copy()
    if env:
        environment.update(env)
    return subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=environment,
    )


def parse_json(completed):
    try:
        return json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(
            f"invalid JSON output: {error}\nstdout={completed.stdout[-2000:]}\nstderr={completed.stderr[-2000:]}"
        ) from error


def assert_ok(completed, label):
    assert completed.returncode == 0, f"{label} failed: {completed.returncode}\n{completed.stderr}"
    document = parse_json(completed)
    assert document.get("ok") is True, f"{label}: {document}"
    assert document.get("schema") == "qrt-cli/1"
    return document["data"]


def assert_error(completed, label, expected_code, expected_kind=None):
    assert completed.returncode == expected_code, (
        f"{label}: expected exit {expected_code}, got {completed.returncode}\n"
        f"stderr={completed.stderr}\nstdout={completed.stdout}"
    )
    document = parse_json(completed)
    assert document.get("ok") is False, f"{label}: expected error envelope"
    kind = document["error"].get("kind")
    if expected_kind:
        assert kind == expected_kind, f"{label}: expected kind {expected_kind}, got {kind}"
    return document["error"]


def main() -> int:
    if not BINARY.exists():
        raise SystemExit(f"missing binary {BINARY}; run `cargo build -p qrt-cli` first")
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-e2e-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        bell = temp / "bell.qasm"
        prep = temp / "prep.qasm"
        bell.write_text(BELL, encoding="utf-8")
        prep.write_text(PREP, encoding="utf-8")
        store = temp / "jobs.sqlite"

        version = run(["--version"])
        assert version.returncode == 0 and "qrt" in version.stdout
        checks.append("version")

        analyze = assert_ok(run(["--json", "analyze", str(bell)]), "analyze")
        assert analyze["analysis"]["qubits"] == 2
        assert analyze["analysis"]["measurements"] == 2
        checks.append("analyze")

        plan = assert_ok(
            run(["--json", "plan", str(bell), "--shots", "1000", "--seed", "42"]), "plan"
        )
        assert plan["plan"]["backend"].startswith("local-")
        assert plan["plan_hash"]
        jobs_before = assert_ok(run(["--json", "--store", str(store), "jobs", "list"]), "jobs-list-empty")
        assert jobs_before == [], "plan must not create jobs"
        checks.append("plan-is-read-only")

        result = assert_ok(
            run(
                [
                    "--json",
                    "--store",
                    str(store),
                    "run",
                    str(bell),
                    "--shots",
                    "2000",
                    "--seed",
                    "42",
                ]
            ),
            "run-bell",
        )
        counts = result["outcome"]["result"]["counts"]["counts"]
        assert sum(counts.values()) == 2000
        assert set(counts) <= {"00", "11"}, counts
        assert result["job_id"]
        checks.append("run-bell")

        job = assert_ok(run(["--json", "--store", str(store), "jobs", "get", result["job_id"]]), "jobs-get")
        assert job["state"] == "succeeded"
        assert job["result"] is not None
        jobs = assert_ok(run(["--json", "--store", str(store), "jobs", "list"]), "jobs-list")
        assert any(entry["id"] == result["job_id"] for entry in jobs)
        checks.append("jobs-get-list")

        qea = assert_ok(
            run(["--json", "--store", str(store), "qea", result["job_id"], "--tenant", "tenant-a"]),
            "qea",
        )
        assert qea["qea"]["job_id"] == result["job_id"]
        assert qea["qea"]["evidence"] == "actual_local"
        assert qea["qea"]["provenance"]["contains_circuit_data"] is False
        assert qea["qea"]["provenance"]["contains_secrets"] is False
        assert qea["qea"]["record_id"] == qea["qea"]["record_hash"]
        assert qea["reconciliation"]["reserved_matches_job"] is True
        assert qea["reconciliation"]["actual_matches_ledger"] is True
        checks.append("qea")

        exact = assert_ok(
            run(["--json", "estimate", str(prep), "--observable", "ZZ", "--seed", "7"]),
            "estimate-exact",
        )
        expectation = exact["outcome"]["result"]["expectation"]
        assert expectation["exact"] is True
        assert abs(expectation["value"] - 1.0) < 1e-12
        assert expectation["stop_reason"] == "exact"
        adaptive = assert_ok(
            run(
                [
                    "--json",
                    "estimate",
                    str(prep),
                    "--observable",
                    "XX",
                    "--abs-error",
                    "0.2",
                    "--confidence",
                    "0.9",
                    "--max-shots",
                    "2048",
                    "--seed",
                    "9",
                ]
            ),
            "estimate-adaptive",
        )
        adaptive_expectation = adaptive["outcome"]["result"]["expectation"]
        assert adaptive_expectation["interval"] is not None
        assert adaptive_expectation["stop_reason"] in {"target_reached", "max_shots_reached"}
        fixed = assert_ok(
            run(["--json", "estimate", str(prep), "--observable", "ZZ", "--shots", "512"]),
            "estimate-fixed",
        )
        assert fixed["outcome"]["result"]["expectation"]["stop_reason"] == "fixed_n"
        checks.append("estimates")

        statevector = assert_ok(
            run(["--json", "--no-store", "run", str(prep), "--statevector", "--seed", "3"]),
            "statevector",
        )
        assert statevector["outcome"]["result"]["kind"] == "state_vector"
        assert len(statevector["outcome"]["result"]["state_vector"]["amplitudes"]) == 4
        checks.append("statevector")

        invalid = temp / "invalid.qasm"
        invalid.write_text('OPENQASM 3.0;\ninclude "/etc/passwd";\n', encoding="utf-8")
        assert_error(run(["--json", "analyze", str(invalid)]), "unsupported-include", 3, "unsupported")
        bad_syntax = temp / "bad.qasm"
        bad_syntax.write_text("OPENQASM 3.0; qubit q; h q[2];\n", encoding="utf-8")
        assert_error(run(["--json", "analyze", str(bad_syntax)]), "bad-index", 2, "invalid_input")
        no_measure = temp / "no_measure.qasm"
        no_measure.write_text("OPENQASM 3.0; qubit[1] q; h q[0];\n", encoding="utf-8")
        assert_error(run(["--json", "run", str(no_measure)]), "missing-measurement", 2, "invalid_input")
        assert_error(
            run(["--json", "--no-store", "run", str(bell), "--shots", "100", "--max-shots", "10"]),
            "shot-budget",
            4,
            "budget",
        )
        assert_error(
            run(["--json", "run", str(bell), "--mode", "hardware"]),
            "hardware-no-backend",
            8,
            "backend_unavailable",
        )
        assert_error(
            run(["--json", "--store", str(store), "jobs", "get", "../escape"]),
            "job-id-traversal",
            2,
            "invalid_input",
        )
        checks.append("typed-errors")

        blocked = run(
            ["--json", "--no-store", "run", str(bell), "--shots", "100", "--seed", "1"],
            env={"HTTP_PROXY": "http://127.0.0.1:9", "HTTPS_PROXY": "http://127.0.0.1:9"},
        )
        assert_ok(blocked, "offline-local-run")
        checks.append("no-network-local")

        assistant = assert_ok(run(["--json", "backends", "list"]), "backends")
        assert any(entry["capabilities"]["id"] == "local-statevector" for entry in assistant["backends"])
        assert any(not entry["available"] for entry in assistant["optional"])
        checks.append("backends")

    print(json.dumps({"ok": True, "checks": checks, "binary": str(BINARY)}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
