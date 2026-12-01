#!/usr/bin/env python3
"""Provider bridge CLI: one JSON request on stdin, one JSON reply on stdout.

No command performs provider authentication or network access unless it is an
explicitly armed live command. Offline discovery/planning/execution only use
local fixtures, the pinned SDK compilers and the official local simulators.
"""

from __future__ import annotations

import json
import math
import os
import sys
import uuid
from pathlib import Path
from typing import Any

if __package__ in (None, ""):
    import runpy

    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    runpy.run_module("qrt_providers.bridge", run_name="__main__")
    raise SystemExit(0)

from .protocol import (  # noqa: E402
    AUTHORIZATION_REQUIRED,
    INTERNAL,
    INVALID_REQUEST,
    NOT_CONFIGURED,
    PROTOCOL_VERSION,
    ProtocolError,
    load_request,
    make_error_reply,
    make_success_reply,
    redact_text,
)
from .cost import decide_cost  # noqa: E402
from .state import AttemptStore  # noqa: E402

MAX_STATE_BYTES = 1024 * 1024


def _jsonable(value: Any) -> Any:
    if value is None or isinstance(value, (str, bool, int)):
        return value
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ProtocolError(INTERNAL, "bridge produced a non-finite number")
        return value
    if isinstance(value, dict):
        output: dict[str, Any] = {}
        for key, item in value.items():
            if not isinstance(key, str) or len(key) > 128:
                raise ProtocolError(INTERNAL, "bridge produced an invalid object key")
            output[key] = _jsonable(item)
        return output
    if isinstance(value, (list, tuple)):
        if len(value) > 200_000:
            raise ProtocolError(INTERNAL, "bridge produced an oversized array")
        return [_jsonable(item) for item in value]
    return str(value)[:500]


def _adapter(provider: str):
    if provider == "ibm-quantum":
        from . import ibm_adapter

        return ibm_adapter
    from . import braket_adapter

    return braket_adapter


def _require_fixture(request: dict[str, Any], kind: str) -> str:
    fixture = request.get("fixture")
    if fixture is None:
        raise ProtocolError(
            "NO_FIXTURE", "an offline fixture is required for this command"
        )
    if fixture["kind"] != kind:
        raise ProtocolError(
            "NO_FIXTURE", "offline fixture kind does not match the selected provider"
        )
    return fixture["path"]


def _shots(request: dict[str, Any]) -> int:
    return int(request.get("shots", 1024))


def _seed(request: dict[str, Any]) -> int:
    return int(request.get("seed", 0))


def _cost_policy(request: dict[str, Any]) -> dict[str, Any]:
    return request.get("cost") or {}


def _credential_env(request: dict[str, Any]) -> str | None:
    credential = request.get("credential")
    return credential["env_var"] if credential else None


