#!/usr/bin/env python3
"""User-run live certification harness (defaults to refuse live access).

Phases
------
``offline``      (default) offline fixture plan/run; no auth, no network.
``discovery``    read-only authenticated discovery; requires ``--arm-live``.
``submit``       one tiny explicitly authorized task; requires ``--arm-live``
                 and a complete authorization document.

This script is never executed against real providers by the QRT agent/release
tests. It exists so an owner/customer can run the documented live profile later.
Evidence files contain no credential values, only environment-variable names.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path
from typing import Any

from . import braket_adapter, ibm_adapter
from .protocol import (
    AUTHORIZATION_REQUIRED,
    INTERNAL,
    ProtocolError,
    load_request,
    make_error_reply,
    make_success_reply,
    redact_text,
    validate_reply,
)

EVIDENCE_SCHEMA_VERSION = 1


def _load_authorization(path: str | None) -> dict[str, Any] | None:
    if not path:
        return None
    try:
        document = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "authorization document is missing or malformed"
        ) from error
    if not isinstance(document, dict):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization document must be an object")
    required = (
        "owner",
        "credential_env",
        "device_allowlist",
        "max_cost_microusd",
        "allow_live",
        "expires_unix",
    )
    for key in required:
        if key not in document:
            raise ProtocolError(AUTHORIZATION_REQUIRED, f"authorization is missing '{key}'")
    if document.get("allow_live") is not True:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization does not allow live access")
    if int(document["expires_unix"]) <= int(time.time()):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization document has expired")
    if not isinstance(document["device_allowlist"], list) or not document["device_allowlist"]:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization device allowlist is empty")
    if not isinstance(document["max_cost_microusd"], int) or document["max_cost_microusd"] <= 0:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization cost ceiling is invalid")
    if not os.environ.get(str(document["credential_env"])):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorized credential reference is not present")
    return document


def _evidence(
    provider: str,
    phase: str,
    status: str,
    checks: dict[str, Any],
    authorization: dict[str, Any] | None,
) -> dict[str, Any]:
    return {
        "schema_version": EVIDENCE_SCHEMA_VERSION,
        "kind": "qrt-provider-live-certification",
        "ok": status
        in {"OFFLINE_DRY_RUN_COMPLETED", "LIVE_DISCOVERY_COMPLETED", "LIVE_SUBMIT_COMPLETED"},
        "provider": provider,
        "phase": phase,
        "status": status,
        "run_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "checks": checks,
        "authorization": {
            "present": authorization is not None,
            "owner": authorization.get("owner") if authorization else None,
            "credential_env": authorization.get("credential_env") if authorization else None,
            "device_allowlist": authorization.get("device_allowlist") if authorization else [],
            "max_cost_microusd": authorization.get("max_cost_microusd") if authorization else None,
            "expires_unix": authorization.get("expires_unix") if authorization else None,
        },
        "safety": {
            "credential_values_emitted": False,
            "live_calls_made": status in {"LIVE_DISCOVERY_COMPLETED", "LIVE_SUBMIT_COMPLETED"},
            "agent_must_not_run_live": True,
            "paid_access_default": "refused",
        },
        "result": None,
    }


def _offline(provider: str, fixture: str, qasm_path: str, shots: int, seed: int) -> dict[str, Any]:
    adapter = ibm_adapter if provider == "ibm-quantum" else braket_adapter
    caps = adapter.capabilities(fixture)
    source = Path(qasm_path).read_text(encoding="utf-8")
    circuit = _canonical_circuit_from_qasm(source)
    plan = adapter.plan(fixture, circuit, shots, seed, {"max_cost_microusd": 0, "allow_unknown": True})
    offline = adapter.run_offline(
        fixture, circuit, shots, seed, {"max_cost_microusd": 0, "allow_unknown": True}
    )
    return {
        "capabilities": {key: caps.get(key) for key in ("device", "device_kind", "gates", "max_shots")},
        "plan_execution": plan["execution"],
        "offline_execution": offline["execution"],
        "counts": offline["counts"],
    }


def _live_discovery(
    provider: str, fixture_path: str, authorization: dict[str, Any]
) -> dict[str, Any]:
    """Read-only authenticated discovery. Owner-run only; tests never call it."""

    os.environ.setdefault("AWS_EC2_METADATA_DISABLED", "true")
    if provider == "ibm-quantum":
        from qiskit_ibm_runtime import QiskitRuntimeService

        token = os.environ.get(str(authorization["credential_env"]))
        if not token:
            raise ProtocolError(
                AUTHORIZATION_REQUIRED, "authorized IBM credential reference is not present"
            )
        service = QiskitRuntimeService(token=token)
        names = [str(name) for name in service.backends()]
        selected = None
        for device in authorization["device_allowlist"]:
            if device in names:
                backend = service.backend(device)
                selected = {
                    "name": device,
                    "num_qubits": getattr(backend, "num_qubits", None),
                    "operational": bool(getattr(backend, "operational", True)),
                }
                break
        return {"provider": provider, "backends": names[:256], "selected": selected}
    from braket.aws import AwsDevice

    profile = os.environ.get(str(authorization["credential_env"]))
    if not profile:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "authorized AWS credential/profile reference is not present"
        )
    import boto3

    session = boto3.Session(profile_name=profile)
    device_arn = authorization["device_allowlist"][0]
    # Use the official session/device boundary explicitly.
    from braket.aws import AwsSession

    aws_session = AwsSession(boto_session=session)
    device = AwsDevice(device_arn, aws_session)
    return {
        "provider": provider,
        "device_arn": device_arn,
        "name": str(getattr(device, "name", "")),
        "status": str(getattr(device, "status", "")),
        "is_available": bool(getattr(device, "is_available", False)),
        "type": str(getattr(device, "type", "")),
    }


def _live_submit(
    provider: str,
    fixture_path: str,
    qasm_path: str,
    shots: int,
    seed: int,
    authorization: dict[str, Any],
    evidence_path: str,
) -> dict[str, Any]:
    """Explicitly armed live submission. Owner-run only; tests never call it."""

    from . import bridge as bridge_module

    adapter = ibm_adapter if provider == "ibm-quantum" else braket_adapter
    capabilities = adapter.capabilities(fixture_path)
    if not capabilities.get("cost"):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "provider cost metadata is missing")
    source = Path(qasm_path).read_text(encoding="utf-8")
    circuit = _canonical_circuit_from_qasm(source)
    fixture = (
        ibm_adapter.load_target(fixture_path)[1]
        if provider == "ibm-quantum"
        else braket_adapter.load_device(fixture_path)
    )
    authorization_wire = {
        "armed": True,
        "owner": authorization["owner"],
        "allow_live": True,
        "device_allowlist": authorization["device_allowlist"],
        "max_cost_microusd": authorization["max_cost_microusd"],
    }
    device: dict[str, Any] = {}
    if provider == "ibm-quantum":
        device["name"] = fixture.get("device")
        device["region"] = fixture.get("region")
    else:
        device["arn"] = fixture.get("device_arn")
        device["region"] = fixture.get("region")
        for key in ("s3_bucket", "s3_prefix"):
            if authorization.get(key):
                authorization_wire[key] = authorization[key]
                device[key] = authorization[key]
            else:
                raise ProtocolError(
                    AUTHORIZATION_REQUIRED,
                    "Braket live submission requires explicit s3_bucket and s3_prefix authorization",
                )
    request = {
        "protocol_version": 1,
        "request_id": f"qrt-live-{provider}-{int(time.time())}",
        "command": "submit",
        "provider": provider,
        "fixture": {
            "path": str(fixture_path),
            "kind": "ibm-target" if provider == "ibm-quantum" else "braket-device",
        },
        "circuit": circuit,
        "shots": shots,
        "seed": seed,
        "timeout_seconds": 900,
        "authorization": authorization_wire,
        "cost": {
            "max_cost_microusd": authorization["max_cost_microusd"],
            "allow_unknown": False,
        },
        "credential": {"env_var": authorization["credential_env"]},
        "device": device,
        "state_dir": str(Path(evidence_path).resolve().parent / "provider-attempts"),
        "attempt": {"attempt_id": f"att-live-{provider}-{int(time.time())}"},
    }
    return bridge_module.dispatch(load_request(json.dumps(request).encode("utf-8")))


def _canonical_circuit_from_qasm(source: str) -> dict[str, Any]:
    """Minimal canonical view used only by the offline harness.

    The Rust bridge normally supplies this canonical structure; the standalone
    harness supports a simple Bell/GHZ-style subset without importing QRT's
    native extension.
    """

    try:
        import re

        num_qubits = 1
        declared = re.search(r"qubit\[(\d+)\]", source)
        if declared:
            num_qubits = int(declared.group(1))
        measurements = []
        for clbit, qubit in re.findall(r"c\[(\d+)\]\s*=\s*measure\s+q\[(\d+)\]", source):
            measurements.append([int(qubit), int(clbit)])
        if re.search(r"\bc\s*=\s*measure\s+q\s*;", source):
            measurements = [[index, index] for index in range(num_qubits)]
        operations = []
        for line in source.splitlines():
            line = line.strip().rstrip(";")
            if not line or line.startswith(("OPENQASM", "include", "qubit", "bit", "c[")):
                continue
            match = re.fullmatch(r"([a-z]+)(?:\(([-0-9.eE+]+)\))?\s+q\[(\d+)\](?:\s*,\s*q\[(\d+)\])?", line)
            if not match:
                continue
            name, angle, first, second = match.groups()
            qubits = [int(first)] + ([int(second)] if second is not None else [])
            operation = {"name": name, "qubits": qubits}
            if angle is not None:
                operation["angle"] = float(angle)
            operations.append(operation)
        num_clbits = max([clbit for _, clbit in measurements], default=-1) + 1
        return {
            "qasm": source,
            "num_qubits": num_qubits,
            "num_clbits": num_clbits,
            "measurements": measurements,
            "operations": operations,
        }
    except Exception as error:  # noqa: BLE001
        raise ProtocolError(INTERNAL, "standalone harness QASM subset could not be parsed") from error


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider", choices=["ibm-quantum", "aws-braket"], required=True)
    parser.add_argument(
        "--phase",
        choices=["offline", "discovery", "submit"],
        default="offline",
    )
    parser.add_argument("--fixture", required=True)
    parser.add_argument("--qasm", default=str(Path("examples") / "bell.qasm"))
    parser.add_argument("--shots", type=int, default=100)
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--authorization")
    parser.add_argument("--arm-live", action="store_true")
    parser.add_argument(
        "--evidence",
        default=None,
        help="Evidence JSON output path (default: artifacts/reports/providers_live_certification_<provider>.json)",
    )
    args = parser.parse_args(argv)
    output = args.evidence or str(
        Path("artifacts") / "reports" / f"providers_live_certification_{args.provider}.json"
    )
    authorization = None
    try:
        if args.phase == "offline":
            result = _offline(args.provider, args.fixture, args.qasm, args.shots, args.seed)
            evidence = _evidence(
                args.provider,
                "offline",
                "OFFLINE_DRY_RUN_COMPLETED",
                {"offline_fixture": True, "network_attempted": False},
                None,
            )
            evidence["result"] = result
        else:
            authorization = _load_authorization(args.authorization)
            if not args.arm_live:
                raise ProtocolError(
                    AUTHORIZATION_REQUIRED,
                    "live phases require --arm-live; default behavior refuses paid/live access",
                )
            if authorization is None:
                raise ProtocolError(
                    AUTHORIZATION_REQUIRED,
                    "live phases require an explicit authorization document",
                )
            device_values = set(authorization["device_allowlist"])
            fixture = (
                ibm_adapter.load_target(args.fixture)[1]
                if args.provider == "ibm-quantum"
                else braket_adapter.load_device(args.fixture)
            )
            identifier = (
                fixture.get("device")
                if args.provider == "ibm-quantum"
                else fixture.get("device_arn")
            )
            if identifier not in device_values:
                raise ProtocolError(
                    AUTHORIZATION_REQUIRED, "fixture device is not in the authorization allowlist"
                )
            if args.phase == "discovery":
                # Read-only authenticated discovery is deliberately a separate
                # phase and is not exercisable by this repository's tests.
                discovery = _live_discovery(args.provider, args.fixture, authorization)
                evidence = _evidence(
                    args.provider,
                    "discovery",
                    "LIVE_DISCOVERY_COMPLETED",
                    {
                        "authorization_validated": True,
                        "device_allowlisted": True,
                        "credential_reference_present": True,
                        "note": "owner-run read-only phase; repository tests never execute it",
                    },
                    authorization,
                )
                evidence["result"] = discovery
            else:
                if args.shots > 100:
                    raise ProtocolError(
                        AUTHORIZATION_REQUIRED,
                        "live certification submissions must use a tiny workload (shots <= 100)",
                    )
                submitted = _live_submit(
                    args.provider,
                    args.fixture,
                    args.qasm,
                    args.shots,
                    args.seed,
                    authorization,
                    output,
                )
                evidence = _evidence(
                    args.provider,
                    "submit",
                    "LIVE_SUBMIT_COMPLETED",
                    {
                        "authorization_validated": True,
                        "device_allowlisted": True,
                        "credential_reference_present": True,
                        "cost_ceiling_microusd": authorization["max_cost_microusd"],
                        "tiny_workload": True,
                        "note": "owner-run armed submission",
                    },
                    authorization,
                )
                evidence["result"] = submitted
    except ProtocolError as error:
        evidence = _evidence(
            args.provider,
            args.phase,
            "REFUSED",
            {"refused": True, "code": error.code},
            authorization,
        )
        Path(output).parent.mkdir(parents=True, exist_ok=True)
        Path(output).write_text(json.dumps(evidence, indent=2), encoding="utf-8")
        print(json.dumps(evidence, indent=2))
        return 2
    Path(output).parent.mkdir(parents=True, exist_ok=True)
    Path(output).write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(json.dumps(evidence, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
