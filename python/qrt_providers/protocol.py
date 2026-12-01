"""Versioned provider bridge protocol with strict, hostile-input validation.

The wire format is JSON. Both directions are validated with exact key sets:
unknown fields, wrong types, out-of-range sizes and unknown enums are rejected
before an adapter sees a message. Every reply is bounded and typed. Error
messages are redacted; credential *values* are never accepted as protocol
fields.
"""

from __future__ import annotations

import json
import math
import os
import re
from typing import Any, Iterable

PROTOCOL_VERSION = 1
MAX_MESSAGE_BYTES = 4 * 1024 * 1024
MAX_QASM_BYTES = 2 * 1024 * 1024
MAX_ORDINARY_STRING = 64 * 1024
MAX_OPERATIONS = 20_000
MAX_MEASUREMENTS = 4_096
MAX_TREE_NODES = 200_000
MAX_TREE_DEPTH = 12

PROVIDERS = ("ibm-quantum", "aws-braket")
COMMANDS = (
    "doctor",
    "discover",
    "capabilities",
    "plan",
    "run-offline",
    "submit",
    "reconcile",
    "result",
    "cancel",
)
GATE_ARITY = {
    "id": 1,
    "x": 1,
    "y": 1,
    "z": 1,
    "h": 1,
    "s": 1,
    "sdg": 1,
    "t": 1,
    "tdg": 1,
    "rx": 1,
    "ry": 1,
    "rz": 1,
    "cx": 2,
    "cz": 2,
    "swap": 2,
    "cp": 2,
}
ANGLE_GATES = frozenset({"rx", "ry", "rz", "cp"})

INVALID_REQUEST = "INVALID_REQUEST"
PROTOCOL_VIOLATION = "PROTOCOL_VIOLATION"
INTERNAL = "INTERNAL"
UNSUPPORTED = "UNSUPPORTED"
SDK_NOT_INSTALLED = "SDK_NOT_INSTALLED"
NOT_CONFIGURED = "NOT_CONFIGURED"
NO_FIXTURE = "NO_FIXTURE"
DEVICE_NOT_ALLOWED = "DEVICE_NOT_ALLOWED"
AUTH_REQUIRED = "AUTH_REQUIRED"
AUTHORIZATION_REQUIRED = "AUTHORIZATION_REQUIRED"
LIVE_REFUSED = "LIVE_REFUSED"
COST_EXCEEDED = "COST_EXCEEDED"
COST_UNKNOWN = "COST_UNKNOWN"
COST_STALE = "COST_STALE"
PROVIDER_THROTTLED = "PROVIDER_THROTTLED"
PROVIDER_AUTH_FAILED = "PROVIDER_AUTH_FAILED"
PROVIDER_TIMEOUT = "PROVIDER_TIMEOUT"
SUBMISSION_UNKNOWN = "SUBMISSION_UNKNOWN"
JOB_LOST = "JOB_LOST"
RESULT_MALFORMED = "RESULT_MALFORMED"
CANCELLED = "CANCELLED"
JOB_FAILED = "JOB_FAILED"
NO_SIMULATION = "NO_SIMULATION"

ERROR_CODES = frozenset(
    {
        INVALID_REQUEST,
        PROTOCOL_VIOLATION,
        INTERNAL,
        UNSUPPORTED,
        SDK_NOT_INSTALLED,
        NOT_CONFIGURED,
        NO_FIXTURE,
        DEVICE_NOT_ALLOWED,
        AUTH_REQUIRED,
        AUTHORIZATION_REQUIRED,
        LIVE_REFUSED,
        COST_EXCEEDED,
        COST_UNKNOWN,
        COST_STALE,
        PROVIDER_THROTTLED,
        PROVIDER_AUTH_FAILED,
        PROVIDER_TIMEOUT,
        SUBMISSION_UNKNOWN,
        JOB_LOST,
        RESULT_MALFORMED,
        CANCELLED,
        JOB_FAILED,
        NO_SIMULATION,
    }
)