def _doctor(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    sdk = adapter.sdk_info()
    credential_env = _credential_env(request)
    fixture = request.get("fixture")
    data: dict[str, Any] = {
        "provider": provider,
        "sdk": sdk,
        "sdk_installed": bool(sdk.get("installed")),
        "credential_reference": f"env:{credential_env}" if credential_env else None,
        "credential_present": bool(credential_env and os.environ.get(credential_env)),
        "offline_fixture_supplied": fixture is not None,
        "auth_attempted": False,
        "network_attempted": False,
    }
    if fixture is not None:
        expected_kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
        if fixture["kind"] != expected_kind:
            raise ProtocolError("NO_FIXTURE", "fixture kind does not match the provider")
        try:
            summary = adapter.capabilities(fixture["path"])
        except ProtocolError as error:
            data["capabilities"] = None
            data["capabilities_error"] = error.code
            data["offline_contract_verified"] = False
        else:
            data["capabilities"] = {
                "device": summary.get("device"),
                "device_kind": summary.get("device_kind"),
                "max_qubits": summary.get("max_qubits"),
                "max_shots": summary.get("max_shots"),
                "gates": summary.get("gates"),
                "connectivity": summary.get("connectivity"),
                "cost": summary.get("cost"),
            }
            data["offline_contract_verified"] = True
    return data


def _discover(request: dict[str, Any]) -> dict[str, Any]:
    """Opt-in read-only SDK discovery. No job/reservation/spend is created."""

    provider = request["provider"]
    adapter = _adapter(provider)
    credential_env = _credential_env(request)
    if not credential_env:
        raise ProtocolError(
            "AUTH_REQUIRED",
            "live discovery requires an explicit credential environment reference",
        )
    device = request.get("device") or {}
    options = request.get("provider_options") or {}
    config = {
        "region": device.get("region"),
        "channel": options.get("channel"),
        "instance": options.get("instance"),
    }
    payload = adapter.discover(credential_env, config)
    payload["schema_version"] = 1
    payload["credential_reference"] = f"env:{credential_env}"
    payload["transport"] = _transport()
    return payload


def _capabilities(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    fixture = _require_fixture(request, kind)
    return adapter.capabilities(fixture)


def _plan(request: dict[str, Any], offline: bool) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    fixture = _require_fixture(request, kind)
    circuit = request["circuit"]
    if offline:
        return adapter.run_offline(fixture, circuit, _shots(request), _seed(request), _cost_policy(request))
    return adapter.plan(fixture, circuit, _shots(request), _seed(request), _cost_policy(request))


def _attempt_id(request: dict[str, Any]) -> str:
    attempt = request.get("attempt")
    if attempt and attempt.get("attempt_id"):
        return attempt["attempt_id"]
    return f"att-{uuid.uuid4().hex[:16]}"


def _transport() -> str:
    """Evidence class of the SDK objects used by this bridge invocation.

    A real live call uses the pinned SDK transport. Offline tests install an
    explicit interception wrapper and set ``QRT_PROVIDER_TRANSPORT`` so the
    result can never be mistaken for a hardware measurement.
    """

    value = os.environ.get("QRT_PROVIDER_TRANSPORT", "live_sdk")
    allowed = {"live_sdk", "intercepted_offline", "fixture_simulation"}
    return value if value in allowed else "unknown"


def _store(request: dict[str, Any]) -> AttemptStore:
    state_dir = request.get("state_dir")
    if not state_dir:
        raise ProtocolError(
            NOT_CONFIGURED, "a state_dir is required for provider submission/reconciliation"
        )
    return AttemptStore(state_dir)


def _submit(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    fixture = _require_fixture(request, kind)
    authorization = request.get("authorization")
    if authorization is None:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED,
            "live provider submission requires an explicitly armed authorization document",
        )
    if authorization.get("armed") is not True:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "authorization is not armed")
    circuit = request["circuit"]
    shots = _shots(request)
    seed = _seed(request)
    device = request.get("device") or {}
    credential_env = _credential_env(request)
    if not credential_env:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "live provider submission requires a credential env reference"
        )
    store = _store(request)
    attempt = request.get("attempt") or {}
    attempt_id = _attempt_id(request)
    fingerprint = request["request_id"] + ":" + str(len(circuit["qasm"]))
    capabilities = adapter.capabilities(fixture)
    cost_decision = decide_cost(
        capabilities.get("cost"),
        shots,
        authorization["max_cost_microusd"],
        False,
        max_quote_age_seconds=int(_cost_policy(request).get("max_quote_age_seconds", 86_400)),
    )
    budget = authorization["max_cost_microusd"]
    existing = store.get(attempt_id)
    if existing is not None:
        if existing.get("state") in {"intent", "submitted", "submission_unknown"}:
            raise ProtocolError(
                "SUBMISSION_UNKNOWN",
                "this attempt already has an unresolved submission; reconcile instead of resubmitting",
                details={
                    "attempt_id": attempt_id,
                    "state": str(existing.get("state")),
                },
            )
        if existing.get("external_id"):
            raise ProtocolError(
                "SUBMISSION_UNKNOWN",
                "this attempt already reached a terminal submission state; start a new attempt id",
                details={"attempt_id": attempt_id, "state": str(existing.get("state"))},
            )
    client_token = attempt.get("client_token")
    if provider == "aws-braket":
        if existing and existing.get("client_token"):
            client_token = existing["client_token"]
        if not client_token:
            from .braket_adapter import deterministic_client_token

            client_token = deterministic_client_token(attempt_id, fingerprint)
        store.begin(attempt_id, provider, fingerprint, client_token)
    else:
        store.begin(attempt_id, provider, fingerprint, None)
    options = request.get("provider_options") or {}
    config = {
        "region": (request.get("device") or {}).get("region"),
        "s3_bucket": (request.get("device") or {}).get("s3_bucket"),
        "s3_prefix": (request.get("device") or {}).get("s3_prefix"),
        "channel": options.get("channel"),
        "instance": options.get("instance"),
        "sampler_options": options.get("sampler_options"),
    }
    if provider == "ibm-quantum":
        result = adapter.submit(
            fixture,
            circuit,
            shots,
            seed,
            device.get("name") or "",
            authorization,
            credential_env,
            config,
            cost_decision,
            attempt_store=store,
            attempt_id=attempt_id,
        )
    else:
        result = adapter.submit(
            fixture,
            circuit,
            shots,
            seed,
            device.get("arn") or "",
            authorization,
            credential_env,
            config,
            cost_decision,
            attempt_store=store,
            attempt_id=attempt_id,
            client_token=client_token,
        )
    store.update(
        attempt_id,
        device=str(device.get("name") or device.get("arn") or ""),
        region=config.get("region"),
        s3_bucket=config.get("s3_bucket"),
        s3_prefix=config.get("s3_prefix"),
        shots=shots,
        seed=seed,
        usage=result.get("usage"),
    )
    result["attempt_id"] = attempt_id
    result["authorization"] = {
        "armed": True,
        "owner": authorization["owner"],
        "max_cost_microusd": authorization["max_cost_microusd"],
    }
    result["cost_reserved_microusd"] = min(
        int(result.get("cost_reserved_microusd", 0)), budget
    )
    result["transport"] = _transport()
    return result


