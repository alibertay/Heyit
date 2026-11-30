"""Durable attempt journal for ambiguous submissions.

An attempt record is written *before* any provider write. The provider-specific
idempotency token (where the API supports one) is stored before submission and
is never regenerated for the same attempt. A lost acknowledgement yields
``submission_unknown``; callers must reconcile instead of blindly retrying.
"""

from __future__ import annotations

import json
import os
import tempfile
import time
from pathlib import Path
from typing import Any

from .protocol import INTERNAL, ProtocolError

STATE_SCHEMA_VERSION = 1
MAX_STATE_BYTES = 1024 * 1024

STATES = frozenset(
    {
        "intent",
        "submitted",
        "submission_unknown",
        "completed",
        "failed",
        "cancelled",
        "unknown",
    }
)


class AttemptStore:
    def __init__(self, directory: str | Path) -> None:
        self.directory = Path(directory)
        self.path = self.directory / "provider_attempts.json"

    def _load(self) -> dict[str, Any]:
        if not self.path.exists():
            return {"schema_version": STATE_SCHEMA_VERSION, "attempts": {}}
        try:
            raw = self.path.read_bytes()
        except OSError as error:
            raise ProtocolError(INTERNAL, f"cannot read provider attempt journal: {error}") from error
        if len(raw) > MAX_STATE_BYTES:
            raise ProtocolError(INTERNAL, "provider attempt journal is too large")
        try:
            document = json.loads(raw.decode("utf-8"))
        except (ValueError, UnicodeDecodeError) as error:
            raise ProtocolError(INTERNAL, "provider attempt journal is corrupted") from error
        if not isinstance(document, dict):
            raise ProtocolError(INTERNAL, "provider attempt journal has an invalid shape")
        if document.get("schema_version") != STATE_SCHEMA_VERSION:
            raise ProtocolError(INTERNAL, "provider attempt journal schema is unsupported")
        if not isinstance(document.get("attempts"), dict):
            raise ProtocolError(INTERNAL, "provider attempt journal has no attempts map")
        return document

    def _save(self, document: dict[str, Any]) -> None:
        self.directory.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(document, indent=2, sort_keys=True).encode("utf-8")
        if len(payload) > MAX_STATE_BYTES:
            raise ProtocolError(INTERNAL, "provider attempt journal would exceed its size limit")
        handle, temp_name = tempfile.mkstemp(
            prefix=".provider-attempts-", suffix=".tmp", dir=str(self.directory)
        )
        try:
            with os.fdopen(handle, "wb") as stream:
                stream.write(payload)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(temp_name, self.path)
        finally:
            if os.path.exists(temp_name):
                try:
                    os.unlink(temp_name)
                except OSError:
                    pass

    def get(self, attempt_id: str) -> dict[str, Any] | None:
        return self._load()["attempts"].get(attempt_id)

    def begin(
        self,
        attempt_id: str,
        provider: str,
        request_fingerprint: str,
        client_token: str | None,
    ) -> dict[str, Any]:
        document = self._load()
        existing = document["attempts"].get(attempt_id)
        if existing is not None:
            return existing
        record = {
            "attempt_id": attempt_id,
            "provider": provider,
            "request_fingerprint": request_fingerprint,
            "client_token": client_token,
            "external_id": None,
            "state": "intent",
            "status": None,
            "usage": None,
            "updated_unix": int(time.time()),
        }
        document["attempts"][attempt_id] = record
        self._save(document)
        return record

    def update(self, attempt_id: str, **fields: Any) -> dict[str, Any]:
        document = self._load()
        record = document["attempts"].get(attempt_id)
        if record is None:
            raise ProtocolError(INTERNAL, "provider attempt journal has no such attempt")
        if "state" in fields and fields["state"] not in STATES:
            raise ProtocolError(INTERNAL, "invalid provider attempt state")
        record.update(fields)
        record["updated_unix"] = int(time.time())
        document["attempts"][attempt_id] = record
        self._save(document)
        return record
