"""QRT provider bridge (versioned, offline-first).

This package contains the isolated provider bridge used by the Rust runtime.
It only uses the Python standard library at import time; the pinned IBM and
Braket SDKs are imported lazily inside the adapter modules when a command
actually needs them. No provider authentication or network access happens at
import or during offline discovery/planning.

Security invariant: the protocol carries credential references (environment
variable names) only. Credential values are never serialized into requests,
replies, logs or exception messages.
"""

from .protocol import (
    AUTH_REQUIRED,
    AUTHORIZATION_REQUIRED,
    COST_EXCEEDED,
    COST_STALE,
    COST_UNKNOWN,
    DEVICE_NOT_ALLOWED,
    INTERNAL,
    INVALID_REQUEST,
    LIVE_REFUSED,
    NO_FIXTURE,
    NO_SIMULATION,
    NOT_CONFIGURED,
    PROTOCOL_VERSION,
    PROTOCOL_VIOLATION,
    PROVIDER_AUTH_FAILED,
    PROVIDER_THROTTLED,
    PROVIDER_TIMEOUT,
    RESULT_MALFORMED,
    SDK_NOT_INSTALLED,
    SUBMISSION_UNKNOWN,
    UNSUPPORTED,
    ProtocolError,
    load_request,
    make_error_reply,
    make_success_reply,
    redact_text,
    validate_reply,
)

__all__ = [
    "AUTH_REQUIRED",
    "AUTHORIZATION_REQUIRED",
    "COST_EXCEEDED",
    "COST_STALE",
    "COST_UNKNOWN",
    "DEVICE_NOT_ALLOWED",
    "INTERNAL",
    "INVALID_REQUEST",
    "LIVE_REFUSED",
    "NO_FIXTURE",
    "NO_SIMULATION",
    "NOT_CONFIGURED",
    "PROTOCOL_VERSION",
    "PROTOCOL_VIOLATION",
    "PROVIDER_AUTH_FAILED",
    "PROVIDER_THROTTLED",
    "PROVIDER_TIMEOUT",
    "RESULT_MALFORMED",
    "SDK_NOT_INSTALLED",
    "SUBMISSION_UNKNOWN",
    "UNSUPPORTED",
    "ProtocolError",
    "load_request",
    "make_error_reply",
    "make_success_reply",
    "redact_text",
    "validate_reply",
]
