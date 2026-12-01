#!/usr/bin/env python3
"""Offline SDK-transport interception wrapper for the provider bridge.

This script does not replace the adapters. It imports the real
``qrt_providers.bridge`` and installs monkeypatches only at the official SDK
transport boundary (QiskitRuntimeService/SamplerV2 or Braket AwsSession/
AwsQuantumTask/boto3.Session). The bridge still validates the request, builds
real Qiskit/Braket objects, normalizes real result containers and writes the
durable attempt journal.

Every invocation is labeled ``intercepted_offline`` so no result can be mistaken
for a hardware measurement. No socket is opened.
"""

from __future__ import annotations

import io
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(ROOT / "python"))

os.environ["QRT_PROVIDER_TRANSPORT"] = "intercepted_offline"

MODE = os.environ.get("QRT_INTERCEPT_MODE", "success")
SHOTS = int(os.environ.get("QRT_INTERCEPT_SHOTS", "20"))
CLBITS = int(os.environ.get("QRT_INTERCEPT_CLBITS", "2"))
QUBITS = int(os.environ.get("QRT_INTERCEPT_QUBITS", "2"))
REGISTER = os.environ.get("QRT_INTERCEPT_REGISTER", "c")
JOB_ID = os.environ.get("QRT_INTERCEPT_JOB_ID", "intercept-ibm-job-0001")
TASK_ARN = os.environ.get(
    "QRT_INTERCEPT_TASK_ARN",
    "arn:aws:braket:us-east-1:000000000000:quantum-task/intercept-offline-1",
)
BUCKET = os.environ.get("QRT_INTERCEPT_BUCKET", "")
PREFIX = os.environ.get("QRT_INTERCEPT_PREFIX", "")
USAGE_MICROUSD = os.environ.get("QRT_INTERCEPT_USAGE_MICROUSD")
STATUS = os.environ.get("QRT_INTERCEPT_STATUS", "DONE")
STATUS_FILE = os.environ.get("QRT_INTERCEPT_STATUS_FILE")
IBM_DEVICE_COUNT = int(os.environ.get("QRT_INTERCEPT_IBM_DEVICE_COUNT", "2"))
BRAKET_DEVICE_COUNT = int(os.environ.get("QRT_INTERCEPT_BRAKET_DEVICE_COUNT", "2"))
DEVICE_STATUS = os.environ.get("QRT_INTERCEPT_DEVICE_STATUS", "ONLINE")
MALFORMED_DISCOVERY = os.environ.get("QRT_INTERCEPT_MALFORMED_DISCOVERY") == "1"

_CANCELLED = {"value": False}


def _status(default: str) -> str:
    if STATUS_FILE:
        try:
            value = Path(STATUS_FILE).read_text(encoding="utf-8").strip()
        except OSError:
            value = ""
        if value:
            return value
    return default


def _write_status(value: str) -> None:
    if STATUS_FILE:
        Path(STATUS_FILE).write_text(value + "\n", encoding="utf-8")


def _bell_rows(shots: int, width: int) -> list[list[bool]]:
    rows = []
    for index in range(shots):
        bit = index % 2 == 1
        rows.append([bit] * width)
    return rows


def _ibm_patches():
    from qiskit.primitives.containers import (
        BitArray,
        DataBin,
        PrimitiveResult,
        PubResult,
    )

    class FakeJob:
        def __init__(self):
            self._status = STATUS
            self._cancelled = False

        def job_id(self):
            if MODE == "no_id":
                return ""
            return JOB_ID

        def status(self):
            if self._cancelled or _CANCELLED["value"]:
                return "CANCELLED"
            if MODE == "failed":
                return "ERROR"
            value = _status("RUNNING" if MODE == "running" else self._status)
            if value == "DONE":
                return "DONE"
            return value

        def result(self):
            rows = _bell_rows(SHOTS, CLBITS)
            if MODE == "malformed_result":
                rows = rows[:-1]
            bitarray = BitArray.from_bool_array(rows)
            data = DataBin(**{REGISTER: bitarray}, metadata={"shots": SHOTS})
            return PrimitiveResult([PubResult(data)], metadata={})

        def usage(self):
            if USAGE_MICROUSD is None:
                raise RuntimeError("usage unavailable")
            return {"billing_microusd": int(USAGE_MICROUSD)}

        def cancel(self):
            self._cancelled = True
            _CANCELLED["value"] = True
            _write_status("CANCELLED")

        def error_message(self):
            return None

    class FakeSampler:
        def __init__(self, mode=None, options=None):
            self.mode = mode
            self.options = options

        def run(self, pubs, shots=None):
            if MODE == "lost_ack":
                raise TimeoutError("simulated lost IBM acknowledgement")
            return FakeJob()

    class FakeProperties:
        last_update_date = "2026-12-01T00:00:00Z"

    class FakeStatus:
        def __init__(self):
            self.operational = DEVICE_STATUS.upper() in {"ONLINE", "AVAILABLE"}
            self.pending_jobs = 3

    class FakeBackend:
        def __init__(self, index):
            self.name = f"ibm-discovery-{index}"
            self.num_qubits = 5
            self.operation_names = ["cx", "h", "id", "measure", "reset", "rz", "sx", "x"]
            self.target = None

        def status(self):
            return FakeStatus()

        def configuration(self):
            return {
                "n_qubits": self.num_qubits,
                "max_shots": 100_000,
                "basis_gates": ["cx", "id", "rz", "sx", "x"],
                "coupling_map": [[0, 1], [1, 2], [2, 3], [3, 4]],
            }

        def properties(self):
            return FakeProperties()

    class FakeService:
        def __init__(self, **kwargs):
            self.kwargs = kwargs

        def backend(self, name):
            return {"name": name}

        def job(self, job_id):
            return FakeJob()

        def backends(self):
            return [FakeBackend(index) for index in range(IBM_DEVICE_COUNT)]

    import qiskit_ibm_runtime

    qiskit_ibm_runtime.QiskitRuntimeService = FakeService
    qiskit_ibm_runtime.SamplerV2 = FakeSampler


