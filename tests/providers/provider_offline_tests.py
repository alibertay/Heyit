#!/usr/bin/env python3
"""Offline provider bridge tests for Q11-Q18.

These tests use the pinned tool Python (Qiskit 2.6.2, Aer 0.18.4,
qiskit-ibm-runtime 0.52.1, Braket 1.128.2, botocore). No provider
authentication, network request, cloud write or credential value is used.
"""

from __future__ import annotations

import io
import json
import os
import subprocess
import sys
import tempfile
import time
import datetime
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
PYTHON = Path(sys.executable)
BRIDGE = ROOT / "python" / "qrt_providers" / "bridge.py"
FIXTURES = ROOT / "tests" / "providers" / "fixtures"
IBM_FIXTURE = FIXTURES / "ibm_target_5q.json"
BRAKET_QPU_FIXTURE = FIXTURES / "braket_qpu_device.json"
BRAKET_SIM_FIXTURE = FIXTURES / "braket_simulator_device.json"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
REPORTS = ROOT / "artifacts" / "reports"

sys.path.insert(0, str(ROOT / "python"))

from qrt_providers import protocol  # noqa: E402
from qrt_providers import conformance, ibm_adapter, braket_adapter  # noqa: E402
from qrt_providers.cost import decide_cost  # noqa: E402
from qrt_providers.state import AttemptStore  # noqa: E402

BELL_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""

BELL_5_QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[5] q;
bit[5] c;
h q[0];
cx q[0], q[3];
c[0] = measure q[0];
c[1] = measure q[1];
c[2] = measure q[2];
c[3] = measure q[3];
c[4] = measure q[4];
"""

BELL_5_LOCAL_QASM = BELL_5_QASM.replace("cx q[0], q[3];", "cx q[0], q[1];")


def bell_circuit(num_qubits: int = 2, qasm: str = BELL_QASM, cx_target: int = 1) -> dict:
    return {
        "qasm": qasm,
        "num_qubits": num_qubits,
        "num_clbits": num_qubits,
        "measurements": [[index, index] for index in range(num_qubits)],
        "operations": [
            {"name": "h", "qubits": [0]},
            {"name": "cx", "qubits": [0, cx_target]},
        ],
        "bindings": {},
    }


def request(command: str, provider: str, **extra) -> dict:
    document = {
        "protocol_version": 1,
        "request_id": f"req-test-{command}-{int(time.time() * 1000) % 1000000}",
        "command": command,
        "provider": provider,
        "timeout_seconds": 600,
    }
    document.update(extra)
    return document


def run_bridge(document: dict, python: Path | None = None, env_extra: dict | None = None):
    environment = os.environ.copy()
    environment["PYTHONIOENCODING"] = "utf-8"
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    if env_extra:
        environment.update(env_extra)
    completed = subprocess.run(
        [str(python or PYTHON), str(BRIDGE)],
        input=json.dumps(document).encode("utf-8"),
        capture_output=True,
        timeout=600,
        env=environment,
        cwd=str(ROOT),
    )
    stdout = completed.stdout.decode("utf-8", "replace")
    stderr = completed.stderr.decode("utf-8", "replace")
    reply = json.loads(stdout) if stdout.strip() else None
    if reply is not None:
        try:
            protocol.validate_request(document)
        except protocol.ProtocolError:
            expected_id = None
        else:
            expected_id = document["request_id"]
        protocol.validate_reply(reply, expected_id)
    return completed.returncode, reply, stdout, stderr


def write_provider_config(directory: Path, providers: list[dict]) -> Path:
    path = directory / "providers.json"
    path.write_text(
        json.dumps({"schema_version": 1, "allow_live_qpu": False, "providers": providers}),
        encoding="utf-8",
    )
    return path


def sdk_available() -> bool:
    try:
        import qiskit  # noqa: F401
        import qiskit_ibm_runtime  # noqa: F401
        import braket  # noqa: F401
        import boto3  # noqa: F401

        return True
    except Exception:  # noqa: BLE001
        return False


class Q11ProtocolTests(unittest.TestCase):
    def test_valid_request_roundtrip_and_doctor(self):
        document = request(
            "doctor",
            "ibm-quantum",
            credential={"env_var": "QRT_TEST_IBM_CREDENTIAL"},
        )
        code, reply, _, _ = run_bridge(document)
        self.assertEqual(code, 0)
        assert reply is not None and reply["ok"] is True
        self.assertEqual(reply["protocol_version"], 1)
        self.assertFalse(reply["data"]["auth_attempted"])
        self.assertFalse(reply["data"]["network_attempted"])
        self.assertEqual(
            reply["data"]["credential_reference"], "env:QRT_TEST_IBM_CREDENTIAL"
        )

    def test_unknown_fields_and_bad_enums_rejected(self):
        base = request("doctor", "ibm-quantum")
        cases = []
        bad = dict(base)
        bad["mystery"] = True
        cases.append(bad)
        bad = dict(base)
        bad["protocol_version"] = 2
        cases.append(bad)
        bad = dict(base)
        bad["provider"] = "not-a-provider"
        cases.append(bad)
        bad = dict(base)
        bad["command"] = "launch-missiles"
        cases.append(bad)
        bad = dict(base)
        bad["credential"] = {"env_var": "QRT_TEST", "value": "secret"}
        cases.append(bad)
        bad = dict(base)
        bad["credential"] = {"env_var": "bad-name", "token": "x"}
        cases.append(bad)
        for case in cases:
            code, reply, _, _ = run_bridge(case)
            self.assertEqual(code, 0)
            assert reply is not None
            self.assertFalse(reply["ok"], case)
            self.assertIn(
                reply["error"]["code"],
                {"INVALID_REQUEST", "PROTOCOL_VIOLATION"},
            )

    def test_secret_bearing_field_names_are_rejected(self):
        for key in ("token", "api_key", "secret", "password", "private_key"):
            document = request("doctor", "ibm-quantum")
            document[key] = "must-not-be-accepted"
            code, reply, _, _ = run_bridge(document)
            self.assertEqual(code, 0)
            assert reply is not None
            self.assertFalse(reply["ok"])
            self.assertEqual(reply["error"]["code"], "INVALID_REQUEST")

    def test_bad_sizes_rejected(self):
        document = request("plan", "ibm-quantum")
        document["fixture"] = {"path": "x", "kind": "ibm-target"}
        circuit = bell_circuit()
        circuit["qasm"] = "OPENQASM 3.0;\n" + ("x" * (protocol.MAX_QASM_BYTES + 1))
        document["circuit"] = circuit
        code, reply, _, _ = run_bridge(document)
        self.assertEqual(code, 0)
        assert reply is not None
        self.assertFalse(reply["ok"])
        self.assertEqual(reply["error"]["code"], "INVALID_REQUEST")

    def test_hostile_replies_rejected(self):
        valid = {
            "protocol_version": 1,
            "request_id": "req-test-hostile-1",
            "ok": True,
            "provider": "ibm-quantum",
            "command": "doctor",
            "data": {"a": 1},
            "error": None,
        }
        protocol.validate_reply(valid, "req-test-hostile-1")
        cases = []
        extra = dict(valid)
        extra["extra"] = True
        cases.append(extra)
        bad = dict(valid)
        bad["protocol_version"] = 999
        cases.append(bad)
        bad = dict(valid)
        bad["request_id"] = "different-request"
        cases.append(bad)
        bad = dict(valid)
        bad["ok"] = False
        cases.append(bad)
        bad = dict(valid)
        bad["error"] = {"code": "INVALID_REQUEST"}
        cases.append(bad)
        for case in cases:
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_reply(case, "req-test-hostile-1")

    def test_redaction_removes_credential_values_and_tokens(self):
        os.environ["QRT_TEST_REDACTION_TOKEN"] = "super-secret-value-1234"
        try:
            text = protocol.redact_text(
                "env super-secret-value-1234 Authorization: Bearer abcdefghijklmnop"
                " AKIAIOSFODNN7EXAMPLE",
                ["QRT_TEST_REDACTION_TOKEN"],
            )
            self.assertNotIn("super-secret-value-1234", text)
            self.assertNotIn("abcdefghijklmnop", text)
            self.assertNotIn("AKIAIOSFODNN7EXAMPLE", text)
        finally:
            os.environ.pop("QRT_TEST_REDACTION_TOKEN", None)

    def test_credential_isolation_in_subprocess(self):
        secret = "dummy-not-a-real-secret-value-42"
        document = request(
            "doctor",
            "aws-braket",
            credential={"env_var": "QRT_TEST_AWS_CREDENTIAL"},
        )
        code, reply, stdout, stderr = run_bridge(
            document, env_extra={"QRT_TEST_AWS_CREDENTIAL": secret}
        )
        self.assertEqual(code, 0)
        assert reply is not None and reply["ok"]
        self.assertNotIn(secret, stdout)
        self.assertNotIn(secret, stderr)
        self.assertEqual(
            reply["data"]["credential_reference"], "env:QRT_TEST_AWS_CREDENTIAL"
        )
        self.assertNotIn("env:", json.dumps(reply["data"]["sdk"]))

    def test_real_sdk_symbols_and_versions_are_pinned(self):
        self.assertTrue(sdk_available())
        import inspect

        import braket
        import qiskit
        import qiskit_aer
        import qiskit_ibm_runtime
        from braket.aws import AwsQuantumTask, AwsSession
        from braket.circuits import Circuit
        from braket.devices import LocalSimulator
        from braket.ir.openqasm import Program
        from qiskit import transpile
        from qiskit.qasm3 import dumps, loads
        from qiskit.transpiler import Target
        from qiskit_ibm_runtime import QiskitRuntimeService, SamplerV2

        self.assertGreaterEqual(tuple(int(x) for x in qiskit.__version__.split(".")), (2, 6, 2))
        self.assertGreaterEqual(
            tuple(int(x) for x in qiskit_aer.__version__.split(".")), (0, 18, 4)
        )
        self.assertGreaterEqual(
            tuple(int(x) for x in qiskit_ibm_runtime.__version__.split(".")), (0, 52, 1)
        )
        self.assertTrue(callable(Target.from_configuration))
        self.assertTrue(callable(transpile))
        self.assertTrue(callable(loads) and callable(dumps))
        self.assertTrue(callable(QiskitRuntimeService))
        self.assertTrue(callable(SamplerV2))
        self.assertIn("mode", inspect.signature(SamplerV2.__init__).parameters)
        self.assertIn("pubs", inspect.signature(SamplerV2.run).parameters)
        self.assertTrue(callable(Circuit.from_ir))
        self.assertTrue(callable(LocalSimulator))
        self.assertTrue(callable(AwsSession))
        self.assertTrue(callable(AwsQuantumTask.create))
        self.assertTrue(callable(Program))
        source = inspect.getsource(AwsSession.create_quantum_task)
        self.assertNotIn("clientToken", source)
        import boto3

        client = boto3.client(
            "braket",
            region_name="us-east-1",
            aws_access_key_id="dummy",
            aws_secret_access_key="dummy-not-a-secret",
        )
        service_model = client.meta.service_model
        self.assertIn(
            "clientToken",
            service_model.operation_model("CreateQuantumTask").input_shape.members,
        )
        self.assertRegex(
            braket_adapter.deterministic_client_token("att-test-9", "fingerprint-9"),
            r"^[A-Za-z0-9-]{8,64}$",
        )


class Q12IbmDiscoveryTests(unittest.TestCase):
    def test_target_fixture_builds_real_target_and_capabilities(self):
        from qiskit.transpiler import Target

        target, fixture = ibm_adapter.load_target(str(IBM_FIXTURE))
        self.assertIsInstance(target, Target)
        self.assertEqual(fixture["num_qubits"], 5)
        self.assertIn("cx", target.operation_names)
        self.assertIn("measure", target.operation_names)
        caps = ibm_adapter.capabilities(str(IBM_FIXTURE))
        self.assertEqual(caps["device_kind"], "qpu")
        self.assertEqual(caps["connectivity"], "line")
        self.assertIn("cx", caps["gates"])
        self.assertIn("h", caps["gates"])
        self.assertEqual(caps["cost"]["fixed_microusd"], None)
        self.assertEqual(caps["cost"]["per_shot_microusd"], None)
        self.assertEqual(caps["sdk"]["versions"]["qiskit"], "2.6.2")

    def test_transpile_layout_and_register_mapping_exact(self):
        circuit = {
            "qasm": """OPENQASM 3.0;