def _reconcile(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    store = _store(request)
    attempt_id = _attempt_id(request)
    record = store.get(attempt_id)
    if record is None:
        raise ProtocolError(
            "JOB_LOST", "no durable attempt record exists for this attempt id"
        )
    external_id = record.get("external_id")
    if not external_id:
        raise ProtocolError(
            "SUBMISSION_UNKNOWN",
            "the attempt has no provider identifier; automatic resubmission is forbidden",
            details={"attempt_id": attempt_id, "state": str(record.get("state"))},
        )
    device = request.get("device") or {}
    credential_env = _credential_env(request)
    if not credential_env:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "live reconciliation requires a credential env reference"
        )
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    fixture = _require_fixture(request, kind)
    fixture_data = adapter.load_device(fixture) if provider == "aws-braket" else None
    options = request.get("provider_options") or {}
    config = {
        "region": device.get("region")
        or record.get("region")
        or (fixture_data or {}).get("region"),
        "s3_bucket": device.get("s3_bucket") or record.get("s3_bucket"),
        "s3_prefix": device.get("s3_prefix") or record.get("s3_prefix"),
        "channel": options.get("channel"),
        "instance": options.get("instance"),
    }
    if provider == "ibm-quantum":
        boundary = adapter.IbmRuntimeBoundary()
        service = boundary.create_service(credential_env, None, None, config["region"])
        job = boundary.get_job(service, external_id)
        provider_status = adapter._job_status_text(job)
        mapped, terminal = adapter.map_status(provider_status)
        payload = {
            "provider": provider,
            "attempt_id": attempt_id,
            "job_id": external_id,
            "status": mapped,
            "terminal": terminal,
            "raw_status": provider_status[:64],
            "usage": adapter.usage(job),
        }
        if mapped in {"COMPLETED", "FAILED", "CANCELLED", "PARTIAL"}:
            store.update(attempt_id, state=mapped.lower(), status=mapped)
    else:
        boundary = adapter.BraketBoundary()
        session = boundary.create_session(credential_env, config["region"])
        if not config["s3_bucket"] or not config["s3_prefix"]:
            raise ProtocolError(
                AUTHORIZATION_REQUIRED,
                "reconciliation requires the approved S3 bucket and prefix",
            )
        payload = adapter.poll(
            session, external_id, config["s3_bucket"], config["s3_prefix"]
        )
        payload.update({"attempt_id": attempt_id})
        if payload.get("terminal"):
            store.update(attempt_id, state=payload["status"].lower(), status=payload["status"])
    payload["transport"] = _transport()
    return payload


def _task_result(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    store = _store(request)
    attempt_id = _attempt_id(request)
    record = store.get(attempt_id)
    if record is None:
        raise ProtocolError("JOB_LOST", "no durable attempt record exists for this attempt id")
    external_id = record.get("external_id")
    if not external_id:
        raise ProtocolError(
            "SUBMISSION_UNKNOWN",
            "the attempt has no provider identifier; results cannot be fetched",
            details={"attempt_id": attempt_id, "state": str(record.get("state"))},
        )
    credential_env = _credential_env(request)
    if not credential_env:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "live result retrieval requires a credential env reference"
        )
    circuit = request["circuit"]
    shots = int(request.get("shots") or record.get("shots") or 0)
    if shots <= 0:
        raise ProtocolError(INVALID_REQUEST, "result retrieval requires the original shots")
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    fixture = _require_fixture(request, kind)
    device = request.get("device") or {}
    options = request.get("provider_options") or {}
    config = {
        "region": device.get("region") or record.get("region"),
        "s3_bucket": device.get("s3_bucket") or record.get("s3_bucket"),
        "s3_prefix": device.get("s3_prefix") or record.get("s3_prefix"),
        "channel": options.get("channel"),
        "instance": options.get("instance"),
    }
    seed = int(request.get("seed") or record.get("seed") or 0)
    if provider == "ibm-quantum":
        boundary = adapter.IbmRuntimeBoundary()
        service = boundary.create_service(credential_env, None, None, config["region"])
        payload = adapter.fetch_result(
            fixture, boundary, service, external_id, circuit, shots, seed
        )
    else:
        if not config["s3_bucket"] or not config["s3_prefix"]:
            raise ProtocolError(
                AUTHORIZATION_REQUIRED,
                "result retrieval requires the approved S3 bucket and prefix",
            )
        boundary = adapter.BraketBoundary()
        session = boundary.create_session(credential_env, config["region"])
        payload = adapter.result(
            session,
            external_id,
            config["s3_bucket"],
            config["s3_prefix"],
            circuit,
            shots,
        )
        payload["usage"] = {"status": "UNKNOWN", "source": "braket_usage_not_available"}
    payload.update(
        {
            "attempt_id": attempt_id,
            "device": record.get("device"),
            "region": config.get("region"),
            "transport": _transport(),
        }
    )
    store.update(
        attempt_id,
        state="completed",
        status=payload.get("status", "COMPLETED"),
        usage=payload.get("usage"),
    )
    return payload


