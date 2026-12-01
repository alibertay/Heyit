#!/usr/bin/env python3
"""HR12-HR15 common lifecycle tests: CLI, HTTP and SDK on the same runtime.

All provider traffic is intercepted at the real SDK transport boundary by
``tests/providers/intercept_bridge.py``. No credential, socket, paid job or
cloud write is used. Results are labelled simulation and never hardware.
"""

from __future__ import annotations

import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
PYTHON = Path(sys.executable)
BRIDGE_WRAPPER = ROOT / "tests" / "providers" / "intercept_bridge.py"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
RELEASED_SDK = ROOT / "target" / "release" / ("_qrt.dll" if os.name == "nt" else "lib_qrt.so")
SDK_DIR = ROOT / "target" / "py-sdk"
REPORTS = ROOT / "artifacts" / "reports"
FIXTURES = ROOT / "tests" / "providers" / "fixtures"
BELL_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""


def artifact_dir() -> Path:
    directory = ROOT / "artifacts" / "tmp" / "hr14-runtime"
    directory.mkdir(parents=True, exist_ok=True)
    return directory


def request_id(prefix: str) -> str:
    return f"{prefix}-{int(time.time() * 1000)}-{os.getpid()}"


def write_fixture(directory: Path, provider: str) -> Path:
    source = (
        FIXTURES / "ibm_target_5q.json"
        if provider == "ibm-quantum"
        else FIXTURES / "braket_qpu_device.json"
    )
    fixture = json.loads(source.read_text(encoding="utf-8"))
    fixture["cost"] = {
        "fixed_microusd": 10,
        "per_shot_microusd": 2,
        "source": "hr14_dated_offline_test_quote",
        "quoted_unix": int(time.time()),
    }
    fixture["queue"] = {
        "known": True,
        "estimate_seconds": 0.5,
        "source": "hr14_offline_test_queue",
    }
    path = directory / f"{provider}-fixture-{os.getpid()}.json"
    path.write_text(json.dumps(fixture), encoding="utf-8")
    return path


def write_config(directory: Path, provider: str, fixture: Path, budget: int = 100_000) -> Path:
    if provider == "ibm-quantum":
        entry = {
            "id": "ibm-quantum",
            "enabled": True,
            "live": True,
            "credential_ref": "env:QRT_HR14_IBM_TOKEN",
            "device": "offline-ibm-5q-line-fixture",
            "device_allowlist": ["offline-ibm-5q-line-fixture"],
            "offline_fixture": str(fixture),
            "snapshot_ttl_seconds": 86400,
        }
    else:
        entry = {
            "id": "aws-braket",
            "enabled": True,
            "live": True,
            "credential_ref": "env:QRT_HR14_AWS_PROFILE",
            "region": "us-east-1",
            "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            "device_allowlist": ["arn:aws:braket:us-east-1::device/qpu/fixture/offline"],
            "s3_bucket": "qrt-hr14-test-bucket",
            "s3_prefix": "qrt/hr14",
            "offline_fixture": str(fixture),
            "snapshot_ttl_seconds": 86400,
        }
    path = directory / f"providers-{provider}-{os.getpid()}.json"
    path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "allow_live_qpu": True,
                "provider_budget_microusd": budget,
                "providers": [entry],
            }
        ),
        encoding="utf-8",
    )
    return path


def write_admission(directory: Path, provider: str, tenant: str = "tenant-hr14") -> Path:
    device = (
        "offline-ibm-5q-line-fixture"
        if provider == "ibm-quantum"
        else "arn:aws:braket:us-east-1::device/qpu/fixture/offline"
    )
    credential = (
        "env:QRT_HR14_IBM_TOKEN"
        if provider == "ibm-quantum"
        else "env:QRT_HR14_AWS_PROFILE"
    )
    path = directory / f"admission-{provider}-{request_id('adm')}.json"
    path.write_text(
        json.dumps(
            {
                "schema_version": 1,
                "admission_id": f"adm-hr14-{provider}",
                "tenant": tenant,
                "provider": provider,
                "device_allowlist": [device],
                "scope": "hardware",
                "consent": True,
                "max_cost_microusd": 50_000,
                "currency": "USD",
                "expires_unix": int(time.time()) + 3600,
                "credential_ref": credential,
                "allow_retry": False,
                "allow_failover": False,
                "bound_request_fingerprint": None,
                "max_quote_age_seconds": 3600,
            }
        ),
        encoding="utf-8",
    )
    return path