include "stdgates.inc";
qubit[5] q;
bit[3] c;
h q[0];
cx q[0], q[4];
rx(0.25) q[2];
c[0] = measure q[1];
c[1] = measure q[0];
c[2] = measure q[4];
""",
            "num_qubits": 5,
            "num_clbits": 3,
            "measurements": [[1, 0], [0, 1], [4, 2]],
            "operations": [
                {"name": "h", "qubits": [0]},
                {"name": "cx", "qubits": [0, 4]},
                {"name": "rx", "qubits": [2], "angle": 0.25},
            ],
            "bindings": {},
        }
        plan = ibm_adapter.plan(
            str(IBM_FIXTURE), circuit, 100, 11, {"max_cost_microusd": 0, "allow_unknown": True}
        )
        self.assertEqual(plan["registers"]["cregs"], [["c", 3]])
        self.assertTrue(set(plan["isa_operations"]) <= {"id", "rz", "sx", "x", "cx", "measure"})
        inverse = plan["layout"]["inverse_physical_to_virtual"]
        self.assertTrue(inverse)
        self.assertEqual(
            plan["cost"]["status"], "UNKNOWN"
        )  # unknown is not treated as zero

    def test_parameter_binding_exact_and_missing_binding_rejected(self):
        qasm = """OPENQASM 3.0;
include "stdgates.inc";
input float theta;
qubit[2] q;
bit[2] c;
ry(theta) q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""
        circuit = {
            "qasm": qasm,
            "num_qubits": 2,
            "num_clbits": 2,
            "measurements": [[0, 0], [1, 1]],
            "operations": [
                {"name": "ry", "qubits": [0], "angle": 0.5},
                {"name": "cx", "qubits": [0, 1]},
            ],
            "bindings": {"theta": 0.5},
        }
        plan = ibm_adapter.plan(
            str(IBM_FIXTURE), circuit, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
        )
        self.assertEqual(plan["parameters"], [])
        circuit["bindings"] = {}
        with self.assertRaises(protocol.ProtocolError) as caught:
            ibm_adapter.plan(
                str(IBM_FIXTURE), circuit, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
            )
        self.assertEqual(caught.exception.code, protocol.UNSUPPORTED)

    def test_unsupported_features_rejected(self):
        base = {
            "num_qubits": 2,
            "num_clbits": 2,
            "measurements": [[0, 0], [1, 1]],
            "operations": [{"name": "h", "qubits": [0]}],
            "bindings": {},
        }
        reset = dict(base)
        reset["qasm"] = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
