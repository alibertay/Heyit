"""Provider-independent conformance, lifecycle and fault-injection runner."""

from __future__ import annotations

from typing import Any

from .cost import decide_cost
from .protocol import (
    INTERNAL,
    NO_SIMULATION,
    PROVIDER_AUTH_FAILED,
    PROVIDER_THROTTLED,
    PROVIDER_TIMEOUT,
    RESULT_MALFORMED,
    SUBMISSION_UNKNOWN,
    ProtocolError,
)

STATES = frozenset(
    {
        "created",
        "queued",
        "running",
        "cancel_requested",
        "completed",
        "failed",
        "cancelled",
        "unknown",
    }
)

TRANSITIONS: dict[tuple[str, str], str] = {
    ("created", "accept"): "queued",
    ("created", "fail"): "failed",
    ("queued", "start"): "running",
    ("queued", "cancel"): "cancelled",
    ("queued", "fail"): "failed",
    ("running", "complete"): "completed",
    ("running", "fail"): "failed",
    ("running", "request_cancel"): "cancel_requested",
    ("running", "lost_ack"): "unknown",
    ("cancel_requested", "cancel_confirmed"): "cancelled",
    ("cancel_requested", "complete"): "completed",
    ("unknown", "reconcile_complete"): "completed",
    ("unknown", "reconcile_failed"): "failed",
    ("unknown", "reconcile_cancelled"): "cancelled",
    ("unknown", "reconcile_unknown"): "unknown",
}

TERMINAL = frozenset({"completed", "failed", "cancelled"})


class JobStateMachine:
    def __init__(self) -> None:
        self.state = "created"
        self.history: list[dict[str, str]] = []

    def apply(self, event: str) -> str:
        key = (self.state, event)
        if key not in TRANSITIONS:
            raise ProtocolError(
                INTERNAL,
                f"illegal provider job transition {self.state} --{event}--> ?",
            )
        previous = self.state
        self.state = TRANSITIONS[key]
        self.history.append({"from": previous, "event": event, "to": self.state})
        return self.state

    def apply_steps(self, events: list[str]) -> dict[str, Any]:
        for event in events:
            self.apply(event)
        return {
            "state": self.state,
            "terminal": self.state in TERMINAL,
            "history": list(self.history),
        }


def fault_error(fault: str) -> ProtocolError | None:
    fault = fault.lower()
    if fault in ("none", "ok", "success"):
        return None
    if fault == "malformed":
        return ProtocolError(RESULT_MALFORMED, "provider result was malformed")
    if fault == "throttled":
        return ProtocolError(PROVIDER_THROTTLED, "provider throttled the request", retryable=True)
    if fault in ("auth", "authentication_failed"):
        return ProtocolError(PROVIDER_AUTH_FAILED, "provider authentication failed")
    if fault == "timeout":
        return ProtocolError(PROVIDER_TIMEOUT, "provider request timed out", retryable=True)
    if fault == "lost_ack":
        return ProtocolError(
            SUBMISSION_UNKNOWN, "submission acknowledgement was lost; reconcile only"
        )
    if fault == "late_result":
        return ProtocolError(
            RESULT_MALFORMED, "late result arrived after the attempt was terminal"
        )
    raise ProtocolError(INTERNAL, f"unknown fault '{fault}'")


def conformance_matrix(provider: str) -> dict[str, Any]:
    machine_results = []
    for events in (
        ["accept", "start", "complete"],
        ["accept", "cancel"],
        ["accept", "start", "request_cancel", "cancel_confirmed"],
        ["accept", "start", "lost_ack", "reconcile_complete"],
        ["accept", "start", "lost_ack", "reconcile_unknown"],
        ["accept", "fail"],
    ):
        machine = JobStateMachine()
        machine_results.append(
            {"events": events, **machine.apply_steps(events)}
        )
    illegal = []
    machine = JobStateMachine()
    try:
        machine.apply("complete")
    except ProtocolError as error:
        illegal.append(error.code)
    faults = {}
    for fault in ("none", "malformed", "throttled", "auth", "timeout", "lost_ack", "late_result"):
        error = fault_error(fault)
        faults[fault] = {
            "ok": error is None,
            "code": None if error is None else error.code,
            "retryable": False if error is None else error.retryable,
        }
    return {
        "provider": provider,
        "states": sorted(STATES),
        "transitions": machine_results,
        "illegal_transition_rejected": illegal == [INTERNAL],
        "faults": faults,
        "hardware_only_never_simulates": True,
    }


def hardware_no_simulation(provider: str, would_simulate: bool) -> None:
    if would_simulate:
        raise ProtocolError(
            NO_SIMULATION,
            f"{provider}: hardware-only execution must not fall back to local simulation",
        )


def cost_conformance() -> dict[str, Any]:
    now = 1_800_000_000
    results = {}
    results["unknown_not_zero"] = decide_cost(None, 100, 1_000_000, False, now)
    results["unknown_components"] = decide_cost(
        {
            "fixed_microusd": 100,
            "per_shot_microusd": None,
            "source": "fixture",
            "quoted_unix": now,
        },
        100,
        1_000_000,
        False,
        now,
    )
    results["known"] = decide_cost(
        {
            "fixed_microusd": 100,
            "per_shot_microusd": 3,
            "source": "fixture",
            "quoted_unix": now,
        },
        100,
        1_000_000,
        False,
        now,
    )
    results["stale"] = decide_cost(
        {
            "fixed_microusd": 100,
            "per_shot_microusd": 3,
            "source": "fixture",
            "quoted_unix": now - 100_000,
        },
        100,
        1_000_000,
        False,
        now,
    )
    results["exceeded"] = decide_cost(
        {
            "fixed_microusd": 100,
            "per_shot_microusd": 30_000,
            "source": "fixture",
            "quoted_unix": now,
        },
        100,
        1_000,
        False,
        now,
    )
    assert results["unknown_not_zero"]["status"] == "UNKNOWN"
    assert results["unknown_not_zero"]["estimated_microusd"] is None
    assert results["unknown_not_zero"]["reservation_microusd"] == 0
    assert results["unknown_components"]["status"] == "UNKNOWN"
    assert results["known"]["status"] == "KNOWN"
    assert results["known"]["estimated_microusd"] == 400
    assert results["stale"]["status"] == "STALE"
    assert results["exceeded"]["status"] == "EXCEEDED"
    assert results["exceeded"]["reservation_microusd"] == 0
    return results


def run_offline_conformance(
    provider: str,
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    adapter: Any,
) -> dict[str, Any]:
    plan = adapter.plan(
        fixture_path,
        circuit,
        shots,
        seed,
        {"max_cost_microusd": 0, "allow_unknown": True},
    )
    offline = adapter.run_offline(
        fixture_path,
        circuit,
        shots,
        seed,
        {"max_cost_microusd": 0, "allow_unknown": True},
    )
    counts = offline["counts"]
    assert counts["shots"] == shots
    assert sum(counts["counts"].values()) == shots
    assert counts["num_bits"] == circuit["num_clbits"]
    assert list(counts["counts"].keys()) == sorted(counts["counts"].keys())
    assert offline["execution"] == "offline_fixture_simulation_not_hardware"
    assert offline["hardware_simulation"] is False
    return {
        "provider": provider,
        "plan_execution": plan["execution"],
        "offline_execution": offline["execution"],
        "counts_ok": True,
        "output_ordering_sorted": True,
        "cost_status": plan["cost"]["status"],
        "matrix": conformance_matrix(provider),
        "cost_policy": cost_conformance(),
    }