_SAFE_ID = re.compile(r"^[A-Za-z0-9_.:-]{4,128}$")
_SAFE_ENV = re.compile(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$")
_SAFE_CLIENT_TOKEN = re.compile(r"^[A-Za-z0-9-]{8,64}$")
_SAFE_GATE_NAME = frozenset(GATE_ARITY)
_SAFE_BUCKET = re.compile(r"^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$")
_SAFE_REGION = re.compile(r"^[a-z]{2}(-[a-z]+)+-\d{1,2}$")
_SAFE_ARN = re.compile(r"^[A-Za-z0-9_:/+=,.@-]{1,256}$")

_BANNED_KEYS = frozenset(
    {
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "accesskey",
        "secretkey",
        "privatekey",
        "credentialvalue",
        "sessiontoken",
        "bearertoken",
        "authorizationtoken",
        "secretaccesskey",
    }
)
_SECRET_PATTERNS = (
    re.compile(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{8,}"),
    re.compile(r"AKIA[0-9A-Z]{16}"),
    re.compile(r"(?i)(aws_secret_access_key\s*[=:]\s*)\S+"),
    re.compile(r"(?i)((?:api[_-]?key|token|secret)\s*[=:]\s*)\S{8,}"),
)


class ProtocolError(Exception):
    """A typed failure safe to serialize to the bridge reply."""

    def __init__(
        self,
        code: str,
        message: str,
        retryable: bool = False,
        details: dict[str, str] | None = None,
    ) -> None:
        if code not in ERROR_CODES:
            code = INTERNAL
        super().__init__(message)
        self.code = code
        self.message = str(message)[:500]
        self.retryable = bool(retryable)
        self.details = dict(details or {})


def _fail(path: str, message: str) -> None:
    raise ProtocolError(INVALID_REQUEST, f"{path}: {message}")


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _is_number(value: Any) -> bool:
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and math.isfinite(float(value))
    )


def _check_object(value: Any, path: str, required: Iterable[str], optional: Iterable[str]):
    if not isinstance(value, dict):
        _fail(path, "must be an object")
    allowed = set(required) | set(optional)
    for key in value:
        if not isinstance(key, str) or len(key) > 128:
            _fail(path, "contains an invalid key")
        if key not in allowed:
            _fail(path, f"unknown field '{key}'")
    for key in required:
        if key not in value:
            _fail(path, f"missing required field '{key}'")
    return value


def _check_str(value: Any, path: str, min_len: int, max_len: int) -> str:
    if not isinstance(value, str):
        _fail(path, "must be a string")
    if not (min_len <= len(value) <= max_len):
        _fail(path, f"length must be between {min_len} and {max_len}")
    if "\x00" in value:
        _fail(path, "must not contain NUL")
    return value


def _check_int(value: Any, path: str, minimum: int, maximum: int) -> int:
    if not _is_int(value):
        _fail(path, "must be an integer")
    if not (minimum <= value <= maximum):
        _fail(path, f"must be between {minimum} and {maximum}")
    return value


def _check_bool(value: Any, path: str) -> bool:
    if not isinstance(value, bool):
        _fail(path, "must be a boolean")
    return value


def _check_matching(value: Any, path: str, pattern: re.Pattern[str], label: str) -> str:
    text = _check_str(value, path, 1, 256)
    if not pattern.fullmatch(text):
        _fail(path, f"is not a valid {label}")
    return text


def _scan_tree(value: Any, path: str = "$", depth: int = 0, counter: list[int] | None = None):
    if counter is None:
        counter = [0]
    counter[0] += 1
    if counter[0] > MAX_TREE_NODES:
        _fail(path, "message has too many values")
    if depth > MAX_TREE_DEPTH:
        _fail(path, "message nesting is too deep")
    if isinstance(value, dict):
        if len(value) > 1_000:
            _fail(path, "object has too many fields")
        for key, item in value.items():
            if not isinstance(key, str):
                _fail(path, "object keys must be strings")
            if len(key) > 128:
                _fail(path, "object key is too long")
            normalized = re.sub(r"[^a-z0-9]", "", key.lower())
            if normalized in _BANNED_KEYS:
                raise ProtocolError(
                    INVALID_REQUEST,
                    f"{path}: secret-bearing field '{key}' is forbidden; use an env: reference only",
                )
            _scan_tree(item, f"{path}.{key}", depth + 1, counter)
    elif isinstance(value, list):
        if len(value) > MAX_OPERATIONS:
            _fail(path, "array has too many entries")
        for index, item in enumerate(value):
            _scan_tree(item, f"{path}[{index}]", depth + 1, counter)
    elif isinstance(value, float) and not math.isfinite(value):
        _fail(path, "non-finite number is forbidden")
    elif not isinstance(value, (str, int, float, bool, type(None))):
        _fail(path, "unsupported JSON value type")


def _validate_credential(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(value, path, ("env_var",), ())
    _check_matching(value["env_var"], f"{path}.env_var", _SAFE_ENV, "environment variable name")


def _validate_fixture(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(value, path, ("path", "kind"), ())
    _check_str(value["path"], f"{path}.path", 1, 1024)
    if value["kind"] not in ("ibm-target", "braket-device"):
        _fail(f"{path}.kind", "expected 'ibm-target' or 'braket-device'")


def _validate_s3(value: dict[str, Any], path: str) -> None:
    bucket = value.get("s3_bucket")
    prefix = value.get("s3_prefix")
    if bucket is not None:
        _check_matching(bucket, f"{path}.s3_bucket", _SAFE_BUCKET, "S3 bucket name")
    if prefix is not None:
        prefix_text = _check_str(prefix, f"{path}.s3_prefix", 1, 512)
        if prefix_text.startswith("/") or "\\" in prefix_text or ".." in prefix_text:
            _fail(f"{path}.s3_prefix", "must be a safe relative key prefix")


def _validate_circuit(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(
        value,
        path,
        ("qasm", "num_qubits", "num_clbits", "measurements", "operations"),
        ("bindings",),
    )
    _check_str(value["qasm"], f"{path}.qasm", 1, MAX_QASM_BYTES)
    num_qubits = _check_int(value["num_qubits"], f"{path}.num_qubits", 1, 4096)
    num_clbits = _check_int(value["num_clbits"], f"{path}.num_clbits", 0, 4096)
    measurements = value["measurements"]
    if not isinstance(measurements, list) or len(measurements) > MAX_MEASUREMENTS:
        _fail(f"{path}.measurements", "must be a bounded array")
    seen_clbits: set[int] = set()
    seen_qubits: set[int] = set()
    for index, pair in enumerate(measurements):
        if not isinstance(pair, list) or len(pair) != 2:
            _fail(f"{path}.measurements[{index}]", "must be [qubit, clbit]")
        qubit = _check_int(pair[0], f"{path}.measurements[{index}][0]", 0, num_qubits - 1)
        clbit = _check_int(pair[1], f"{path}.measurements[{index}][1]", 0, num_clbits - 1)
        if clbit in seen_clbits:
            _fail(f"{path}.measurements[{index}]", "duplicate classical bit mapping")
        if qubit in seen_qubits:
            _fail(f"{path}.measurements[{index}]", "duplicate qubit measurement is unsupported")
        seen_clbits.add(clbit)
        seen_qubits.add(qubit)
    if measurements and num_clbits == 0:
        _fail(f"{path}.measurements", "measurements require at least one classical bit")
    operations = value["operations"]
    if not isinstance(operations, list) or len(operations) > MAX_OPERATIONS:
        _fail(f"{path}.operations", "must be a bounded array")
    for index, operation in enumerate(operations):
        op_path = f"{path}.operations[{index}]"
        _check_object(operation, op_path, ("name", "qubits"), ("angle",))
        name = operation["name"]
        if name not in _SAFE_GATE_NAME:
            _fail(f"{op_path}.name", "unknown gate name")
        qubits = operation["qubits"]
        arity = GATE_ARITY[name]
        if not isinstance(qubits, list) or len(qubits) != arity:
            _fail(f"{op_path}.qubits", f"gate '{name}' expects {arity} qubits")
        for j, qubit in enumerate(qubits):
            _check_int(qubit, f"{op_path}.qubits[{j}]", 0, num_qubits - 1)
        if len(set(qubits)) != arity:
            _fail(f"{op_path}.qubits", "qubits must be distinct")
        angle = operation.get("angle")
        if name in ANGLE_GATES:
            if angle is None or not _is_number(angle):
                _fail(f"{op_path}.angle", "rotation gates require a finite angle")
        elif angle is not None:
            _fail(f"{op_path}.angle", "angle is only valid for rotation gates")
    bindings = value.get("bindings", {})
    if not isinstance(bindings, dict) or len(bindings) > 128:
        _fail(f"{path}.bindings", "must be a small object")
    for key, item in bindings.items():
        if not isinstance(key, str) or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]{0,63}", key):
            _fail(f"{path}.bindings", "invalid parameter name")
        if not _is_number(item):
            _fail(f"{path}.bindings.{key}", "binding must be a finite number")


def _validate_cost(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(
        value,
        path,
        ("max_cost_microusd",),
        ("allow_unknown", "max_quote_age_seconds"),
    )
    _check_int(value["max_cost_microusd"], f"{path}.max_cost_microusd", 0, 10**12)
    if "allow_unknown" in value:
        _check_bool(value["allow_unknown"], f"{path}.allow_unknown")
    if "max_quote_age_seconds" in value:
        _check_int(value["max_quote_age_seconds"], f"{path}.max_quote_age_seconds", 1, 31_536_000)


def _validate_authorization(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(
        value,
        path,
        ("armed", "owner", "allow_live", "device_allowlist", "max_cost_microusd"),
        ("region", "s3_bucket", "s3_prefix"),
    )
    if _check_bool(value["armed"], f"{path}.armed") is not True:
        _fail(f"{path}.armed", "must be true to arm live access")
    if _check_bool(value["allow_live"], f"{path}.allow_live") is not True:
        _fail(f"{path}.allow_live", "must be true to arm live access")
    _check_str(value["owner"], f"{path}.owner", 1, 128)
    _check_int(value["max_cost_microusd"], f"{path}.max_cost_microusd", 1, 10**12)
    allowlist = value["device_allowlist"]
    if not isinstance(allowlist, list) or not (1 <= len(allowlist) <= 64):
        _fail(f"{path}.device_allowlist", "must contain 1..64 devices")
    for index, device in enumerate(allowlist):
        _check_matching(device, f"{path}.device_allowlist[{index}]", _SAFE_ARN, "device id/ARN")
    if "region" in value:
        _check_matching(value["region"], f"{path}.region", _SAFE_REGION, "region")
    _validate_s3(value, path)


def _validate_device(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(
        value,
        path,
        (),
        ("name", "arn", "region", "s3_bucket", "s3_prefix"),
    )
    if "name" in value:
        _check_str(value["name"], f"{path}.name", 1, 256)
    if "arn" in value:
        _check_matching(value["arn"], f"{path}.arn", _SAFE_ARN, "device ARN")
    if "region" in value:
        _check_matching(value["region"], f"{path}.region", _SAFE_REGION, "region")
    _validate_s3(value, path)


def _validate_provider_options(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(value, path, (), ("channel", "instance", "sampler_options"))
    if "channel" in value and value["channel"] is not None:
        _check_matching(value["channel"], f"{path}.channel", _SAFE_ID, "provider channel")
    if "instance" in value and value["instance"] is not None:
        _check_str(value["instance"], f"{path}.instance", 1, 128)
    if "sampler_options" in value and value["sampler_options"] is not None:
        if not isinstance(value["sampler_options"], dict) or len(value["sampler_options"]) > 64:
            _fail(f"{path}.sampler_options", "must be a small object")


def _validate_attempt(value: Any, path: str) -> None:
    if value is None:
        return
    _check_object(value, path, ("attempt_id",), ("client_token", "external_id"))
    _check_matching(value["attempt_id"], f"{path}.attempt_id", _SAFE_ID, "attempt id")
    if value.get("client_token") is not None:
        _check_matching(
            value["client_token"], f"{path}.client_token", _SAFE_CLIENT_TOKEN, "client token"
        )
    if value.get("external_id") is not None:
        _check_matching(value["external_id"], f"{path}.external_id", _SAFE_ARN, "external id")


_TOP_REQUIRED = ("protocol_version", "request_id", "command", "provider")
_TOP_OPTIONAL = (
    "credential",
    "fixture",
    "circuit",
    "shots",
    "seed",
    "timeout_seconds",
    "authorization",
    "cost",
    "device",
    "state_dir",
    "attempt",
    "provider_options",
)


def validate_request(document: Any) -> dict[str, Any]:
    _scan_tree(document)
    request = _check_object(document, "$", _TOP_REQUIRED, _TOP_OPTIONAL)
    if not _is_int(request["protocol_version"]) or request["protocol_version"] != PROTOCOL_VERSION:
        raise ProtocolError(
            PROTOCOL_VIOLATION,
            f"$.protocol_version: unsupported protocol version {request['protocol_version']!r}",
        )
    _check_matching(request["request_id"], "$.request_id", _SAFE_ID, "request id")
    if request["command"] not in COMMANDS:
        _fail("$.command", "unknown command")
    if request["provider"] not in PROVIDERS:
        _fail("$.provider", "unknown provider")
    _validate_credential(request.get("credential"), "$.credential")
    _validate_fixture(request.get("fixture"), "$.fixture")
    _validate_circuit(request.get("circuit"), "$.circuit")
    if "shots" in request:
        _check_int(request["shots"], "$.shots", 1, 1_000_000)
    if "seed" in request:
        _check_int(request["seed"], "$.seed", 0, 2**63 - 1)
    if "timeout_seconds" in request:
        _check_int(request["timeout_seconds"], "$.timeout_seconds", 1, 3600)
    _validate_cost(request.get("cost"), "$.cost")
    if request["command"] == "submit":
        _validate_authorization(request.get("authorization"), "$.authorization")
    elif request.get("authorization") is not None:
        _fail("$.authorization", "authorization is only valid for the submit command")
    _validate_device(request.get("device"), "$.device")
    if "state_dir" in request and request["state_dir"] is not None:
        state_dir = _check_str(request["state_dir"], "$.state_dir", 1, 1024)
        if ".." in state_dir.replace("\\", "/").split("/"):
            _fail("$.state_dir", "must not contain parent-directory segments")
    _validate_attempt(request.get("attempt"), "$.attempt")
    _validate_provider_options(request.get("provider_options"), "$.provider_options")
    circuit_commands = {"plan", "run-offline", "submit", "result"}
    if request["command"] in circuit_commands and request.get("circuit") is None:
        _fail("$.circuit", "is required for this command")
    return request


def load_request(raw: bytes) -> dict[str, Any]:
    if not isinstance(raw, (bytes, bytearray)):
        raise ProtocolError(INVALID_REQUEST, "request must be raw bytes")
    if len(raw) > MAX_MESSAGE_BYTES:
        raise ProtocolError(INVALID_REQUEST, "request exceeds the message size limit")
    try:
        text = bytes(raw).decode("utf-8", "strict")
    except UnicodeDecodeError as error:
        raise ProtocolError(INVALID_REQUEST, f"request is not valid UTF-8: {error}") from error
    try:
        document = json.loads(
            text,
            parse_constant=lambda value: (_ for _ in ()).throw(
                ValueError(f"non-finite JSON constant {value}")
            ),
        )
    except (ValueError, json.JSONDecodeError) as error:
        raise ProtocolError(INVALID_REQUEST, f"request is not valid JSON: {error}") from error
    return validate_request(document)


def _bounded_data(value: Any) -> None:
    encoded = json.dumps(value, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(encoded) > MAX_MESSAGE_BYTES - 4096:
        raise ProtocolError(INTERNAL, "reply data exceeds the bridge size limit")
    _scan_tree(value, "$.data")


def make_success_reply(request: dict[str, Any], data: Any) -> dict[str, Any]:
    if not isinstance(data, dict):
        raise ProtocolError(INTERNAL, "success reply data must be an object")
    _bounded_data(data)
    return {
        "protocol_version": PROTOCOL_VERSION,
        "request_id": request["request_id"],
        "ok": True,
        "provider": request["provider"],
        "command": request["command"],
        "data": data,
        "error": None,
    }


def make_error_reply(
    request: dict[str, Any],
    error: ProtocolError | Exception,
    env_names: Iterable[str] = (),
) -> dict[str, Any]:
    if isinstance(error, ProtocolError):
        code = error.code if error.code in ERROR_CODES else INTERNAL
        message = error.message
        retryable = error.retryable
        details = error.details
    else:
        code = INTERNAL
        message = f"{type(error).__name__}: {error}"
        retryable = False
        details = {}
    safe_details: dict[str, str] = {}
    for index, (key, value) in enumerate(details.items()):
        if index >= 16:
            break
        if not isinstance(key, str) or len(key) > 64 or not re.fullmatch(
            r"[A-Za-z0-9_.:-]+", key
        ):
            continue
        safe_details[key] = redact_text(str(value), env_names)[:256]
    return {
        "protocol_version": PROTOCOL_VERSION,
        "request_id": request.get("request_id", "unknown"),
        "ok": False,
        "provider": request.get("provider", "unknown")
        if request.get("provider") in PROVIDERS
        else "unknown",
        "command": request.get("command", "unknown")
        if request.get("command") in COMMANDS
        else "unknown",
        "data": None,
        "error": {
            "code": code,
            "message": redact_text(message, env_names)[:500],
            "retryable": bool(retryable),
            "details": safe_details,
        },
    }


_REPLY_REQUIRED = (
    "protocol_version",
    "request_id",
    "ok",
    "provider",
    "command",
    "data",
    "error",
)


def validate_reply(document: Any, expected_request_id: str | None = None) -> dict[str, Any]:
    _scan_tree(document)
    reply = _check_object(document, "$reply", _REPLY_REQUIRED, ())
    if not _is_int(reply["protocol_version"]) or reply["protocol_version"] != PROTOCOL_VERSION:
        raise ProtocolError(PROTOCOL_VIOLATION, "reply has an unsupported protocol version")
    _check_matching(reply["request_id"], "$reply.request_id", _SAFE_ID, "request id")
    if expected_request_id is not None and reply["request_id"] != expected_request_id:
        raise ProtocolError(PROTOCOL_VIOLATION, "reply request_id does not match the request")
    _check_bool(reply["ok"], "$reply.ok")
    if reply["provider"] not in PROVIDERS and reply["provider"] != "unknown":
        raise ProtocolError(PROTOCOL_VIOLATION, "reply has an unknown provider")
    if reply["command"] not in COMMANDS and reply["command"] != "unknown":
        raise ProtocolError(PROTOCOL_VIOLATION, "reply has an unknown command")
    if reply["ok"]:
        if reply["error"] is not None:
            raise ProtocolError(PROTOCOL_VIOLATION, "successful reply carries an error")
        if not isinstance(reply["data"], dict):
            raise ProtocolError(PROTOCOL_VIOLATION, "successful reply must carry object data")
        _bounded_data(reply["data"])
    else:
        if reply["data"] is not None:
            raise ProtocolError(PROTOCOL_VIOLATION, "failed reply carries data")
        error = _check_object(
            reply["error"],
            "$reply.error",
            ("code", "message", "retryable", "details"),
            (),
        )
        if error["code"] not in ERROR_CODES:
            raise ProtocolError(PROTOCOL_VIOLATION, "reply has an unknown error code")
        _check_str(error["message"], "$reply.error.message", 0, 500)
        _check_bool(error["retryable"], "$reply.error.retryable")
        details = error["details"]
        if not isinstance(details, dict) or len(details) > 16:
            raise ProtocolError(PROTOCOL_VIOLATION, "reply error details are invalid")
        for key, value in details.items():
            if not isinstance(key, str) or not re.fullmatch(r"[A-Za-z0-9_.:-]{1,64}", key):
                raise ProtocolError(PROTOCOL_VIOLATION, "reply error detail key is invalid")
            _check_str(value, f"$reply.error.details.{key}", 0, 256)
    return reply


def redact_text(text: str, env_names: Iterable[str] = ()) -> str:
    """Redact credential values and token-like material from diagnostics."""

    redacted = str(text)
    for name in env_names:
        if not isinstance(name, str) or not _SAFE_ENV.fullmatch(name):
            continue
        value = os.environ.get(name)
        if value and len(value) >= 4:
            redacted = redacted.replace(value, "[REDACTED]")
    redacted = _SECRET_PATTERNS[0].sub(r"\1[REDACTED]", redacted)
    redacted = _SECRET_PATTERNS[1].sub("AKIA[REDACTED]", redacted)
    redacted = _SECRET_PATTERNS[2].sub(r"\1[REDACTED]", redacted)
    redacted = _SECRET_PATTERNS[3].sub(r"\1[REDACTED]", redacted)
    return redacted