reset q[0];
h q[0];
c[0] = measure q[0];
c[1] = measure q[1];
"""
        with self.assertRaises(protocol.ProtocolError) as caught:
            ibm_adapter.plan(
                str(IBM_FIXTURE), reset, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
            )
        self.assertEqual(caught.exception.code, protocol.UNSUPPORTED)

        mid = dict(base)
        mid["qasm"] = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
c[0] = measure q[0];
h q[1];
c[1] = measure q[1];
"""
        mid["measurements"] = [[0, 0], [1, 1]]
        mid["operations"] = [
            {"name": "h", "qubits": [0]},
            {"name": "h", "qubits": [1]},
        ]
        with self.assertRaises(protocol.ProtocolError) as caught:
            ibm_adapter.plan(
                str(IBM_FIXTURE), mid, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
            )
        self.assertEqual(caught.exception.code, protocol.UNSUPPORTED)

        wrong_width = dict(base)
        wrong_width["qasm"] = BELL_QASM
        wrong_width["num_qubits"] = 3
        wrong_width["num_clbits"] = 2
        wrong_width["measurements"] = [[0, 0], [1, 1]]
        with self.assertRaises(protocol.ProtocolError):
            ibm_adapter.plan(
                str(IBM_FIXTURE),
                wrong_width,
                10,
                1,
                {"max_cost_microusd": 0, "allow_unknown": True},
            )

    def test_measurement_mapping_mismatch_rejected(self):
        circuit = bell_circuit()
        circuit["measurements"] = [[1, 0], [0, 1]]
        with self.assertRaises(protocol.ProtocolError):
            ibm_adapter.plan(
                str(IBM_FIXTURE), circuit, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
            )


