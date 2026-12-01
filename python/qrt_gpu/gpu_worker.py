#!/usr/bin/env python3
"""Isolated one-shot CUDA state-vector worker using the shared CuPy engine.

The persistent daemon is ``gpu_daemon.py``; this file remains the compatible
process-per-job path for isolation and for callers that explicitly request it.
There is no CPU fallback: if CUDA is unavailable the worker reports a typed
``backend_unavailable`` error and exits non-zero. Dynamic circuits are rejected.
"""
from __future__ import annotations

import json
import sys
import time

from gpu_engine import error_document, run


def main() -> int:
    try:
        request = json.load(sys.stdin)
    except Exception as error:  # noqa: BLE001
        print(json.dumps(error_document(error)))
        return 1
    profile = isinstance(request, dict) and bool(request.get("profile"))
    started = time.perf_counter()
    try:
        document = run(request)
    except Exception as error:  # noqa: BLE001
        print(json.dumps(error_document(error)))
        return 1
    document["serialization_started_unix_ms"] = int(time.time() * 1000)
    encode_started = time.perf_counter()
    try:
        payload = json.dumps(document, separators=(",", ":"), allow_nan=False)
    except Exception as error:  # noqa: BLE001
        print(json.dumps(error_document(error)))
        return 1
    serialization_seconds = time.perf_counter() - encode_started
    metadata = document.setdefault("metadata", {})
    timings = metadata.setdefault("timings", {})
    timings["serialization_seconds"] = serialization_seconds
    timings["script_wall_seconds"] = time.perf_counter() - started
    if not profile:
        # The timing document is still small and useful; profile only documents
        # intent in the request. Keeping the schema stable avoids two paths.
        pass
    print(json.dumps(document, separators=(",", ":"), allow_nan=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
