"""Assertions executed inside an isolated venv with the installed QRT wheel."""
from __future__ import annotations

import json
import sys
from pathlib import Path

from qrt import (
    Circuit,
    EstimateResult,
    Policy,
    Pauli,
    QrtInvalidInput,
    Runtime,
    SampleResult,
)


def expect_raises(exception, fn):
    try:
        fn()
    except exception:
        return
    raise AssertionError(f"expected {exception.__name__}")


def main() -> int:
    rt = Runtime.local()
    bell = Circuit(2).h(0).cx(0, 1)
    sampled = rt.sample(
        bell.measure_all(),
        shots=10_000,
        seed=42,
        policy=Policy(mode="simulation", max_provider_cost_usd="0"),
    )
    assert isinstance(sampled, SampleResult)
    counts = sampled.counts
    assert sum(counts.values()) == 10_000, counts
    assert set(counts) <= {"00", "11"}, counts
    assert sampled.backend == "local-statevector"
    assert sampled.provenance.seed == 42
    assert sampled.provenance.input_hash
    assert sampled.provenance.plan_hash

    exact = rt.expect(bell, Pauli("ZZ"), seed=7)
    assert isinstance(exact, EstimateResult)
    assert exact.exact and abs(exact.value - 1.0) < 1e-12
    assert exact.stop_reason == "exact"

    adaptive = rt.expect(
        bell,
        Pauli("XX"),
        abs_error=0.05,
        confidence=0.9,
        max_shots=8192,
        seed=9,
    )
    assert not adaptive.exact
    assert adaptive.interval is not None
    lower, upper = adaptive.interval
    assert lower <= adaptive.value <= upper
    assert adaptive.stop_reason in {"target_reached", "max_shots_reached"}
    assert adaptive.provenance.backend == "local-statevector"

    fixed = rt.expect(bell, "ZZ", shots=512, confidence=0.9, seed=3)
    assert not fixed.exact
    assert fixed.stop_reason == "fixed_n"
    assert fixed.interval is not None

    expect_raises(QrtInvalidInput, lambda: rt.sample(Circuit(2).h(0), shots=10))
    expect_raises(QrtInvalidInput, lambda: Policy(mode="teleportation"))
    expect_raises(QrtInvalidInput, lambda: Pauli("Q"))
    expect_raises(QrtInvalidInput, lambda: Circuit(1).measure(0, 1))

    parameterized = Circuit.from_qasm(
        'OPENQASM 3.0; include "stdgates.inc";\n'
        "input float theta;\nqubit[1] q; bit[1] c;\n"
        "ry(theta) q[0]; c[0] = measure q[0];\n"
    )
    bound_sample = rt.sample(parameterized, shots=100, seed=5, parameters={"theta": 0.7})
    assert sum(bound_sample.counts.values()) == 100

    # N08: advanced noise backend through the same Rust core is explicit/opt-in.
    tools = Path(__file__).resolve().parent.parent.parent / ".venv-tools"
    if tools.exists():
        noisy = rt.sample(
            bell.measure_all(),
            shots=100,
            seed=4,
            policy=Policy(backend="local-aer-noise", allow_approximation=True),
            backend_options={"noise_model": "depolarizing", "p": "0.2"},
        )
        assert noisy.backend == "local-aer-noise"
        assert noisy.provenance.mode == "noisy_simulation"
        assert sum(noisy.counts.values()) == 100

    analysis = rt.analyze(bell)
    assert analysis["qubits"] == 2
    assert analysis["clifford"] is True
    backends = rt.backends()
    assert any(entry["id"] == "local-statevector" for entry in backends)
    rt.close()
    print(
        json.dumps(
            {
                "ok": True,
                "checks": [
                    "sample",
                    "exact_expectation",
                    "adaptive_expectation",
                    "fixed_expectation",
                    "typed_errors",
                    "parameter_binding",
                    "analyze",
                    "backends",
                ],
                "python": sys.version.split()[0],
            }
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
