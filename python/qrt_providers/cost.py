"""Explicit provider cost policy.

Estimates are never treated as invoices. Missing or stale price components stay
``UNKNOWN``/``STALE``; unknown is never zero. A hard budget can only be
guaranteed when every component is present and within the configured quote age.
"""

from __future__ import annotations

import time
from typing import Any


def decide_cost(
    cost: dict[str, Any] | None,
    shots: int,
    max_cost_microusd: int | None,
    allow_unknown: bool,
    now_unix: int | None = None,
    max_quote_age_seconds: int = 86_400,
) -> dict[str, Any]:
    now = int(time.time()) if now_unix is None else int(now_unix)
    if cost is None:
        return {
            "status": "UNKNOWN",
            "estimated_microusd": None,
            "reservation_microusd": 0,
            "billable": False,
            "reason": "no price metadata supplied",
        }
    fixed = cost.get("fixed_microusd")
    per_shot = cost.get("per_shot_microusd")
    source = cost.get("source")
    quoted = cost.get("quoted_unix")
    if not isinstance(source, str) or not source:
        return {
            "status": "UNKNOWN",
            "estimated_microusd": None,
            "reservation_microusd": 0,
            "billable": False,
            "reason": "price source is not documented",
        }
    if fixed is None or per_shot is None:
        status = "UNKNOWN"
        reason = "fixed or per-shot price component is unknown"
        estimated = None
    elif not isinstance(fixed, int) or not isinstance(per_shot, int) or fixed < 0 or per_shot < 0:
        status = "UNKNOWN"
        reason = "price metadata is malformed"
        estimated = None
    else:
        estimated = fixed + per_shot * shots
        if quoted is None:
            status = "UNKNOWN"
            reason = "price quote has no timestamp"
        elif not isinstance(quoted, int) or quoted < 0:
            status = "UNKNOWN"
            reason = "price quote timestamp is malformed"
        elif now - quoted > max_quote_age_seconds:
            status = "STALE"
            reason = "price quote is older than the allowed age"
        else:
            status = "KNOWN"
            reason = "dated price quote from capability metadata"
    if status == "KNOWN":
        if max_cost_microusd is not None and estimated > max_cost_microusd:
            return {
                "status": "EXCEEDED",
                "estimated_microusd": estimated,
                "reservation_microusd": 0,
                "billable": False,
                "reason": "estimated provider cost exceeds the hard budget",
            }
        return {
            "status": "KNOWN",
            "estimated_microusd": estimated,
            "reservation_microusd": estimated,
            "billable": not allow_unknown,
            "reason": reason,
        }
    return {
        "status": status,
        "estimated_microusd": None,
        "reservation_microusd": 0,
        "billable": False,
        "reason": reason,
    }


def usable_for_live(decision: dict[str, Any]) -> bool:
    return decision.get("status") == "KNOWN" and decision.get("reservation_microusd", 0) >= 0