def provider_env(
    config: Path,
    *,
    status: str = "DONE",
    mode: str = "success",
    status_file: Path | None = None,
    usage: str | None = "50",
) -> dict[str, str]:
    environment = os.environ.copy()
    environment["QRT_PROVIDER_BRIDGE"] = str(BRIDGE_WRAPPER)
    environment["QRT_PROVIDERS_PYTHON"] = str(PYTHON)
    environment["QRT_PROVIDERS_CONFIG"] = str(config)
    environment["QRT_HR14_IBM_TOKEN"] = "dummy-not-a-secret"
    environment["QRT_HR14_AWS_PROFILE"] = "dummy-profile-not-a-secret"
    environment["QRT_PROVIDER_TRANSPORT"] = "intercepted_offline"
    environment["QRT_INTERCEPT_MODE"] = mode
    environment["QRT_INTERCEPT_STATUS"] = status
    environment["QRT_INTERCEPT_SHOTS"] = "20"
    environment["QRT_INTERCEPT_CLBITS"] = "2"
    environment["QRT_INTERCEPT_QUBITS"] = "2"
    environment["QRT_INTERCEPT_REGISTER"] = "c"
    environment["QRT_INTERCEPT_BUCKET"] = "qrt-hr14-test-bucket"
    environment["QRT_INTERCEPT_PREFIX"] = "qrt/hr14"
    if usage is None:
        environment.pop("QRT_INTERCEPT_USAGE_MICROUSD", None)
    else:
        environment["QRT_INTERCEPT_USAGE_MICROUSD"] = usage
    if status_file is not None:
        environment["QRT_INTERCEPT_STATUS_FILE"] = str(status_file)
    else:
        environment.pop("QRT_INTERCEPT_STATUS_FILE", None)
    environment["PYTHONPATH"] = str(ROOT / "python")
    return environment