class Q13IbmLifecycleTests(unittest.TestCase):
    def _fake_result(self):
        from qiskit.primitives.containers import BitArray, DataBin, PrimitiveResult, PubResult

        bitarray = BitArray.from_bool_array(
            [
                [False, False, False, False, False],
                [False, False, False, False, False],
                [True, False, False, False, True],
                [True, False, False, False, True],
            ]
        )
        return PrimitiveResult(
            [PubResult(DataBin(c=bitarray), metadata={"shots": 4})], metadata={}
        )

    def test_submit_poll_cancel_result_usage_with_injected_boundary(self):
        result = self._fake_result()

        class FakeJob:
            def __init__(self):
                self.cancelled = False

            def job_id(self):
                return "offline-ibm-job-0001"

            def status(self):
                return "DONE"

            def result(self):
                return result

            def usage(self):
                raise RuntimeError("usage unavailable")

            def cancel(self):
                self.cancelled = True

            def error_message(self):
                return None

        class FakeService:
            def __init__(self):
                self.job_record = FakeJob()

            def backend(self, name):
                return {"name": name}

            def job(self, job_id):
                assert job_id == "offline-ibm-job-0001"
                return self.job_record

        class RecordingBoundary(ibm_adapter.IbmRuntimeBoundary):
            def __init__(self):
                self.calls = []
                self.service = FakeService()

            def create_service(self, credential_env, channel, instance, region):
                self.calls.append(("create_service", credential_env))
                return self.service

            def get_backend(self, service, device):
                self.calls.append(("get_backend", device))
                return service.backend(device)

            def create_sampler(self, backend, options):
                self.calls.append(("create_sampler", options))

                class FakeSampler:
                    def __init__(self, job):
                        self.job = job

                    def run(self, pubs, shots=None):
                        self.calls = pubs, shots
                        return self.job

                return FakeSampler(self.service.job_record)

            def get_job(self, service, job_id):
                self.calls.append(("get_job", job_id))
                return service.job(job_id)

        circuit = bell_circuit(5, BELL_5_QASM, 3)
        boundary = RecordingBoundary()
        with tempfile.TemporaryDirectory(prefix="qrt-ibm-life-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            store = AttemptStore(temp)
            store.begin("att-ibm-life-1", "ibm-quantum", "fingerprint-life", None)
            decision = {
                "status": "KNOWN",
                "reservation_microusd": 100,
                "estimated_microusd": 100,
                "billable": True,
                "reason": "test fixture",
            }
            authorization = {
                "armed": True,
                "allow_live": True,
                "owner": "test-owner",
                "device_allowlist": ["offline-ibm-5q-line-fixture"],
                "max_cost_microusd": 1000,
            }
            submitted = ibm_adapter.submit(
                str(IBM_FIXTURE),
                circuit,
                shots=4,
                seed=1,
                device_name="offline-ibm-5q-line-fixture",
                authorization=authorization,
                credential_env="QRT_TEST_IBM_TOKEN",
                config={},
                cost_decision=decision,
                boundary=boundary,
                attempt_store=store,
                attempt_id="att-ibm-life-1",
            )
            self.assertEqual(submitted["job_id"], "offline-ibm-job-0001")
            self.assertEqual(store.get("att-ibm-life-1")["state"], "submitted")
            self.assertEqual(
                ibm_adapter.map_status("DONE"), ("COMPLETED", True)
            )
            self.assertEqual(
                ibm_adapter.map_status("PARTIALLY_COMPLETED"), ("PARTIAL", True)
            )
            self.assertEqual(ibm_adapter.map_status("UNKNOWN_VENDOR_STATE")[0], "UNKNOWN")
            self.assertEqual(ibm_adapter.usage(boundary.service.job_record)["status"], "UNKNOWN")
            job = boundary.get_job(boundary.service, "offline-ibm-job-0001")
            self.assertEqual(job.status(), "DONE")
            cancelled = ibm_adapter.cancel_job(
                boundary, boundary.service, "offline-ibm-job-0001"
            )
            self.assertTrue(cancelled["cancel_requested"])
            self.assertEqual(cancelled["status"], "COMPLETED")
            fetched = ibm_adapter.fetch_result(
                str(IBM_FIXTURE),
                boundary,
                boundary.service,
                "offline-ibm-job-0001",
                circuit,
                4,
                1,
            )
            self.assertEqual(fetched["status"], "COMPLETED")
            self.assertEqual(fetched["counts"]["shots"], 4)
            self.assertEqual(fetched["counts"]["num_bits"], 5)
            self.assertEqual(fetched["usage"]["status"], "UNKNOWN")

    def test_sampler_v2_bitarray_result_normalization(self):
        from qiskit import qasm3
        from qiskit.primitives.containers import BitArray, DataBin, PrimitiveResult, PubResult

        bitarray = BitArray.from_bool_array(
            [
                [False, False, False, False, False],
                [False, False, False, False, False],
                [False, True, False, False, True],
                [False, True, False, False, True],
            ]
        )
        result = PrimitiveResult(
            [PubResult(DataBin(c=bitarray), metadata={"shots": 4})], metadata={}
        )
        isa = qasm3.loads(BELL_5_QASM)
        counts = ibm_adapter._normalize_ibm_counts(
            result, bell_circuit(5, BELL_5_QASM, 3), 4, isa
        )
        self.assertEqual(counts["counts"], {"00000": 2, "01001": 2})
        self.assertEqual(counts["num_bits"], 5)

    def test_production_boundary_reaches_patched_sdk_symbols(self):
        from unittest import mock

        class FakeJob:
            def job_id(self):
                return "offline-patched-job-0001"

            def status(self):
                return "QUEUED"

        class FakeSampler:
            constructed = []

            def __init__(self, mode=None, options=None):
                self.mode = mode
                self.options = options
                FakeSampler.constructed.append(self)

            def run(self, pubs, shots=None):
                assert shots == 7
                assert len(pubs) == 1
                return FakeJob()

        class FakeService:
            constructed = []

            def __init__(self, **kwargs):
                self.kwargs = kwargs
                FakeService.constructed.append(self)

            def backend(self, name):
                return {"backend": name}

        circuit = bell_circuit()
        decision = {
            "status": "KNOWN",
            "reservation_microusd": 10,
            "estimated_microusd": 10,
            "billable": True,
            "reason": "test fixture",
        }
        authorization = {
            "armed": True,
            "allow_live": True,
            "owner": "test-owner",
            "device_allowlist": ["offline-ibm-5q-line-fixture"],
            "max_cost_microusd": 100,
        }
        os.environ["QRT_TEST_IBM_PATCH_TOKEN"] = "dummy-not-a-secret"
        try:
            with mock.patch("qiskit_ibm_runtime.QiskitRuntimeService", FakeService), mock.patch(
                "qiskit_ibm_runtime.SamplerV2", FakeSampler
            ):
                submitted = ibm_adapter.submit(
                    str(IBM_FIXTURE),
                    circuit,
                    shots=7,
                    seed=2,
                    device_name="offline-ibm-5q-line-fixture",
                    authorization=authorization,
                    credential_env="QRT_TEST_IBM_PATCH_TOKEN",
                    config={"channel": "ibm_quantum_platform"},
                    cost_decision=decision,
                    attempt_id="att-patched-1",
                )
        finally:
            os.environ.pop("QRT_TEST_IBM_PATCH_TOKEN", None)
        self.assertEqual(submitted["job_id"], "offline-patched-job-0001")
        self.assertEqual(len(FakeService.constructed), 1)
        self.assertEqual(FakeSampler.constructed[0].mode, {"backend": "offline-ibm-5q-line-fixture"})
        self.assertIn("token", FakeService.constructed[0].kwargs)

    def test_lost_ack_and_timeout_are_never_retried(self):
        class ExplodingSampler:
            def __init__(self):
                self.calls = 0

            def run(self, pubs, shots=None):
                self.calls += 1
                raise TimeoutError("simulated lost acknowledgement")

        sampler = ExplodingSampler()

        class Boundary(ibm_adapter.IbmRuntimeBoundary):
            def create_service(self, *_args, **_kwargs):
                return object()

            def get_backend(self, *_args):
                return object()

            def create_sampler(self, *_args, **_kwargs):
                return sampler

        decision = {
            "status": "KNOWN",
            "reservation_microusd": 10,
            "estimated_microusd": 10,
            "billable": True,
            "reason": "test fixture",
        }
        authorization = {
            "armed": True,
            "allow_live": True,
            "owner": "owner",
            "device_allowlist": ["offline-ibm-5q-line-fixture"],
            "max_cost_microusd": 100,
        }
        with tempfile.TemporaryDirectory(prefix="qrt-ibm-lost-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            store = AttemptStore(temp)
            store.begin("att-ibm-lost-1", "ibm-quantum", "fingerprint-lost", None)
            with self.assertRaises(protocol.ProtocolError) as caught:
                ibm_adapter.submit(
                    str(IBM_FIXTURE),
                    bell_circuit(5, BELL_5_QASM, 3),
                    5,
                    1,
                    "offline-ibm-5q-line-fixture",
                    authorization,
                    "QRT_TEST_IBM_LOST",
                    {},
                    decision,
                    boundary=Boundary(),
                    attempt_store=store,
                    attempt_id="att-ibm-lost-1",
                )
            self.assertEqual(caught.exception.code, "SUBMISSION_UNKNOWN")
            self.assertEqual(sampler.calls, 1)
            self.assertEqual(store.get("att-ibm-lost-1")["state"], "submission_unknown")

    def test_expired_or_missing_credentials_are_typed(self):
        from unittest import mock

        boundary = ibm_adapter.IbmRuntimeBoundary()
        os.environ.pop("QRT_TEST_IBM_EXPIRED", None)
        with self.assertRaises(protocol.ProtocolError) as caught:
            boundary.create_service("QRT_TEST_IBM_EXPIRED", None, None, None)
        self.assertEqual(caught.exception.code, "AUTH_REQUIRED")

        class ExpiredService:
            def __init__(self, **kwargs):
                raise RuntimeError("token expired")

        os.environ["QRT_TEST_IBM_EXPIRED"] = "dummy-not-a-secret"
        try:
            with mock.patch("qiskit_ibm_runtime.QiskitRuntimeService", ExpiredService):
                with self.assertRaises(protocol.ProtocolError) as caught:
                    boundary.create_service("QRT_TEST_IBM_EXPIRED", None, None, None)
            self.assertEqual(caught.exception.code, "PROVIDER_AUTH_FAILED")
        finally:
            os.environ.pop("QRT_TEST_IBM_EXPIRED", None)

    def test_bridge_refuses_resubmission_of_unknown_attempt(self):
        import qrt_providers.bridge as bridge

        class FakeAdapter:
            def capabilities(self, _fixture):
                return {
                    "cost": {
                        "fixed_microusd": 1,
                        "per_shot_microusd": 0,
                        "source": "test",
                        "quoted_unix": int(time.time()),
                    }
                }

            def submit(self, *_args, **_kwargs):
                raise AssertionError("ambiguous attempt must not be submitted again")

        original_adapter = bridge._adapter
        bridge._adapter = lambda provider: FakeAdapter()
        try:
            with tempfile.TemporaryDirectory(prefix="qrt-bridge-unknown-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
                store = AttemptStore(temp)
                store.begin("att-existing-1", "aws-braket", "fingerprint", "qrt-abcdefghijkl")
                store.update("att-existing-1", state="submission_unknown")
                document = request(
                    "submit",
                    "aws-braket",
                    fixture={"path": str(BRAKET_QPU_FIXTURE), "kind": "braket-device"},
                    circuit=bell_circuit(),
                    shots=10,
                    authorization={
                        "armed": True,
                        "allow_live": True,
                        "owner": "owner",
                        "device_allowlist": [
                            "arn:aws:braket:us-east-1::device/qpu/fixture/offline"
                        ],
                        "max_cost_microusd": 1000,
                    },
                    cost={"max_cost_microusd": 1000, "allow_unknown": False},
                    credential={"env_var": "QRT_TEST_AWS_PROFILE"},
                    device={
                        "arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                        "region": "us-east-1",
                        "s3_bucket": "qrt-test-bucket",
                        "s3_prefix": "qrt/offline",
                    },
                    state_dir=temp,
                    attempt={"attempt_id": "att-existing-1"},
                )
                with self.assertRaises(protocol.ProtocolError) as caught:
                    bridge.dispatch(protocol.validate_request(document))
                self.assertEqual(caught.exception.code, "SUBMISSION_UNKNOWN")
        finally:
            bridge._adapter = original_adapter


class Q14BraketDiscoveryTests(unittest.TestCase):
    def test_capabilities_and_qpu_simulator_distinction(self):
        qpu = braket_adapter.capabilities(str(BRAKET_QPU_FIXTURE))
        simulator = braket_adapter.capabilities(str(BRAKET_SIM_FIXTURE))
        self.assertEqual(qpu["device_kind"], "qpu")
        self.assertEqual(simulator["device_kind"], "simulator")
        self.assertIn("cx", qpu["gates"])
        self.assertEqual(qpu["connectivity"], "graph")
        self.assertEqual(qpu["cost"]["fixed_microusd"], None)

    def test_real_circuit_and_program_objects(self):
        from braket.circuits import Circuit
        from braket.ir.openqasm import Program

        circuit = bell_circuit()
        built = braket_adapter.build_circuit(circuit)
        self.assertIsInstance(built, Circuit)
        self.assertEqual(built.qubit_count, 2)
        self.assertEqual(
            [
                int(qubit)
                for instruction in built.instructions
                if instruction.operator.name == "Measure"
                for qubit in instruction.target
            ],
            [0, 1],
        )
        program = braket_adapter.program(circuit)
        self.assertIsInstance(program, Program)
        self.assertIn("c[0] = measure q[0]", program.source)
        self.assertIn("cnot q[0], q[1]", program.source)

    def test_local_simulator_parity_and_output_ordering(self):
        result = braket_adapter.run_offline(
            str(BRAKET_QPU_FIXTURE),
            bell_circuit(),
            200,
            5,
            {"max_cost_microusd": 0, "allow_unknown": True},
        )
        counts = result["counts"]
        self.assertEqual(counts["shots"], 200)
        self.assertTrue(set(counts["counts"]) <= {"00", "11"})
        self.assertEqual(list(counts["counts"]), sorted(counts["counts"]))

        # Reversed measurement mapping: x on q0, c0 reads q1 and c1 reads q0.
        reversed_circuit = {
            "qasm": """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
x q[0];
c[0] = measure q[1];
c[1] = measure q[0];
""",
            "num_qubits": 2,
            "num_clbits": 2,
            "measurements": [[1, 0], [0, 1]],
            "operations": [{"name": "x", "qubits": [0]}],
            "bindings": {},
        }
        result = braket_adapter.run_offline(
            str(BRAKET_QPU_FIXTURE),
            reversed_circuit,
            25,
            5,
            {"max_cost_microusd": 0, "allow_unknown": True},
        )
        self.assertEqual(result["counts"]["counts"], {"10": 25})

    def test_no_default_s3_creation_and_unsupported_gate_rejected(self):
        self.assertFalse(hasattr(braket_adapter, "create_bucket"))
        self.assertFalse(hasattr(braket_adapter, "AwsDevice"))
        bad = bell_circuit()
        bad["operations"] = [{"name": "cp", "qubits": [0, 1], "angle": 0.1}]
        bad["measurements"] = [[0, 0], [1, 1]]
        bad["qasm"] = """OPENQASM 3.0;
qubit[2] q;
bit[2] c;
cp(0.1) q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""
        fixture = json.loads(BRAKET_QPU_FIXTURE.read_text(encoding="utf-8"))
        fixture["supported_operations"] = ["h", "x", "cnot"]
        with tempfile.TemporaryDirectory(prefix="qrt-braket-cap-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "device.json"
            path.write_text(json.dumps(fixture), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError) as caught:
                braket_adapter.plan(
                    str(path), bad, 10, 1, {"max_cost_microusd": 0, "allow_unknown": True}
                )
            self.assertEqual(caught.exception.code, protocol.UNSUPPORTED)


class Q15BraketTaskTests(unittest.TestCase):
    def _cost_known(self):
        return {
            "status": "KNOWN",
            "reservation_microusd": 100,
            "estimated_microusd": 100,
            "billable": True,
            "reason": "test fixture",
        }

    def _authorization(self):
        return {
            "armed": True,
            "allow_live": True,
            "owner": "test-owner",
            "device_allowlist": ["arn:aws:braket:us-east-1::device/qpu/fixture/offline"],
            "max_cost_microusd": 1000,
            "region": "us-east-1",
            "s3_bucket": "qrt-test-bucket",
            "s3_prefix": "qrt/offline",
        }

    def _session_with_clients(self):
        import boto3
        from braket.aws import AwsSession
        from botocore.stub import Stubber

        braket_client = boto3.client(
            "braket",
            region_name="us-east-1",
            aws_access_key_id="dummy",
            aws_secret_access_key="dummy-not-a-secret",
        )
        s3_client = boto3.client(
            "s3",
            region_name="us-east-1",
            aws_access_key_id="dummy",
            aws_secret_access_key="dummy-not-a-secret",
        )
        session = AwsSession(braket_client=braket_client)
        session._s3 = s3_client
        return session, braket_client, s3_client, Stubber

    def test_stubbed_create_request_shape_and_explicit_client_token(self):
        from botocore.stub import ANY

        session, braket_client, _s3, Stubber = self._session_with_clients()
        arn = "arn:aws:braket:us-east-1:000000000000:quantum-task/offline-stub-1"
        token = braket_adapter.deterministic_client_token("att-braket-1", "fingerprint-1")
        stubber = Stubber(braket_client)
        stubber.add_response(
            "create_quantum_task",
            {"quantumTaskArn": arn},
            {
                "deviceArn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                "outputS3Bucket": "qrt-test-bucket",
                "outputS3KeyPrefix": "qrt/offline",
                "shots": 10,
                "action": ANY,
                "deviceParameters": ANY,
                "clientToken": token,
            },
        )
        with stubber, tempfile.TemporaryDirectory(
            prefix="qrt-braket-submit-", dir=str(ROOT / "artifacts" / "tmp")
        ) as temp:
            store = AttemptStore(temp)
            store.begin("att-braket-1", "aws-braket", "fingerprint-1", token)
            result = braket_adapter.submit(
                str(BRAKET_QPU_FIXTURE),
                bell_circuit(),
                10,
                2,
                "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                self._authorization(),
                "QRT_TEST_AWS_PROFILE",
                {},
                self._cost_known(),
                session=session,
                attempt_store=store,
                attempt_id="att-braket-1",
                client_token=token,
            )
        stubber.assert_no_pending_responses()
        self.assertEqual(result["task_arn"], arn)
        self.assertEqual(result["client_token"], token)
        self.assertEqual(result["region"], "us-east-1")
        self.assertNotIn("bucket", "".join(result["notes"]).replace("S3 bucket", ""))

    def test_throttle_retries_reuse_the_same_token(self):
        import boto3
        from botocore.exceptions import ClientError

        class FlakySession:
            def __init__(self):
                self.tokens = []

            def create_quantum_task(self, **kwargs):
                self.tokens.append(kwargs["clientToken"])
                if len(self.tokens) == 1:
                    raise ClientError(
                        {"Error": {"Code": "ThrottlingException", "Message": "slow down"}},
                        "CreateQuantumTask",
                    )
                return "arn:aws:braket:us-east-1:000000000000:quantum-task/offline-stub-2"

        session = FlakySession()
        token = braket_adapter.deterministic_client_token("att-braket-2", "fingerprint-2")
        with tempfile.TemporaryDirectory(
            prefix="qrt-braket-throttle-", dir=str(ROOT / "artifacts" / "tmp")
        ) as temp:
            store = AttemptStore(temp)
            store.begin("att-braket-2", "aws-braket", "fingerprint-2", token)
            result = braket_adapter.submit(
                str(BRAKET_QPU_FIXTURE),
                bell_circuit(),
                10,
                2,
                "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                self._authorization(),
                "QRT_TEST_AWS_PROFILE",
                {},
                self._cost_known(),
                session=session,
                attempt_store=store,
                attempt_id="att-braket-2",
                client_token=token,
            )
            self.assertEqual(len(session.tokens), 2)
            self.assertEqual(set(session.tokens), {token})
            self.assertEqual(result["task_arn"].endswith("offline-stub-2"), True)
            self.assertEqual(store.get("att-braket-2")["client_token"], token)

    def test_ambiguous_connection_failure_never_retries_or_mints_token(self):
        from botocore.exceptions import EndpointConnectionError

        class LostSession:
            def __init__(self):
                self.tokens = []

            def create_quantum_task(self, **kwargs):
                self.tokens.append(kwargs["clientToken"])
                raise EndpointConnectionError(endpoint_url="https://braket.invalid")

        session = LostSession()
        token = braket_adapter.deterministic_client_token("att-braket-3", "fingerprint-3")
        with tempfile.TemporaryDirectory(
            prefix="qrt-braket-lost-", dir=str(ROOT / "artifacts" / "tmp")
        ) as temp:
            store = AttemptStore(temp)
            store.begin("att-braket-3", "aws-braket", "fingerprint-3", token)
            with self.assertRaises(protocol.ProtocolError) as caught:
                braket_adapter.submit(
                    str(BRAKET_QPU_FIXTURE),
                    bell_circuit(),
                    10,
                    2,
                    "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                    self._authorization(),
                    "QRT_TEST_AWS_PROFILE",
                    {},
                    self._cost_known(),
                    session=session,
                    attempt_store=store,
                    attempt_id="att-braket-3",
                    client_token=token,
                )
            self.assertEqual(caught.exception.code, "SUBMISSION_UNKNOWN")
            self.assertEqual(session.tokens, [token])
            record = store.get("att-braket-3")
            self.assertEqual(record["state"], "submission_unknown")
            self.assertEqual(record["client_token"], token)
            reopened = AttemptStore(temp).get("att-braket-3")
            self.assertEqual(reopened["state"], "submission_unknown")
            self.assertEqual(reopened["client_token"], token)

    def test_result_parsing_through_actual_aws_quantum_task(self):
        from braket.ir.openqasm import Program
        from braket.schema_common import BraketSchemaHeader
        from braket.task_result import GateModelTaskResult, TaskMetadata
        from botocore.response import StreamingBody
        from botocore.stub import ANY

        session, braket_client, s3_client, Stubber = self._session_with_clients()
        arn = "arn:aws:braket:us-east-1:000000000000:quantum-task/offline-result-1"
        result_payload = GateModelTaskResult(
            braketSchemaHeader=BraketSchemaHeader(
                name="braket.task_result.gate_model_task_result", version="1"
            ),
            taskMetadata=TaskMetadata(
                id=arn,
                shots=4,
                deviceId="arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                createdAt="2026-11-29T00:00:00.000Z",
                endedAt="2026-11-29T00:00:01.000Z",
                status="COMPLETED",
            ),
            measurements=[[0, 0], [0, 0], [1, 1], [1, 1]],
            measuredQubits=[0, 1],
            additionalMetadata={"action": Program(source=BELL_QASM)},
        ).json()
        metadata = {
            "quantumTaskArn": arn,
            "status": "COMPLETED",
            "outputS3Bucket": "qrt-test-bucket",
            "outputS3Directory": "qrt/offline/task-result-1",
            "deviceArn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            "deviceParameters": '{"qubitCount": 2}',
            "createdAt": datetime.datetime(2026, 11, 29, tzinfo=datetime.timezone.utc),
            "shots": 4,
        }
        stubber = Stubber(braket_client)
        stubber.add_response(
            "get_quantum_task",
            metadata,
            {"quantumTaskArn": arn, "additionalAttributeNames": ["QueueInfo"]},
        )
        s3_stubber = Stubber(s3_client)
        s3_stubber.add_response(
            "get_object",
            {
                "Body": StreamingBody(
                    io.BytesIO(result_payload.encode("utf-8")),
                    len(result_payload.encode("utf-8")),
                ),
                "ContentLength": len(result_payload),
            },
            {"Bucket": "qrt-test-bucket", "Key": "qrt/offline/task-result-1/results.json"},
        )
        with stubber, s3_stubber:
            result = braket_adapter.result(
                session,
                arn,
                "qrt-test-bucket",
                "qrt/offline",
                bell_circuit(),
                4,
            )
        self.assertEqual(result["status"], "COMPLETED")
        self.assertEqual(result["counts"]["counts"], {"00": 2, "11": 2})
        stubber.assert_no_pending_responses()
        s3_stubber.assert_no_pending_responses()

    def test_expired_aws_token_classified_as_auth_failure(self):
        from botocore.exceptions import ClientError

        error = ClientError(
            {"Error": {"Code": "ExpiredTokenException", "Message": "expired"}},
            "CreateQuantumTask",
        )
        classified = braket_adapter._classify_client_error(error)
        self.assertEqual(classified.code, "PROVIDER_AUTH_FAILED")
        self.assertFalse(classified.retryable)

    def test_s3_destination_validation_rejects_escape_and_mismatch(self):
        with self.assertRaises(protocol.ProtocolError):
            braket_adapter.validate_s3_destination("qrt-test-bucket", "../escape")
        with self.assertRaises(protocol.ProtocolError):
            braket_adapter.validate_s3_destination("qrt-test-bucket", "/absolute")
        with self.assertRaises(protocol.ProtocolError):
            braket_adapter._validate_metadata(
                {
                    "outputS3Bucket": "other-bucket",
                    "outputS3Directory": "qrt/offline/task",
                },
                "qrt-test-bucket",
                "qrt/offline",
            )
        with self.assertRaises(protocol.ProtocolError):
            braket_adapter._validate_metadata(
                {
                    "outputS3Bucket": "qrt-test-bucket",
                    "outputS3Directory": "other/prefix/task",
                },
                "qrt-test-bucket",
                "qrt/offline",
            )

    def test_cancel_through_actual_task(self):
        session, braket_client, _s3, Stubber = self._session_with_clients()
        arn = "arn:aws:braket:us-east-1:000000000000:quantum-task/offline-cancel-1"
        metadata = {
            "quantumTaskArn": arn,
            "status": "CANCELLED",
            "outputS3Bucket": "qrt-test-bucket",
            "outputS3Directory": "qrt/offline/task-cancel-1",
            "deviceArn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            "deviceParameters": '{"qubitCount": 2}',
            "createdAt": datetime.datetime(2026, 11, 29, tzinfo=datetime.timezone.utc),
            "shots": 10,
        }
        stubber = Stubber(braket_client)
        stubber.add_response(
            "cancel_quantum_task",
            {"quantumTaskArn": arn, "cancellationStatus": "CANCELLED"},
            {"quantumTaskArn": arn},
        )
        stubber.add_response(
            "get_quantum_task",
            metadata,
            {"quantumTaskArn": arn, "additionalAttributeNames": ["QueueInfo"]},
        )
        with stubber:
            result = braket_adapter.cancel(
                session, arn, "qrt-test-bucket", "qrt/offline"
            )
        self.assertTrue(result["cancel_requested"])
        self.assertEqual(result["status"], "CANCELLED")
        stubber.assert_no_pending_responses()


class Q16ConformanceTests(unittest.TestCase):
    def test_conformance_matrix_cost_policy_and_hardware_only(self):
        ibm = conformance.run_offline_conformance(
            "ibm-quantum", str(IBM_FIXTURE), bell_circuit(5, BELL_5_QASM, 3), 30, 7, ibm_adapter
        )
        braket = conformance.run_offline_conformance(
            "aws-braket", str(BRAKET_QPU_FIXTURE), bell_circuit(), 30, 7, braket_adapter
        )
        for report in (ibm, braket):
            self.assertTrue(report["counts_ok"])
            self.assertTrue(report["output_ordering_sorted"])
            self.assertEqual(report["cost_status"], "UNKNOWN")
            self.assertTrue(report["matrix"]["illegal_transition_rejected"])
            self.assertEqual(
                report["matrix"]["faults"]["lost_ack"]["code"], "SUBMISSION_UNKNOWN"
            )
            self.assertEqual(
                report["matrix"]["faults"]["throttled"]["code"], "PROVIDER_THROTTLED"
            )
            self.assertTrue(report["cost_policy"]["unknown_not_zero"]["estimated_microusd"] is None)
            self.assertEqual(report["cost_policy"]["stale"]["status"], "STALE")
        self.assertEqual(ibm["provider"], "ibm-quantum")
        self.assertEqual(braket["provider"], "aws-braket")

    def test_hardware_only_never_simulates_and_unknown_is_not_zero(self):
        with self.assertRaises(protocol.ProtocolError) as caught:
            conformance.hardware_no_simulation("ibm-quantum", True)
        self.assertEqual(caught.exception.code, protocol.NO_SIMULATION)
        conformance.hardware_no_simulation("ibm-quantum", False)
        decision = decide_cost(None, 100, 1_000_000, False, 1_800_000_000)
        self.assertEqual(decision["status"], "UNKNOWN")
        self.assertIsNone(decision["estimated_microusd"])
        self.assertEqual(decision["reservation_microusd"], 0)

    def test_ibm_submission_failure_does_not_fall_back_to_simulation(self):
        from unittest import mock

        class FailingSampler:
            def run(self, pubs, shots=None):
                raise TimeoutError("lost")

        class Boundary(ibm_adapter.IbmRuntimeBoundary):
            def create_service(self, *_args, **_kwargs):
                return object()

            def get_backend(self, *_args):
                return object()

            def create_sampler(self, *_args, **_kwargs):
                return FailingSampler()

        authorization = {
            "armed": True,
            "allow_live": True,
            "owner": "owner",
            "device_allowlist": ["offline-ibm-5q-line-fixture"],
            "max_cost_microusd": 100,
        }
        decision = {
            "status": "KNOWN",
            "reservation_microusd": 10,
            "estimated_microusd": 10,
            "billable": True,
            "reason": "test",
        }
        with mock.patch.object(
            ibm_adapter,
            "run_offline",
            side_effect=AssertionError("hardware-only path must not simulate"),
        ):
            with self.assertRaises(protocol.ProtocolError) as caught:
                ibm_adapter.submit(
                    str(IBM_FIXTURE),
                    bell_circuit(5, BELL_5_QASM, 3),
                    5,
                    1,
                    "offline-ibm-5q-line-fixture",
                    authorization,
                    "QRT_TEST_IBM",
                    {},
                    decision,
                    boundary=Boundary(),
                    attempt_id="att-no-fallback-1",
                )
        self.assertEqual(caught.exception.code, "SUBMISSION_UNKNOWN")


class Q17IntegrationTests(unittest.TestCase):
    def test_cli_doctor_plan_and_offline_run_without_credentials(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        with tempfile.TemporaryDirectory(prefix="qrt-provider-cli-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            temp = Path(temp)
            config = write_provider_config(
                temp,
                [
                    {
                        "id": "ibm-quantum",
                        "enabled": True,
                        "offline_fixture": str(IBM_FIXTURE),
                        "credential_ref": "env:QRT_TEST_IBM_TOKEN",
                    },
                    {
                        "id": "aws-braket",
                        "enabled": True,
                        "offline_fixture": str(BRAKET_QPU_FIXTURE),
                        "credential_ref": "env:QRT_TEST_AWS_PROFILE",
                        "region": "us-east-1",
                        "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                    },
                ],
            )
            environment = os.environ.copy()
            environment.pop("QRT_TEST_IBM_TOKEN", None)
            environment.pop("QRT_TEST_AWS_PROFILE", None)
            doctor = subprocess.run(
                [str(BINARY), "--json", "provider", "doctor", "--config", str(config)],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=180,
                env=environment,
            )
            self.assertEqual(doctor.returncode, 0, doctor.stderr)
            document = json.loads(doctor.stdout)
            self.assertTrue(document["ok"])
            states = {entry["id"]: entry for entry in document["data"]}
            self.assertEqual(states["ibm-quantum"]["state"], "OFFLINE_CONTRACT_VERIFIED")
            self.assertFalse(states["ibm-quantum"]["credential_present"])
            self.assertFalse(states["ibm-quantum"]["live_verified"])

            plan = subprocess.run(
                [
                    str(BINARY),
                    "--json",
                    "provider",
                    "plan",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--provider",
                    "ibm-quantum",
                    "--config",
                    str(config),
                    "--shots",
                    "25",
                ],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=180,
                env=environment,
            )
            self.assertEqual(plan.returncode, 0, plan.stderr)
            plan_doc = json.loads(plan.stdout)["data"]
            self.assertEqual(plan_doc["execution"], "dry_run_no_auth_no_network")
            self.assertEqual(plan_doc["cost"]["status"], "UNKNOWN")

            offline = subprocess.run(
                [
                    str(BINARY),
                    "--json",
                    "provider",
                    "run-offline",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--provider",
                    "aws-braket",
                    "--config",
                    str(config),
                    "--shots",
                    "20",
                ],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=180,
                env=environment,
            )
            self.assertEqual(offline.returncode, 0, offline.stderr)
            offline_doc = json.loads(offline.stdout)["data"]
            self.assertEqual(
                offline_doc["offline_result"]["execution"],
                "offline_fixture_simulation_not_hardware",
            )
            self.assertFalse(offline_doc["offline_result"]["hardware_simulation"])

            submit = subprocess.run(
                [
                    str(BINARY),
                    "--json",
                    "provider",
                    "submit",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--provider",
                    "ibm-quantum",
                    "--config",
                    str(config),
                    "--shots",
                    "5",
                ],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=180,
                env=environment,
            )
            self.assertEqual(submit.returncode, 0, submit.stderr)
            submit_doc = json.loads(submit.stdout)["data"]
            self.assertTrue(submit_doc["dry_run"])
            self.assertFalse(submit_doc["live_calls_made"])

    def test_cli_not_configured_is_typed(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        with tempfile.TemporaryDirectory(prefix="qrt-provider-missing-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            temp = Path(temp)
            missing = temp / "missing.json"
            completed = subprocess.run(
                [
                    str(BINARY),
                    "--json",
                    "provider",
                    "plan",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--provider",
                    "ibm-quantum",
                    "--config",
                    str(missing),
                ],
                cwd=str(ROOT),
                capture_output=True,
                text=True,
                encoding="utf-8",
                timeout=120,
            )
            self.assertNotEqual(completed.returncode, 0)
            error = json.loads(completed.stdout)["error"]
            self.assertEqual(error["kind"], "backend_unavailable")
            self.assertEqual(error["details"]["provider_code"], "NOT_CONFIGURED")

    def test_http_provider_status_and_offline_run(self):
        if not BINARY.exists():
            self.skipTest("build the qrt CLI first")
        import socket
        import urllib.error
        import urllib.request

        with tempfile.TemporaryDirectory(prefix="qrt-provider-http-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            temp = Path(temp)
            config = write_provider_config(
                temp,
                [
                    {
                        "id": "ibm-quantum",
                        "enabled": True,
                        "offline_fixture": str(IBM_FIXTURE),
                    }
                ],
            )
            sock = socket.socket()
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
            sock.close()
            environment = os.environ.copy()
            environment["QRT_PROVIDERS_CONFIG"] = str(config)
            process = subprocess.Popen(
                [
                    str(BINARY),
                    "--store",
                    str(temp / "jobs.sqlite"),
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
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/v1/providers", timeout=10
                ) as response:
                    statuses = json.loads(response.read())
                self.assertTrue(statuses["ok"])
                states = {entry["id"]: entry for entry in statuses["data"]["providers"]}
                self.assertEqual(states["ibm-quantum"]["state"], "OFFLINE_CONTRACT_VERIFIED")
                body = json.dumps(
                    {
                        "provider": "ibm-quantum",
                        "qasm": BELL_5_LOCAL_QASM,
                        "shots": 20,
                    }
                ).encode()
                request = urllib.request.Request(
                    f"http://127.0.0.1:{port}/v1/providers/plan",
                    data=body,
                    method="POST",
                    headers={"Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=120) as response:
                    planned = json.loads(response.read())
                self.assertTrue(planned["ok"])
                self.assertEqual(planned["data"]["execution"], "dry_run_no_auth_no_network")
                request = urllib.request.Request(
                    f"http://127.0.0.1:{port}/v1/providers/run-offline",
                    data=body,
                    method="POST",
                    headers={"Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=120) as response:
                    offline = json.loads(response.read())
                self.assertTrue(offline["ok"])
                self.assertEqual(
                    offline["data"]["offline_result"]["execution"],
                    "offline_fixture_simulation_not_hardware",
                )
            finally:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()

    def test_sdk_methods_if_extension_is_installed(self):
        try:
            import qrt
        except Exception:  # noqa: BLE001
            self.skipTest("QRT native extension not installed in this interpreter")
        with tempfile.TemporaryDirectory(prefix="qrt-provider-sdk-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            temp = Path(temp)
            config = write_provider_config(
                temp,
                [
                    {
                        "id": "ibm-quantum",
                        "enabled": True,
                        "offline_fixture": str(IBM_FIXTURE),
                    }
                ],
            )
            runtime = qrt.Runtime.local()
            doctor = runtime.provider_doctor("ibm-quantum", str(config))
            self.assertEqual(doctor["state"], "OFFLINE_CONTRACT_VERIFIED")
            plan = runtime.provider_plan(
                BELL_5_QASM,
                "ibm-quantum",
                str(IBM_FIXTURE),
                str(config),
                shots=10,
                seed=1,
            )
            self.assertEqual(plan["execution"], "dry_run_no_auth_no_network")
            result = runtime.provider_run_offline(
                BELL_5_QASM,
                "ibm-quantum",
                str(IBM_FIXTURE),
                str(config),
                shots=10,
                seed=1,
            )
            self.assertEqual(
                result["offline_result"]["execution"],
                "offline_fixture_simulation_not_hardware",
            )
            self.assertEqual(result["outcome"]["result"]["kind"], "counts")
            runtime.close()


class Q18LiveHarnessTests(unittest.TestCase):
    def test_live_harness_defaults_to_refuse_live(self):
        from qrt_providers import live_certification

        with tempfile.TemporaryDirectory(prefix="qrt-provider-live-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            temp = Path(temp)
            evidence = temp / "evidence.json"
            exit_code = live_certification.main(
                [
                    "--provider",
                    "ibm-quantum",
                    "--phase",
                    "offline",
                    "--fixture",
                    str(IBM_FIXTURE),
                    "--qasm",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--shots",
                    "10",
                    "--evidence",
                    str(evidence),
                ]
            )
            self.assertEqual(exit_code, 0)
            document = json.loads(evidence.read_text(encoding="utf-8"))
            self.assertEqual(document["phase"], "offline")
            self.assertEqual(document["status"], "OFFLINE_DRY_RUN_COMPLETED")
            self.assertFalse(document["safety"]["live_calls_made"])
            self.assertEqual(document["authorization"]["present"], False)

            refused = temp / "refused.json"
            exit_code = live_certification.main(
                [
                    "--provider",
                    "ibm-quantum",
                    "--phase",
                    "submit",
                    "--fixture",
                    str(IBM_FIXTURE),
                    "--qasm",
                    str(ROOT / "examples" / "bell.qasm"),
                    "--authorization",
                    str(temp / "does-not-exist.json"),
                    "--evidence",
                    str(refused),
                ]
            )
            self.assertNotEqual(exit_code, 0)
            document = json.loads(refused.read_text(encoding="utf-8"))
            self.assertEqual(document["status"], "REFUSED")
            self.assertFalse(document["safety"]["live_calls_made"])

    def test_authorization_gate_rejects_missing_credential_and_expiry(self):
        from qrt_providers import live_certification

        with tempfile.TemporaryDirectory(prefix="qrt-provider-auth-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
            path = Path(temp) / "auth.json"
            base = {
                "owner": "owner",
                "credential_env": "QRT_TEST_ABSENT_CREDENTIAL",
                "device_allowlist": ["offline-ibm-5q-line-fixture"],
                "max_cost_microusd": 100,
                "allow_live": False,
                "expires_unix": int(time.time()) + 600,
            }
            path.write_text(json.dumps(base), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                live_certification._load_authorization(str(path))
            base["allow_live"] = True
            path.write_text(json.dumps(base), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                live_certification._load_authorization(str(path))
            os.environ["QRT_TEST_ABSENT_CREDENTIAL"] = "dummy-not-a-secret"
            try:
                loaded = live_certification._load_authorization(str(path))
                self.assertEqual(loaded["credential_env"], "QRT_TEST_ABSENT_CREDENTIAL")
            finally:
                os.environ.pop("QRT_TEST_ABSENT_CREDENTIAL", None)
            base["expires_unix"] = int(time.time()) - 1
            path.write_text(json.dumps(base), encoding="utf-8")
            os.environ["QRT_TEST_ABSENT_CREDENTIAL"] = "dummy-not-a-secret"
            try:
                with self.assertRaises(protocol.ProtocolError):
                    live_certification._load_authorization(str(path))
            finally:
                os.environ.pop("QRT_TEST_ABSENT_CREDENTIAL", None)


def _write_report(name: str, payload: dict) -> None:
    REPORTS.mkdir(parents=True, exist_ok=True)
    (REPORTS / name).write_text(json.dumps(payload, indent=2), encoding="utf-8")


def main() -> int:
    started = time.time()
    result = unittest.main(exit=False, verbosity=2)
    failures = len(result.result.failures) + len(result.result.errors)
    skipped = len(result.result.skipped)
    report = {
        "ok": failures == 0,
        "suite": "providers-q11-q18",
        "tests_run": result.result.testsRun,
        "failures": failures,
        "errors": [
            {"test": str(test), "trace": trace[-2000:]}
            for test, trace in result.result.errors
        ],
        "skipped": [str(test) for test, _ in result.result.skipped],
        "skip_count": skipped,
        "duration_seconds": round(time.time() - started, 2),
        "python": sys.version.split()[0],
        "checks": [
            "protocol-strictness",
            "hostile-replies",
            "credential-isolation",
            "ibm-real-sdk-target-transpile",
            "ibm-lifecycle-interception",
            "braket-real-circuit-local-sim",
            "braket-botocore-stubber-token",
            "conformance-cost-policy",
            "cli-http-sdk-credential-free",
            "live-harness-refusal",
        ],
        "live_calls_made": False,
    }
    _write_report("providers_offline_tests.json", report)
    shared = {
        "ok": failures == 0,
        "suite": "providers-q11-q18",
        "tests_run": result.result.testsRun,
        "failures": failures,
        "live_calls_made": False,
        "network_used": False,
        "python": sys.version.split()[0],
    }
    task_reports = {
        "providers_protocol.json": {
            "task": "Q11",
            "checks": [
                "protocol-version-and-strict-schema",
                "hostile-reply-rejection",
                "credential-env-reference-only",
                "redaction-and-credential-isolation",
                "pinned-real-sdk-symbols",
            ],
        },
        "providers_ibm.json": {
            "task": "Q12, Q13",
            "checks": [
                "real-target-from-configuration",
                "real-qasm3-quantumcircuit",
                "isa-transpile-and-layout",
                "register-clbit-parameter-mapping",
                "unsupported-feature-rejection",
                "sampler-v2-result-normalization",
                "lifecycle-status-usage-unknown",
                "lost-ack-no-retry",
            ],
        },
        "providers_braket.json": {
            "task": "Q14, Q15",
            "checks": [
                "real-braket-circuit-and-program",
                "local-simulator-parity",
                "qpu-vs-simulator-distinction",
                "botocore-stubber-request-shape",
                "explicit-client-token-reuse",
                "ambiguous-submission-no-new-token",
                "s3-prefix-and-result-parsing",
            ],
        },
        "providers_conformance.json": {
            "task": "Q16",
            "checks": [
                "provider-independent-fault-matrix",
                "cost-unknown-stale-exceeded",
                "hardware-only-never-simulates",
                "registered-provider-backend-offline-only",
            ],
        },
        "providers_integration.json": {
            "task": "Q17",
            "checks": [
                "cli-doctor-plan-offline-submit-dry-run",
                "http-status-plan-offline",
                "sdk-provider-methods",
                "not-configured-typed",
                "credential-free-e2e",
            ],
        },
        "providers_live_harness.json": {
            "task": "Q18",
            "checks": [
                "default-refuses-live",
                "authorization-expiry-credential-device-cost-gates",
                "evidence-schema-no-secrets",
                "no-provider-calls-this-run",
            ],
        },
    }
    for name, payload in task_reports.items():
        entry = {**shared, **payload, "offline_verified": failures == 0}
        if name == "providers_integration.json":
            entry["sdk_provider_methods"] = (
                "skipped_not_installed_in_this_interpreter"
                if skipped
                else "verified"
            )
            sdk_evidence = REPORTS / "providers_sdk.json"
            if sdk_evidence.exists():
                entry["sdk_evidence"] = "artifacts/reports/providers_sdk.json"
        _write_report(name, entry)
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())