def _braket_result_payload():
    from braket.ir.openqasm import Program
    from braket.schema_common import BraketSchemaHeader
    from braket.task_result import GateModelTaskResult, TaskMetadata

    width = QUBITS
    measurements = []
    for index in range(SHOTS):
        bit = index % 2
        measurements.append([bit] * width)
    return GateModelTaskResult(
        braketSchemaHeader=BraketSchemaHeader(
            name="braket.task_result.gate_model_task_result", version="1"
        ),
        taskMetadata=TaskMetadata(
            id=TASK_ARN,
            shots=SHOTS,
            deviceId="arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            createdAt="2026-11-29T00:00:00.000Z",
            endedAt="2026-11-29T00:00:01.000Z",
            status="COMPLETED",
        ),
        measurements=measurements,
        measuredQubits=list(range(width)),
        additionalMetadata={"action": Program(source="OPENQASM 3.0;\nqubit[1] q;\n")},
    ).json()


def _braket_patches():
    from botocore.response import StreamingBody
    from botocore.exceptions import EndpointConnectionError

    class FakeS3:
        def get_object(self, Bucket=None, Key=None):
            payload = _braket_result_payload()
            encoded = payload.encode("utf-8")
            return {
                "Body": StreamingBody(io.BytesIO(encoded), len(encoded)),
                "ContentLength": len(encoded),
            }

    class FakeSession:
        def __init__(self, *args, **kwargs):
            self.s3_client = FakeS3()

        def create_quantum_task(self, **kwargs):
            if MODE == "ambiguous":
                raise EndpointConnectionError(endpoint_url="https://braket.invalid")
            if MODE == "throttle":
                from botocore.exceptions import ClientError

                raise ClientError(
                    {"Error": {"Code": "ThrottlingException", "Message": "slow down"}},
                    "CreateQuantumTask",
                )
            return TASK_ARN

    class FakeTask:
        def __init__(self, task_arn, session):
            self.task_arn = task_arn
            self.session = session
            self._cancelled = False

        def metadata(self):
            status = _status("RUNNING" if MODE == "running" else STATUS)
            if status == "DONE":
                status = "COMPLETED"
            if self._cancelled or _CANCELLED["value"]:
                status = "CANCELLED"
            return {
                "quantumTaskArn": self.task_arn,
                "status": status,
                "outputS3Bucket": BUCKET,
                "outputS3Directory": PREFIX + "/task-result",
                "deviceArn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                "deviceParameters": json.dumps({"qubitCount": QUBITS}),
                "createdAt": "2026-11-29T00:00:00.000Z",
                "shots": SHOTS,
            }

        def cancel(self):
            self._cancelled = True
            _CANCELLED["value"] = True
            _write_status("CANCELLED")

    class FakeBraketClient:
        def search_devices(self, maxResults=100, nextToken=None):
            devices = []
            for index in range(BRAKET_DEVICE_COUNT):
                devices.append(
                    {
                        "deviceArn": (
                            f"arn:aws:braket:us-east-1::device/qpu/fixture/discovery-{index}"
                        ),
                        "deviceName": f"braket-discovery-{index}",
                        "deviceType": "QPU",
                        "deviceStatus": DEVICE_STATUS,
                        "providerName": "fixture-provider",
                    }
                )
            return {"devices": devices}

        def get_device(self, deviceArn=None):
            index = str(deviceArn).rsplit("-", 1)[-1]
            capabilities = {
                "action": {
                    "openqasm": {
                        "supportedOperations": [
                            "h",
                            "x",
                            "rz",
                            "cnot",
                        ]
                    },
                    "paradigm": {"qubitCount": 5},
                },
                "paradigm": {"qubitCount": 5},
            }
            return {
                "deviceArn": deviceArn,
                "deviceName": f"braket-discovery-{index}",
                "deviceType": "QPU",
                "deviceStatus": DEVICE_STATUS,
                "providerName": "fixture-provider",
                "deviceCapabilities": (
                    "{malformed" if MALFORMED_DISCOVERY else json.dumps(capabilities)
                ),
                "deviceQueueInfo": [{"queueSize": "SHORT"}],
            }

    class FakeBotoSession:
        def __init__(self, *args, **kwargs):
            pass

        def client(self, service_name, **kwargs):
            return FakeBraketClient()

    import boto3
    import braket.aws

    boto3.Session = FakeBotoSession
    braket.aws.AwsSession = FakeSession
    braket.aws.AwsQuantumTask = FakeTask


class _ReplayStdin:
    """Replay the already-consumed wire request to the real bridge."""

    def __init__(self, payload: bytes) -> None:
        self.buffer = io.BytesIO(payload)


def main() -> int:
    raw = sys.stdin.buffer.read()
    provider = None
    try:
        provider = json.loads(raw.decode("utf-8")).get("provider")
    except Exception:  # noqa: BLE001 - bridge will produce the typed error
        pass
    if provider == "ibm-quantum":
        _ibm_patches()
    elif provider == "aws-braket":
        _braket_patches()
    else:
        _ibm_patches()
        _braket_patches()
    sys.stdin = _ReplayStdin(raw)
    from qrt_providers.bridge import main as bridge_main

    return bridge_main()


if __name__ == "__main__":
    raise SystemExit(main())