def run_cli(args: list[str], environment: dict[str, str], timeout: int = 240):
    completed = subprocess.run(
        [str(BINARY), "--json", *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=timeout,
        env=environment,
    )
    document = json.loads(completed.stdout) if completed.stdout.strip() else None
    return completed.returncode, document, completed.stderr


def run_request_args(
    config: Path,
    admission: Path,
    state_dir: Path,
    provider: str,
) -> list[str]:
    return [
        "--store",
        str(state_dir.parent / "jobs.sqlite"),
        "run",
        str(ROOT / "examples" / "bell.qasm"),
        "--mode",
        "hardware",
        "--backend",
        f"provider-{provider}",
        "--shots",
        "20",
        "--seed",
        "7",
        "--max-provider-cost-usd",
        "0.05",
        "--backend-option",
        f"provider_authorization={admission}",
        "--backend-option",
        f"provider_config={config}",
        "--backend-option",
        f"provider_state_dir={state_dir}",
    ]


class CliLifecycleTests(unittest.TestCase):
    def test_cli_ibm_submit_poll_result_and_active_cancel(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        directory = Path(tempfile.mkdtemp(prefix="qrt-hr14-cli-", dir=str(artifact_dir())))
        provider = "ibm-quantum"
        fixture = write_fixture(directory, provider)
        config = write_config(directory, provider, fixture)
        admission = write_admission(directory, provider)
        state_dir = directory / "attempts"
        environment = provider_env(config)
        code, document, stderr = run_cli(
            run_request_args(config, admission, state_dir, provider), environment
        )
        self.assertEqual(code, 0, stderr)
        data = document["data"]
        self.assertEqual(data["outcome"]["provenance"]["mode"], "ideal_simulation")
        self.assertTrue(
            any("intercepted SDK" in note for note in data["outcome"]["provenance"]["notes"])
        )
        counts = data["outcome"]["result"]["counts"]
        self.assertEqual(counts["shots"], 20)
        self.assertTrue(set(counts["counts"]) <= {"00", "11"})
        job_id = data["job_id"]
        self.assertTrue(job_id)

        code, document, stderr = run_cli(
            ["--store", str(directory / "jobs.sqlite"), "provider", "poll", job_id],
            environment,
        )
        self.assertEqual(code, 0, stderr)
        self.assertEqual(document["data"]["status"], "LATE_PROVIDER_RESULT_OBSERVED")
        self.assertTrue(document["data"]["late_result"])

        code, document, stderr = run_cli(
            ["--store", str(directory / "jobs.sqlite"), "provider", "result", job_id],
            environment,
        )
        self.assertEqual(code, 0, stderr)
        self.assertEqual(document["data"]["job"]["state"], "succeeded")
        self.assertIsNotNone(document["data"]["job"]["result"])

        code, document, stderr = run_cli(
            ["--store", str(directory / "jobs.sqlite"), "provider", "cancel", job_id],
            environment,
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(document["error"]["kind"], "invalid_input")

        # Active cancellation through a second logical job.
        status_file = directory / "status.txt"
        running_env = provider_env(config, mode="running", status_file=status_file)
        active_dir = directory / "active"
        active_dir.mkdir()
        process = subprocess.Popen(
            [
                str(BINARY),
                "--json",
                *run_request_args(config, admission, active_dir / "attempts", provider),
            ],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env=running_env,
        )
        active_job = None
        journal_path = active_dir / "attempts" / "provider_attempts.json"
        deadline = time.time() + 90
        while time.time() < deadline:
            code, document, _ = run_cli(
                ["--store", str(active_dir / "jobs.sqlite"), "jobs", "list"], running_env
            )
            if code == 0 and document["data"]:
                active_job = document["data"][0]["id"]
                if journal_path.is_file():
                    journal = json.loads(journal_path.read_text(encoding="utf-8"))
                    if any(
                        entry.get("external_id")
                        for entry in journal.get("attempts", {}).values()
                    ):
                        break
            time.sleep(0.2)
        self.assertIsNotNone(active_job)
        code, document, stderr = run_cli(
            ["--store", str(active_dir / "jobs.sqlite"), "provider", "cancel", active_job],
            running_env,
        )
        self.assertEqual(code, 0, stderr)
        self.assertEqual(document["data"]["status"], "CANCELLED")
        try:
            process.wait(timeout=60)
        except subprocess.TimeoutExpired:
            process.kill()
            self.fail("cancelled CLI run did not finish")
        code, document, _ = run_cli(
            ["--store", str(active_dir / "jobs.sqlite"), "jobs", "get", active_job],
            running_env,
        )
        self.assertEqual(code, 0)
        self.assertEqual(document["data"]["state"], "cancelled")
        with sqlite3.connect(active_dir / "jobs.sqlite") as connection:
            row = connection.execute(
                "SELECT state FROM provider_budget WHERE job_id = ?", (active_job,)
            ).fetchone()
        self.assertIsNotNone(row)
        self.assertIn(row[0], {"reserved", "uncertain"})
        shutil.rmtree(directory, ignore_errors=True)


class HttpLifecycleTests(unittest.TestCase):
    def test_http_ibm_submit_poll_result_on_same_runtime(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        directory = Path(tempfile.mkdtemp(prefix="qrt-hr14-http-", dir=str(artifact_dir())))
        provider = "ibm-quantum"
        fixture = write_fixture(directory, provider)
        config = write_config(directory, provider, fixture)
        admission = write_admission(directory, provider)
        state_dir = directory / "attempts"
        environment = provider_env(config)
        sock = socket.socket()
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
        sock.close()
        process = subprocess.Popen(
            [
                str(BINARY),
                "--store",
                str(directory / "jobs.sqlite"),
                "serve",
                "--listen",
                f"127.0.0.1:{port}",
                "--workers",
                "1",
                "--json",
            ],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env=environment,
        )
        try:
            deadline = time.time() + 30
            while time.time() < deadline:
                if process.poll() is not None:
                    self.fail(process.stderr.read()[-2000:])
                try:
                    with urllib.request.urlopen(
                        f"http://127.0.0.1:{port}/healthz", timeout=2
                    ) as response:
                        if response.status == 200:
                            break
                except Exception:  # noqa: BLE001
                    time.sleep(0.1)
            body = json.dumps(
                {
                    "qasm": BELL_QASM,
                    "shots": 20,
                    "seed": 7,
                    "backend": f"provider-{provider}",
                    "mode": "hardware",
                    "max_provider_cost_microusd": 50_000,
                    "backend_options": {
                        "provider_authorization": str(admission),
                        "provider_config": str(config),
                        "provider_state_dir": str(state_dir),
                    },
                }
            ).encode()
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/v1/jobs",
                data=body,
                method="POST",
                headers={"Content-Type": "application/json"},
            )
            with urllib.request.urlopen(request, timeout=60) as response:
                submitted = json.loads(response.read())
            self.assertTrue(submitted["ok"], submitted)
            job_id = submitted["data"]["job_id"]
            deadline = time.time() + 120
            record = None
            while time.time() < deadline:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/v1/jobs/{job_id}", timeout=10
                ) as response:
                    record = json.loads(response.read())["data"]
                if record["state"] in {"succeeded", "failed", "cancelled", "timed_out", "reconciled"}:
                    break
                time.sleep(0.1)
            self.assertEqual(record["state"], "succeeded")
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/v1/providers/jobs/{job_id}/result", timeout=60
            ) as response:
                provider_result = json.loads(response.read())
            self.assertTrue(provider_result["ok"])
            self.assertTrue(provider_result["data"]["reconcile"]["late_result"])
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/v1/jobs/{job_id}/result", timeout=30
            ) as response:
                result = json.loads(response.read())
            self.assertTrue(result["ok"])
            self.assertEqual(result["data"]["result"]["kind"], "counts")
            cancel_request = urllib.request.Request(
                f"http://127.0.0.1:{port}/v1/providers/jobs/{job_id}/cancel",
                data=b"",
                method="POST",
            )
            try:
                urllib.request.urlopen(cancel_request, timeout=10)
                self.fail("terminal job cancellation should be refused")
            except urllib.error.HTTPError as error:
                payload = json.loads(error.read())
                self.assertFalse(payload["ok"])
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
            shutil.rmtree(directory, ignore_errors=True)


class SdkLifecycleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not RELEASED_SDK.exists():
            return
        package = SDK_DIR / "qrt"
        package.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / "python" / "qrt" / "__init__.py", package / "__init__.py")
        shutil.copy2(ROOT / "python" / "qrt" / "__init__.pyi", package / "__init__.pyi")
        shutil.copy2(ROOT / "python" / "qrt" / "qiskit.py", package / "qiskit.py")
        shutil.copy2(ROOT / "python" / "qrt" / "py.typed", package / "py.typed")
        suffix = ".pyd" if os.name == "nt" else ".so"
        shutil.copy2(RELEASED_SDK, package / f"_qrt{suffix}")

    def test_sdk_ibm_submit_poll_result_same_runtime(self):
        if not RELEASED_SDK.exists():
            self.skipTest("build qrt-python with --features python --release first")
        directory = Path(tempfile.mkdtemp(prefix="qrt-hr14-sdk-", dir=str(artifact_dir())))
        provider = "ibm-quantum"
        fixture = write_fixture(directory, provider)
        config = write_config(directory, provider, fixture)
        admission = write_admission(directory, provider)
        state_dir = directory / "attempts"
        environment = provider_env(config)
        environment["PYTHONPATH"] = os.pathsep.join(
            [str(SDK_DIR), str(ROOT / "python")]
        )
        script = f"""
import json
import qrt

runtime = qrt.Runtime.with_store({str(directory / "jobs.sqlite")!r})
policy = qrt.Policy(mode="hardware", max_provider_cost_usd="0.05")
circuit = qrt.Circuit.from_qasm({BELL_QASM!r})
options = {{
    "provider_authorization": {str(admission)!r},
    "provider_config": {str(config)!r},
    "provider_state_dir": {str(state_dir)!r},
}}
job_id = runtime.submit(circuit, shots=20, seed=7, policy=policy, backend_options=options)
record = runtime.wait_job(job_id, timeout_seconds=120)
poll = runtime.provider_reconcile(job_id)
result = runtime.provider_result(job_id)
print(json.dumps({{
    "job_id": job_id,
    "record": record,
    "poll": poll,
    "result": result,
}}))
runtime.close()
"""
        completed = subprocess.run(
            [str(PYTHON), "-c", script],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=300,
            env=environment,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr[-4000:])
        payload = json.loads(completed.stdout.strip().splitlines()[-1])
        self.assertEqual(payload["record"]["state"], "succeeded")
        self.assertEqual(payload["poll"]["status"], "LATE_PROVIDER_RESULT_OBSERVED")
        self.assertTrue(payload["poll"]["late_result"])
        self.assertEqual(payload["result"]["job"]["state"], "succeeded")
        self.assertEqual(
            payload["result"]["job"]["result"]["provenance"]["mode"], "ideal_simulation"
        )
        shutil.rmtree(directory, ignore_errors=True)


