"""AWS Braket adapter using the real pinned Braket SDK and AWS client stack.

Discovery and offline simulation use local fixtures and the official local
simulator. Live task creation goes through the actual ``AwsSession`` client
boundary with an explicit, durably stored ``clientToken``; ambiguous transport
failures never generate a fresh token. No bucket is ever created and S3 reads
are restricted to the configured destination prefix.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import time
from typing import Any

from .common import (
    GATE_SET,
    build_gate_only_qasm,
    load_json_fixture,
    normalize_gate_names,
    normalize_provider_counts,
    require_sdk,
)
from .cost import decide_cost
from .protocol import (
    AUTH_REQUIRED,
    AUTHORIZATION_REQUIRED,
    COST_EXCEEDED,
    COST_STALE,
    COST_UNKNOWN,
    DEVICE_NOT_ALLOWED,
    INTERNAL,
    NO_FIXTURE,
    NOT_CONFIGURED,
    PROVIDER_AUTH_FAILED,
    PROVIDER_THROTTLED,
    PROVIDER_TIMEOUT,
    RESULT_MALFORMED,
    SUBMISSION_UNKNOWN,
    UNSUPPORTED,
    ProtocolError,
)

SDK_MODULES = {
    "braket.circuits": "amazon-braket-sdk",
    "braket.devices": "amazon-braket-sdk",
    "braket.aws": "amazon-braket-sdk",
    "braket.ir.openqasm": "amazon-braket-sdk",
}

_TASK_ARN = re.compile(
    r"^arn:aws:braket:[a-z0-9-]+:\d{12}:quantum-task/[A-Za-z0-9-]{1,128}$"
)
_DEVICE_ARN = re.compile(
    r"^arn:aws:braket:[a-z0-9-]+:(?:\d{12})?:device/[A-Za-z0-9-]+/[A-Za-z0-9-]+/[A-Za-z0-9-]+$"
)
_SAFE_BUCKET = re.compile(r"^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$")


def sdk_info() -> dict[str, Any]:
    try:
        from .common import module_installed, sdk_version

        installed = module_installed("braket") and module_installed("boto3")
        return {
            "provider": "aws-braket",
            "installed": installed,
            "versions": {
                "amazon-braket-sdk": sdk_version("amazon-braket-sdk"),
                "amazon-braket-default-simulator": sdk_version(
                    "amazon-braket-default-simulator"
                ),
                "boto3": sdk_version("boto3"),
                "botocore": sdk_version("botocore"),
            },
        }
    except Exception as error:  # noqa: BLE001 - doctor must not crash
        return {
            "provider": "aws-braket",
            "installed": False,
            "versions": {},
            "error": f"{type(error).__name__}: {error}",
        }


def _require_braket() -> None:
    require_sdk(SDK_MODULES)


def load_device(fixture_path: str) -> dict[str, Any]:
    fixture = load_json_fixture(fixture_path)
    if fixture.get("provider") != "aws-braket":
        raise ProtocolError(NOT_CONFIGURED, "fixture is not an AWS Braket device fixture")
    required = ("device_name", "device_arn", "device_type", "region", "max_shots", "cost")
    for key in required:
        if key not in fixture:
            raise ProtocolError(NO_FIXTURE, f"Braket fixture is missing '{key}'")
    if fixture["device_type"] not in ("QPU", "SIMULATOR"):
        raise ProtocolError(NO_FIXTURE, "Braket fixture device_type is invalid")
    if not _DEVICE_ARN.fullmatch(str(fixture["device_arn"])):
        raise ProtocolError(NO_FIXTURE, "Braket fixture device_arn is invalid")
    if not isinstance(fixture["max_shots"], int) or not (1 <= fixture["max_shots"] <= 1_000_000):
        raise ProtocolError(NO_FIXTURE, "Braket fixture max_shots is invalid")
    return fixture


def _device_action(fixture: dict[str, Any]) -> dict[str, Any]:
    capabilities = fixture.get("device_capabilities")
    if isinstance(capabilities, dict):
        action = capabilities.get("action")
        if isinstance(action, dict):
            return action
    return {}


def _supported_operations(fixture: dict[str, Any]) -> list[str]:
    explicit = fixture.get("supported_operations")
    if isinstance(explicit, list) and explicit:
        return [str(item) for item in explicit][:512]
    action = _device_action(fixture)
    for container in (action.get("openqasm"), action.get("openqasm_program_set")):
        if isinstance(container, dict):
            operations = container.get("supportedOperations")
            if isinstance(operations, list) and operations:
                return [str(item) for item in operations][:512]
    # Fixtures without an action block are only usable as clearly labelled
    # offline snapshots; they must state their native basis explicitly.
    raise ProtocolError(NO_FIXTURE, "Braket fixture does not declare supported operations")


def _connectivity(fixture: dict[str, Any]) -> tuple[str, list[list[int]]]:
    explicit = fixture.get("connectivity_graph")
    if isinstance(explicit, dict):
        edges = []
        for source, targets in sorted(explicit.items(), key=lambda item: str(item[0])):
            if not isinstance(targets, list):
                continue
            for target in targets:
                try:
                    source_index = int(source)
                    target_index = int(target)
                except (TypeError, ValueError):
                    raise ProtocolError(NO_FIXTURE, "Braket connectivity graph is malformed")
                edges.append([source_index, target_index])
        return ("graph", edges) if edges else ("full", [])
    action = _device_action(fixture)
    paradigm = action.get("paradigm") if isinstance(action, dict) else None
    connectivity = paradigm.get("connectivity") if isinstance(paradigm, dict) else None
    if isinstance(connectivity, dict):
        if connectivity.get("fullyConnected") is True:
            return "full", []
        graph = connectivity.get("connectivityGraph")
        if isinstance(graph, dict):
            edges = []
            for source, targets in sorted(graph.items(), key=lambda item: str(item[0])):
                if isinstance(targets, list):
                    for target in targets:
                        edges.append([int(source), int(target)])
            return ("graph", edges) if edges else ("full", [])
    return ("full", [])


def capabilities(fixture_path: str) -> dict[str, Any]:
    fixture = load_device(fixture_path)
    _require_braket()
    native = _supported_operations(fixture)
    gates = normalize_gate_names(native)
    if "h" not in gates:
        raise ProtocolError(UNSUPPORTED, "Braket device does not advertise a usable QRT gate set")
    connectivity, edges = _connectivity(fixture)
    return {
        "provider": "aws-braket",
        "device": fixture["device_name"],
        "device_arn": fixture["device_arn"],
        "device_kind": "qpu" if fixture["device_type"] == "QPU" else "simulator",
        "max_qubits": int(fixture.get("max_qubits", fixture.get("num_qubits", 34))),
        "max_shots": int(fixture["max_shots"]),
        "gates": gates,
        "basis_gates": native,
        "connectivity": connectivity,
        "edges": edges,
        "supports_mid_circuit": bool(fixture.get("supports_mid_circuit", False)),
        "supports_reset": bool(fixture.get("supports_reset", False)),
        "supports_conditionals": bool(fixture.get("supports_conditionals", False)),
        "precision": str(fixture.get("precision", "f32")),
        "cost": fixture["cost"],
        "queue": fixture.get(
            "queue",
            {"known": False, "estimate_seconds": None, "source": "offline_fixture_unknown"},
        ),
        "region": fixture["region"],
        "live": False,
        "sdk": sdk_info(),
    }


_BRAKET_QASM_GATE = {
    "id": None,
    "x": "x",
    "y": "y",
    "z": "z",
    "h": "h",
    "s": "s",
    "sdg": "si",
    "t": "t",
    "tdg": "ti",
    "rx": "rx",
    "ry": "ry",
    "rz": "rz",
    "cx": "cnot",
    "cz": "cz",
    "swap": "swap",
    "cp": "cphaseshift",
}


def braket_qasm(circuit: dict[str, Any]) -> str:
    lines = ["OPENQASM 3.0;", f"qubit[{circuit['num_qubits']}] q;"]
    if circuit["num_clbits"]:
        lines.append(f"bit[{circuit['num_clbits']}] c;")
    for operation in circuit["operations"]:
        name = _BRAKET_QASM_GATE.get(operation["name"])
        if name is None:
            if operation["name"] == "id":
                continue
            raise ProtocolError(UNSUPPORTED, "gate has no Braket OpenQASM lowering")
        qubits = operation["qubits"]
        if name in ("rx", "ry", "rz"):
            lines.append(f"{name}({float(operation['angle']):.17g}) q[{qubits[0]}];")
        elif name == "cphaseshift":
            lines.append(
                f"{name}({float(operation['angle']):.17g}) q[{qubits[0]}], q[{qubits[1]}];"
            )
        elif len(qubits) == 1:
            lines.append(f"{name} q[{qubits[0]}];")
        else:
            lines.append(f"{name} q[{qubits[0]}], q[{qubits[1]}];")
    for qubit, clbit in sorted(circuit["measurements"], key=lambda pair: pair[1]):
        lines.append(f"c[{clbit}] = measure q[{qubit}];")
    return "\n".join(lines) + "\n"


def _BRAKET_OPERATOR_NAME(name: str) -> str:
    return {
        "id": "I",
        "x": "X",
        "y": "Y",
        "z": "Z",
        "h": "H",
        "s": "S",
        "sdg": "Si",
        "t": "T",
        "tdg": "Ti",
        "rx": "Rx",
        "ry": "Ry",
        "rz": "Rz",
        "cx": "CNot",
        "cz": "CZ",
        "swap": "Swap",
        "cp": "CPhaseShift",
    }[name]


def build_circuit(circuit: dict[str, Any]) -> Any:
    _require_braket()
    from braket.circuits import Circuit

    built = Circuit()
    for operation in circuit["operations"]:
        name = operation["name"]
        qubits = [int(qubit) for qubit in operation["qubits"]]
        if name == "id":
            built.i(qubits[0])
        elif name in ("x", "y", "z", "h", "s", "t"):
            getattr(built, name)(qubits[0])
        elif name == "sdg":
            built.si(qubits[0])
        elif name == "tdg":
            built.ti(qubits[0])
        elif name in ("rx", "ry", "rz"):
            getattr(built, name)(qubits[0], float(operation["angle"]))
        elif name == "cx":
            built.cnot(qubits[0], qubits[1])
        elif name == "cz":
            built.cz(qubits[0], qubits[1])
        elif name == "swap":
            built.swap(qubits[0], qubits[1])
        elif name == "cp":
            built.cphaseshift(qubits[0], qubits[1], float(operation["angle"]))
        else:
            raise ProtocolError(UNSUPPORTED, "unsupported gate in canonical circuit")
    canonical = [
        (_BRAKET_OPERATOR_NAME(operation["name"]), [int(q) for q in operation["qubits"]])
        for operation in circuit["operations"]
    ]
    actual = [
        (instruction.operator.name, [int(qubit) for qubit in instruction.target])
        for instruction in built.instructions
    ]
    if actual != canonical:
        raise ProtocolError(UNSUPPORTED, "Braket circuit differs from the canonical operations")
    measured = [
        qubit for qubit, _ in sorted(circuit["measurements"], key=lambda pair: pair[1])
    ]
    if measured:
        built.measure(measured)
    if built.qubit_count != circuit["num_qubits"]:
        raise ProtocolError(UNSUPPORTED, "Braket circuit width does not match the canonical circuit")
    return built


def program(circuit: dict[str, Any]) -> Any:
    _require_braket()
    from braket.ir.openqasm import Program

    return Program(source=braket_qasm(circuit))


def _normalize_braket_result(result: Any, circuit: dict[str, Any], shots: int) -> dict[str, Any]:
    counts = getattr(result, "measurement_counts", None)
    measured = getattr(result, "measured_qubits", None)
    expected_qubits = [
        qubit for qubit, _ in sorted(circuit["measurements"], key=lambda pair: pair[1])
    ]
    if measured is not None and [int(q) for q in measured] != expected_qubits:
        raise ProtocolError(
            RESULT_MALFORMED, "Braket measured-qubit order does not match the canonical circuit"
        )
    return normalize_provider_counts(counts, circuit, shots, "measured_order")


def plan(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    cost_policy: dict[str, Any] | None,
) -> dict[str, Any]:
    fixture = load_device(fixture_path)
    caps = capabilities(fixture_path)
    if circuit["num_qubits"] > caps["max_qubits"]:
        raise ProtocolError(UNSUPPORTED, "circuit exceeds device qubit count")
    if shots > caps["max_shots"]:
        raise ProtocolError(UNSUPPORTED, "shots exceed device limit")
    unsupported = sorted(
        {operation["name"] for operation in circuit["operations"]} - set(caps["gates"])
    )
    if unsupported:
        raise ProtocolError(
            UNSUPPORTED,
            "device does not support the requested QRT gates",
            details={"operations": ",".join(unsupported)[:256]},
        )
    built = build_circuit(circuit)
    source = braket_qasm(circuit)
    decision = decide_cost(
        fixture.get("cost"),
        shots,
        (cost_policy or {}).get("max_cost_microusd"),
        bool((cost_policy or {}).get("allow_unknown", False)),
        max_quote_age_seconds=int((cost_policy or {}).get("max_quote_age_seconds", 86_400)),
    )
    return {
        "provider": "aws-braket",
        "device": fixture["device_name"],
        "device_arn": fixture["device_arn"],
        "device_kind": "qpu" if fixture["device_type"] == "QPU" else "simulator",
        "execution": "dry_run_no_auth_no_network",
        "shots": shots,
        "seed": seed,
        "program_source": source,
        "program_operations": [
            (instruction.operator.name, [int(q) for q in instruction.target])
            for instruction in built.instructions
        ],
        "measured_qubits": [
            qubit for qubit, _ in sorted(circuit["measurements"], key=lambda pair: pair[1])
        ],
        "connectivity": {"kind": caps["connectivity"], "edges": caps["edges"]},
        "cost": decision,
        "hardware_simulation": False,
        "notes": [
            "offline device-property fixture; no AWS authentication or network call",
            "actual Braket Circuit and OpenQASM Program objects were constructed",
        ],
    }


def run_offline(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    cost_policy: dict[str, Any] | None,
) -> dict[str, Any]:
    plan_data = plan(fixture_path, circuit, shots, seed, cost_policy)
    _require_braket()
    built = build_circuit(circuit)
    from braket.devices import LocalSimulator

    simulator = LocalSimulator()
    try:
        result = simulator.run(built, shots=int(shots)).result()
    except Exception as error:  # noqa: BLE001 - local simulator failure is typed
        raise ProtocolError(INTERNAL, f"local Braket simulation failed: {error}") from error
    counts = _normalize_braket_result(result, circuit, shots)
    plan_data.update(
        {
            "execution": "offline_fixture_simulation_not_hardware",
            "simulator": {
                "engine": "amazon-braket-default-simulator",
                "mode": "local_statevector",
                "hardware": False,
                "note": "Braket LocalSimulator ignores the requested seed",
            },
            "counts": counts,
            "hardware_simulation": False,
        }
    )
    return plan_data


def deterministic_client_token(attempt_id: str, request_fingerprint: str) -> str:
    digest = hashlib.sha256(
        f"qrt-braket|{attempt_id}|{request_fingerprint}".encode("utf-8")
    ).hexdigest()
    return f"qrt-{digest[:52]}"


def validate_s3_destination(bucket: str, prefix: str) -> tuple[str, str]:
    if not isinstance(bucket, str) or not _SAFE_BUCKET.fullmatch(bucket):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "S3 bucket name is invalid")
    if (
        not isinstance(prefix, str)
        or not prefix
        or len(prefix) > 512
        or prefix.startswith("/")
        or "\\" in prefix
        or ".." in prefix
    ):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "S3 key prefix is unsafe")
    return bucket, prefix


class BraketBoundary:
    """Narrow, injectable production boundary over Braket/AWS clients."""

    def create_session(self, credential_env: str, region: str) -> Any:
        profile = os.environ.get(credential_env) if credential_env else None
        if not profile:
            raise ProtocolError(
                AUTH_REQUIRED, "the referenced AWS credential/profile environment variable is not set"
            )
        os.environ.setdefault("AWS_EC2_METADATA_DISABLED", "true")
        import boto3
        from braket.aws import AwsSession

        try:
            boto_session = boto3.Session(profile_name=profile, region_name=region)
            return AwsSession(boto_session=boto_session)
        except Exception as error:  # noqa: BLE001
            raise ProtocolError(PROVIDER_AUTH_FAILED, "could not create the AWS session") from error

    def create_task(self, session: Any, **kwargs: Any) -> str:
        return session.create_quantum_task(**kwargs)

    def create_client(self, credential_env: str, region: str | None) -> Any:
        """Create a read-only boto3 Braket client for discovery."""
        profile = os.environ.get(credential_env) if credential_env else None
        if not profile:
            raise ProtocolError(
                AUTH_REQUIRED,
                "the referenced AWS credential/profile environment variable is not set",
            )
        os.environ.setdefault("AWS_EC2_METADATA_DISABLED", "true")
        import boto3

        try:
            session = boto3.Session(profile_name=profile, region_name=region)
            return session.client("braket")
        except Exception as error:  # noqa: BLE001
            raise ProtocolError(
                PROVIDER_AUTH_FAILED, "could not create the AWS Braket client"
            ) from error


def _classify_client_error(error: Exception) -> ProtocolError:
    name = type(error).__name__.lower()
    text = str(error).lower()
    client_error_code = ""
    response = getattr(error, "response", None)
    if isinstance(response, dict):
        client_error_code = str(response.get("Error", {}).get("Code", "")).lower()
    if "throttl" in client_error_code or "throttl" in text:
        return ProtocolError(
            PROVIDER_THROTTLED, "AWS Braket throttled the request", retryable=True
        )
    if any(
        marker in client_error_code
        for marker in (
            "accessdenied",
            "unauthorized",
            "invalidclienttoken",
            "expiredtoken",
            "unrecognizedclient",
            "signature",
        )
    ):
        return ProtocolError(PROVIDER_AUTH_FAILED, "AWS Braket authentication/authorization failed")
    if "validation" in client_error_code:
        return ProtocolError(UNSUPPORTED, "AWS Braket rejected the task parameters")
    if "timeout" in name or "timeout" in text:
        return ProtocolError(PROVIDER_TIMEOUT, "AWS Braket request timed out", retryable=True)
    if any(marker in name for marker in ("endpointconnection", "connectionclosed", "connectionerror")):
        return ProtocolError(
            SUBMISSION_UNKNOWN,
            "AWS Braket submission outcome is unknown; no automatic resubmission",
        )
    return ProtocolError(INTERNAL, "AWS Braket request failed")


def submit(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    device_arn: str,
    authorization: dict[str, Any],
    credential_env: str,
    config: dict[str, Any],
    cost_decision: dict[str, Any],
    session: Any = None,
    boundary: BraketBoundary | None = None,
    attempt_store: Any = None,
    attempt_id: str | None = None,
    client_token: str | None = None,
    max_throttle_retries: int = 2,
) -> dict[str, Any]:
    if authorization.get("armed") is not True or authorization.get("allow_live") is not True:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "live Braket submission is not authorized")
    if device_arn not in authorization.get("device_allowlist", []):
        raise ProtocolError(DEVICE_NOT_ALLOWED, "device ARN is not in the authorization allowlist")
    if cost_decision.get("status") == "UNKNOWN":
        raise ProtocolError(COST_UNKNOWN, "a hard cost bound is unavailable; refusing live submission")
    if cost_decision.get("status") == "STALE":
        raise ProtocolError(COST_STALE, "provider price quote is stale; refusing live submission")
    if cost_decision.get("status") != "KNOWN":
        raise ProtocolError(COST_EXCEEDED, "estimated cost exceeds the hard budget")
    if cost_decision.get("reservation_microusd", 0) > authorization["max_cost_microusd"]:
        raise ProtocolError(COST_EXCEEDED, "reservation exceeds the authorized spend")
    if not credential_env:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "no AWS credential reference is configured")
    fixture = load_device(fixture_path)
    if fixture["device_arn"] != device_arn:
        raise ProtocolError(DEVICE_NOT_ALLOWED, "device ARN differs from the configured fixture")
    if fixture["device_type"] != "QPU":
        raise ProtocolError(
            UNSUPPORTED, "live submission is restricted to physical QPUs in this contract"
        )
    if shots > int(fixture["max_shots"]):
        raise ProtocolError(UNSUPPORTED, "shots exceed the device limit")
    unsupported = sorted(
        {operation["name"] for operation in circuit["operations"]}
        - set(capabilities(fixture_path)["gates"])
    )
    if unsupported:
        raise ProtocolError(UNSUPPORTED, "device does not support the requested gates")
    bucket, prefix = validate_s3_destination(
        (authorization.get("s3_bucket") or config.get("s3_bucket") or ""),
        (authorization.get("s3_prefix") or config.get("s3_prefix") or ""),
    )
    region = authorization.get("region") or config.get("region") or fixture["region"]
    if region != fixture["region"]:
        raise ProtocolError(DEVICE_NOT_ALLOWED, "region differs from the device fixture region")
    built = build_circuit(circuit)
    spec = program(circuit)
    from braket.device_schema.gate_model_parameters_v1 import GateModelParameters

    task_specification = spec
    if task_specification.source != braket_qasm(circuit):
        raise ProtocolError(INTERNAL, "OpenQASM program construction mismatch")
    device_parameters = GateModelParameters(qubitCount=int(circuit["num_qubits"]))
    boundary = boundary or BraketBoundary()
    if session is None:
        session = boundary.create_session(credential_env, region)
    if client_token is None:
        raise ProtocolError(INTERNAL, "a deterministic client token must be supplied before submit")
    kwargs = {
        "deviceArn": device_arn,
        "outputS3Bucket": bucket,
        "outputS3KeyPrefix": prefix,
        "shots": int(shots),
        "action": spec.json(),
        "deviceParameters": device_parameters.json(exclude_none=True),
        "clientToken": client_token,
    }
    if attempt_store is not None and attempt_id is not None:
        attempt_store.update(attempt_id, state="intent", status="SUBMITTING", client_token=client_token)
    task_arn: str | None = None
    last_error: ProtocolError | None = None
    for attempt in range(max_throttle_retries + 1):
        try:
            task_arn = boundary.create_task(session, **kwargs)
            last_error = None
            break
        except Exception as error:  # noqa: BLE001 - classify provider/transport failure
            classified = _classify_client_error(error)
            last_error = classified
            if classified.code == PROVIDER_THROTTLED and attempt < max_throttle_retries:
                # Safe retry: the SAME explicit clientToken is reused. The
                # journal token is never regenerated.
                time.sleep(0.05 * (attempt + 1))
                continue
            if classified.code == SUBMISSION_UNKNOWN:
                if attempt_store is not None and attempt_id is not None:
                    attempt_store.update(
                        attempt_id, state="submission_unknown", status="LOST_ACK"
                    )
                raise ProtocolError(
                    SUBMISSION_UNKNOWN,
                    "AWS Braket submission outcome is unknown; no retry was attempted",
                    details={"cause": type(error).__name__},
                ) from error
            if attempt_store is not None and attempt_id is not None:
                attempt_store.update(attempt_id, state="failed", status=classified.code)
            raise classified from error
    if last_error is not None:
        if attempt_store is not None and attempt_id is not None:
            attempt_store.update(attempt_id, state="failed", status=last_error.code)
        raise last_error
    if not isinstance(task_arn, str) or not _TASK_ARN.fullmatch(task_arn):
        if attempt_store is not None and attempt_id is not None:
            attempt_store.update(attempt_id, state="submission_unknown", status="NO_ARN")
        raise ProtocolError(
            SUBMISSION_UNKNOWN,
            "AWS Braket returned no usable task ARN; submission is ambiguous",
        )
    if attempt_store is not None and attempt_id is not None:
        attempt_store.update(
            attempt_id, state="submitted", status="SUBMITTED", external_id=task_arn
        )
    return {
        "provider": "aws-braket",
        "device": fixture["device_name"],
        "device_arn": device_arn,
        "device_kind": "qpu",
        "task_arn": task_arn,
        "status": "SUBMITTED",
        "region": region,
        "s3_bucket": bucket,
        "s3_prefix": prefix,
        "client_token": client_token,
        "shots": shots,
        "usage": {"status": "UNKNOWN", "source": "braket_usage_not_queried"},
        "cost_reserved_microusd": cost_decision["reservation_microusd"],
        "notes": [
            "live submission was explicitly armed by the caller",
            "the explicit clientToken is stored per attempt and reused only for safe throttling retries",
            "no S3 bucket was created",
        ],
    }


def _task_for(session: Any, task_arn: str) -> Any:
    from braket.aws import AwsQuantumTask

    return AwsQuantumTask(task_arn, session)


def _validate_metadata(metadata: dict[str, Any], bucket: str, prefix: str) -> None:
    if not isinstance(metadata, dict):
        raise ProtocolError(RESULT_MALFORMED, "AWS Braket task metadata is malformed")
    output_bucket = metadata.get("outputS3Bucket")
    output_directory = metadata.get("outputS3Directory")
    if output_bucket != bucket:
        raise ProtocolError(RESULT_MALFORMED, "AWS result bucket differs from the approved bucket")
    if not isinstance(output_directory, str) or not (
        output_directory == prefix or output_directory.startswith(prefix + "/")
    ):
        raise ProtocolError(RESULT_MALFORMED, "AWS result key prefix is outside the approved prefix")
    if ".." in output_directory.replace("\\", "/").split("/"):
        raise ProtocolError(RESULT_MALFORMED, "AWS result key contains a parent segment")


def map_status(status_text: str) -> tuple[str, bool]:
    normalized = str(status_text).upper()
    if normalized in {"CREATED", "QUEUED"}:
        return ("QUEUED", False)
    if normalized == "RUNNING":
        return ("RUNNING", False)
    if normalized == "COMPLETED":
        return ("COMPLETED", True)
    if normalized == "FAILED":
        return ("FAILED", True)
    if normalized in {"CANCELLED", "CANCELED"}:
        return ("CANCELLED", True)
    return ("UNKNOWN", False)


def poll(session: Any, task_arn: str, bucket: str, prefix: str) -> dict[str, Any]:
    try:
        task = _task_for(session, task_arn)
        metadata = task.metadata()
    except ProtocolError:
        raise
    except Exception as error:  # noqa: BLE001
        raise _classify_client_error(error) from error
    _validate_metadata(metadata, bucket, prefix)
    mapped, final = map_status(metadata.get("status", "UNKNOWN"))
    return {
        "provider": "aws-braket",
        "task_arn": task_arn,
        "status": mapped,
        "terminal": final,
        "raw_status": str(metadata.get("status", "UNKNOWN"))[:64],
        "queue_position": metadata.get("queuePosition"),
        "failure_reason": str(metadata.get("failureReason", ""))[:500] or None,
        "usage": {"status": "UNKNOWN", "source": "braket_usage_not_available"},
    }


def cancel(session: Any, task_arn: str, bucket: str, prefix: str) -> dict[str, Any]:
    task = _task_for(session, task_arn)
    try:
        task.cancel()
    except Exception as error:  # noqa: BLE001
        raise _classify_client_error(error) from error
    polled = poll(session, task_arn, bucket, prefix)
    polled["cancel_requested"] = True
    polled["notes"] = ["cancellation was requested; provider confirmation is not guaranteed"]
    return polled


def result(
    session: Any,
    task_arn: str,
    bucket: str,
    prefix: str,
    circuit: dict[str, Any],
    shots: int,
) -> dict[str, Any]:
    task = _task_for(session, task_arn)
    try:
        metadata = task.metadata()
        _validate_metadata(metadata, bucket, prefix)
        mapped, final = map_status(metadata.get("status", "UNKNOWN"))
        if mapped != "COMPLETED":
            raise ProtocolError(UNSUPPORTED, "AWS Braket task is not completed")
        result_directory = str(metadata["outputS3Directory"])
        result_key = result_directory + "/results.json"
        s3_response = session.s3_client.get_object(Bucket=bucket, Key=result_key)
        stream = s3_response.get("Body")
        if stream is None:
            raise ProtocolError(RESULT_MALFORMED, "AWS result object has no body")
        raw_result = stream.read(5 * 1024 * 1024 + 1)
        if len(raw_result) > 5 * 1024 * 1024:
            raise ProtocolError(RESULT_MALFORMED, "AWS result object exceeds the size limit")
        result_body = raw_result.decode("utf-8")
        # Decode with the actual pinned Braket task-result parser. The task
        # object above is the real AwsQuantumTask SDK object used for metadata.
        from braket.tasks.gate_model_quantum_task_result import GateModelQuantumTaskResult

        task_result = GateModelQuantumTaskResult.from_string(result_body)
    except ProtocolError:
        raise
    except Exception as error:  # noqa: BLE001
        classified = _classify_client_error(error)
        if classified.code == INTERNAL:
            raise ProtocolError(RESULT_MALFORMED, "AWS Braket result retrieval failed") from error
        raise classified from error
    counts = _normalize_braket_result(task_result, circuit, shots)
    return {
        "provider": "aws-braket",
        "task_arn": task_arn,
        "status": "COMPLETED",
        "counts": counts,
        "usage": {"status": "UNKNOWN", "source": "braket_usage_not_available"},
        "notes": ["result decoded with the actual pinned Braket task-result parser"],
    }

# ---------------------------------------------------------------------------
# Read-only live discovery (HR207). Official boto3/braket read APIs only; no
# S3 write, no task creation, no bucket provisioning. Tests intercept the
# boto3 client/transport; live use is owner-run.
# ---------------------------------------------------------------------------

DISCOVERY_MAX_DEVICES = 256
DISCOVERY_DEFAULT_MAX_SHOTS = 100_000


def _region_from_arn(arn: str) -> str | None:
    match = re.match(r"^arn:aws:braket:([a-z0-9-]+):", str(arn))
    return match.group(1) if match else None


def discover(
    credential_env: str,
    config: dict[str, Any] | None = None,
    client: Any = None,
    max_devices: int = DISCOVERY_MAX_DEVICES,
) -> dict[str, Any]:
    """List Braket devices read-only through official boto3 APIs.

    ``search_devices`` is paginated with a bounded token loop; ``get_device``
    supplies capabilities/status metadata. Prices and queue seconds stay
    unknown when the API does not expose them.
    """

    config = config or {}
    if not credential_env:
        raise ProtocolError(AUTH_REQUIRED, "live Braket discovery requires a credential reference")
    profile = os.environ.get(credential_env)
    if not profile:
        raise ProtocolError(
            AUTH_REQUIRED, "the referenced AWS credential/profile environment variable is not set"
        )
    region = config.get("region")
    if client is None:
        client = BraketBoundary().create_client(credential_env, region)
    devices: list[dict[str, Any]] = []
    errors: list[dict[str, str]] = []
    token: str | None = None
    pages = 0
    sdk = sdk_info()
    while True:
        pages += 1
        if pages > 64:
            raise ProtocolError(INTERNAL, "Braket device pagination exceeded the bound")
        kwargs: dict[str, Any] = {"maxResults": 100}
        if token:
            kwargs["nextToken"] = token
        try:
            page = client.search_devices(**kwargs)
        except Exception as error:  # noqa: BLE001
            raise _classify_client_error(error) from error
        for summary in page.get("devices", [])[: int(max_devices)]:
            if len(devices) >= int(max_devices):
                break
            arn = str(summary.get("deviceArn", ""))
            name = str(summary.get("deviceName", ""))[:128]
            if not name or not _DEVICE_ARN.fullmatch(arn):
                errors.append({"device": name or "unknown", "code": "MALFORMED_DEVICE_SUMMARY"})
                continue
            try:
                detail = client.get_device(deviceArn=arn)
            except Exception as error:  # noqa: BLE001
                errors.append({"device": name, "code": type(error).__name__})
                continue
            capabilities_text = detail.get("deviceCapabilities")
            if not isinstance(capabilities_text, str):
                errors.append({"device": name, "code": "MISSING_CAPABILITIES"})
                continue
            try:
                capabilities_doc = json.loads(capabilities_text)
            except (TypeError, ValueError):
                errors.append({"device": name, "code": "MALFORMED_CAPABILITIES"})
                continue
            if not isinstance(capabilities_doc, dict):
                errors.append({"device": name, "code": "MALFORMED_CAPABILITIES"})
                continue
            device_type = str(summary.get("deviceType") or detail.get("deviceType") or "")
            if device_type not in ("QPU", "SIMULATOR"):
                errors.append({"device": name, "code": "UNKNOWN_DEVICE_TYPE"})
                continue
            paradigm = capabilities_doc.get("paradigm") or {}
            if not isinstance(paradigm, dict):
                paradigm = {}
            num_qubits = paradigm.get("qubitCount")
            if num_qubits is None:
                action = capabilities_doc.get("action") or {}
                action_paradigm = action.get("paradigm") if isinstance(action, dict) else None
                if isinstance(action_paradigm, dict):
                    num_qubits = action_paradigm.get("qubitCount")
            if not isinstance(num_qubits, int) or not (1 <= num_qubits <= 4096):
                errors.append({"device": name, "code": "MISSING_QUBIT_COUNT"})
                continue
            status = str(summary.get("deviceStatus") or detail.get("deviceStatus") or "UNKNOWN")
            region_value = _region_from_arn(arn) or region
            queue_info = detail.get("deviceQueueInfo") or []
            queue_depth = None
            if isinstance(queue_info, list) and queue_info and isinstance(queue_info[0], dict):
                depth = queue_info[0].get("queueSize")
                queue_depth = str(depth)[:32] if depth is not None else None
            fixture = {
                "schema_version": 1,
                "provider": "aws-braket",
                "device_name": name,
                "device_arn": arn,
                "device_type": device_type,
                "region": region_value,
                "max_shots": DISCOVERY_DEFAULT_MAX_SHOTS,
                "max_qubits": num_qubits,
                "cost": {
                    "fixed_microusd": None,
                    "per_shot_microusd": None,
                    "source": "braket_live_discovery_price_unknown",
                    "quoted_unix": None,
                },
                "queue": {
                    "known": False,
                    "estimate_seconds": None,
                    "source": "braket_discovery_queue_not_exposed_as_seconds",
                },
                "device_capabilities": capabilities_doc,
            }
            fixture_path = _write_discovery_fixture(fixture)
            try:
                wire = capabilities(fixture_path)
            except ProtocolError as error:
                errors.append({"device": name, "code": error.code})
                continue
            finally:
                try:
                    os.unlink(fixture_path)
                except OSError:
                    pass
            wire["cost"] = fixture["cost"]
            wire["queue"] = fixture["queue"]
            wire["live"] = True
            wire["region"] = region_value
            wire["max_shots_source"] = "braket_documented_default_not_device_specific"
            wire["device_queue"] = {"depth": queue_depth, "source": "braket_device_queue_info"}
            wire["sdk"] = sdk
            wire["device_status"] = "online" if status.upper() in {"ONLINE", "AVAILABLE"} else "unavailable"
            wire["target_summary"] = {
                "provider_name": summary.get("providerName"),
                "device_status": status,
            }
            devices.append(
                {
                    "provider": "aws-braket",
                    "device": arn,
                    "device_name": name,
                    "device_kind": "qpu" if device_type == "QPU" else "simulator",
                    "status": wire["device_status"],
                    "disabled": False,
                    "sdk_version": (sdk.get("versions") or {}).get("amazon-braket-sdk"),
                    "source": "braket_sdk_read_only_discovery",
                    "evidence_class": "configured_live",
                    "fixture": fixture,
                    "wire_capabilities": wire,
                }
            )
        token = page.get("nextToken")
        if not token:
            break
    return {
        "provider": "aws-braket",
        "devices": devices,
        "errors": errors,
        "auth_attempted": True,
        "network_attempted": True,
        "sdk": sdk,
        "notes": [
            "read-only device search/get; no task, S3 write or bucket provisioning occurred",
            "max_shots uses the documented Braket task limit when the API does not expose a per-device value",
        ],
    }


def _write_discovery_fixture(fixture: dict[str, Any]) -> str:
    import tempfile

    handle = tempfile.NamedTemporaryFile(
        mode="w", suffix=".json", prefix="qrt-braket-discovery-", delete=False, encoding="utf-8"
    )
    try:
        json.dump(fixture, handle)
    finally:
        handle.close()
    return handle.name