def _cancel(request: dict[str, Any]) -> dict[str, Any]:
    provider = request["provider"]
    adapter = _adapter(provider)
    store = _store(request)
    attempt_id = _attempt_id(request)
    record = store.get(attempt_id)
    if record is None:
        raise ProtocolError("JOB_LOST", "no durable attempt record exists for this attempt id")
    external_id = record.get("external_id")
    if not external_id:
        raise ProtocolError(
            "SUBMISSION_UNKNOWN",
            "the attempt has no provider identifier; cancellation is not possible",
            details={"attempt_id": attempt_id, "state": str(record.get("state"))},
        )
    credential_env = _credential_env(request)
    if not credential_env:
        raise ProtocolError(
            AUTHORIZATION_REQUIRED, "live cancellation requires a credential env reference"
        )
    kind = "ibm-target" if provider == "ibm-quantum" else "braket-device"
    _require_fixture(request, kind)
    device = request.get("device") or {}
    options = request.get("provider_options") or {}
    config = {
        "region": device.get("region") or record.get("region"),
        "s3_bucket": device.get("s3_bucket") or record.get("s3_bucket"),
        "s3_prefix": device.get("s3_prefix") or record.get("s3_prefix"),
        "channel": options.get("channel"),
        "instance": options.get("instance"),
    }
    if provider == "ibm-quantum":
        boundary = adapter.IbmRuntimeBoundary()
        service = boundary.create_service(credential_env, None, None, config["region"])
        payload = adapter.cancel_job(boundary, service, external_id)
    else:
        if not config["s3_bucket"] or not config["s3_prefix"]:
            raise ProtocolError(
                AUTHORIZATION_REQUIRED,
                "cancellation requires the approved S3 bucket and prefix",
            )
        boundary = adapter.BraketBoundary()
        session = boundary.create_session(credential_env, config["region"])
        payload = adapter.cancel(
            session, external_id, config["s3_bucket"], config["s3_prefix"]
        )
    payload.update(
        {
            "attempt_id": attempt_id,
            "device": record.get("device"),
            "transport": _transport(),
            "billing_note": "cancellation is not proof that no provider execution or charge occurred",
        }
    )
    store.update(
        attempt_id,
        status=str(payload.get("status", "UNKNOWN")),
        usage=payload.get("usage"),
        cancel_requested=True,
    )
    return payload


def dispatch(request: dict[str, Any]) -> dict[str, Any]:
    command = request["command"]
    if command == "doctor":
        return _doctor(request)
    if command == "discover":
        return _discover(request)
    if command == "capabilities":
        return _capabilities(request)
    if command == "plan":
        return _plan(request, offline=False)
    if command == "run-offline":
        return _plan(request, offline=True)
    if command == "submit":
        return _submit(request)
    if command == "reconcile":
        return _reconcile(request)
    if command == "result":
        return _task_result(request)
    if command == "cancel":
        return _cancel(request)
    raise ProtocolError(INVALID_REQUEST, "unsupported bridge command")


def main() -> int:
    raw = sys.stdin.buffer.read()
    request: dict[str, Any] = {}
    env_names: list[str] = []
    try:
        request = load_request(raw)
        credential = request.get("credential")
        if credential:
            env_names.append(credential["env_var"])
        reply = make_success_reply(request, _jsonable(dispatch(request)))
    except ProtocolError as error:
        reply = make_error_reply(request or {"request_id": "unknown"}, error, env_names)
    except Exception as error:  # noqa: BLE001 - never leak a traceback or secret
        reply = make_error_reply(
            request or {"request_id": "unknown"},
            ProtocolError(INTERNAL, f"{type(error).__name__}: {error}"),
            env_names,
        )
    try:
        payload = json.dumps(reply, allow_nan=False, separators=(",", ":")).encode("utf-8")
    except (TypeError, ValueError):
        payload = json.dumps(
            make_error_reply(
                request or {"request_id": "unknown"},
                ProtocolError(INTERNAL, "bridge reply could not be serialized"),
                env_names,
            ),
            separators=(",", ":"),
        ).encode("utf-8")
    sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