class RouterProviderSelectionTests(unittest.TestCase):
    def test_router_selects_and_executes_intercepted_provider_without_manual_backend(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        for provider in ("ibm-quantum", "aws-braket"):
            directory = Path(
                tempfile.mkdtemp(prefix=f"qrt-hr17-router-{provider}-", dir=str(artifact_dir()))
            )
            try:
                fixture = write_fixture(directory, provider)
                config = write_config(directory, provider, fixture)
                admission = write_admission(directory, provider)
                state_dir = directory / "attempts"
                environment = provider_env(config)
                code, document, stderr = run_cli(
                    [
                        "plan",
                        str(ROOT / "examples" / "bell.qasm"),
                        "--mode",
                        "hardware",
                        "--scope",
                        "qpu-only",
                        "--objective",
                        "min-cost",
                        "--shots",
                        "20",
                        "--seed",
                        "7",
                        "--max-provider-cost-usd",
                        "0.05",
                    ],
                    environment,
                )
                self.assertEqual(code, 0, stderr)
                plan = document["data"]["plan"]
                self.assertEqual(plan["backend"], f"provider-{provider}")
                self.assertFalse(plan["manual_selection"])
                self.assertEqual(plan["scope"], "qpu_only")
                self.assertEqual(plan["objective"], "min_cost")
                self.assertTrue(plan["decision_trace"])
                self.assertIn(f"provider-{provider}", plan["frontier"])
                code, document, stderr = run_cli(
                    [
                        "--store",
                        str(directory / "jobs.sqlite"),
                        "run",
                        str(ROOT / "examples" / "bell.qasm"),
                        "--mode",
                        "hardware",
                        "--scope",
                        "qpu-only",
                        "--objective",
                        "min-cost",
                        "--shots",
                        "20",
                        "--seed",
                        "7",
                        "--max-provider-cost-usd",
                        "0.05",
                        "--backend-option",
                        f"provider_authorization={admission}",
                        "--backend-option",
                        f"provider_config={config}",
                        "--backend-option",
                        f"provider_state_dir={state_dir}",
                    ],
                    environment,
                )
                self.assertEqual(code, 0, stderr[-3000:])
                data = document["data"]
                self.assertEqual(
                    data["outcome"]["provenance"]["selected_backend"],
                    f"provider-{provider}",
                )
                self.assertEqual(data["plan"]["backend"], f"provider-{provider}")
                self.assertFalse(data["plan"]["manual_selection"])
                self.assertEqual(data["outcome"]["provenance"]["mode"], "ideal_simulation")
                self.assertTrue(
                    any("intercepted SDK" in note for note in data["outcome"]["provenance"]["notes"])
                )
            finally:
                shutil.rmtree(directory, ignore_errors=True)

def main() -> int:
    started = time.time()
    result = unittest.main(exit=False, verbosity=2)
    failures = len(result.result.failures) + len(result.result.errors)
    skipped = len(result.result.skipped)
    report = {
        "ok": failures == 0,
        "suite": "providers-runtime-hr12-hr15",
        "tests_run": result.result.testsRun,
        "failures": failures,
        "skipped": [str(test) for test, _ in result.result.skipped],
        "skip_count": skipped,
        "duration_seconds": round(time.time() - started, 2),
        "python": sys.version.split()[0],
        "checks": [
            "cli-generic-provider-submit-poll-result-cancel",
            "http-generic-provider-submit-poll-result",
            "sdk-generic-provider-submit-poll-result",
            "intercepted-real-sdk-transport",
            "no-hardware-provenance-for-offline-fixture",
            "cancel-not-proof-of-no-bill",
            "router-selects-intercepted-provider-without-manual-backend",
        ],
        "network_used": False,
        "live_calls_made": False,
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    (REPORTS / "providers_runtime_tests.json").write_text(
        json.dumps(report, indent=2), encoding="utf-8"
    )
    print(json.dumps(report, indent=2))
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
