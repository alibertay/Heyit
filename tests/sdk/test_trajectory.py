import json
import numpy as np
import pytest
from heyit import Circuit, QrtInvalidInput
from heyit.inspection import compare_unitaries, compile_checked


def test_seeded_resume():
    c = Circuit.from_qasm(
        "OPENQASM 3.0; qubit[2] q; bit[2] c; h q[0]; c[0] = measure q[0]; reset q[0]; if (c[0] == 1) x q[1]; h q[0]; c[1] = measure q[0];"
    )
    outcomes = set()
    for seed in range(32):
        start = c.checkpoint(3, seed=seed)
        full = c.checkpoint(seed=seed)
        step = c.checkpoint(seed=seed, state=start["state"], metadata=start["metadata"])
        assert step["state"] == full["state"] and step["metadata"] == full["metadata"]
        assert step["executed"] == 3 and step["restored"] == 3
        history = json.loads(step["metadata"])["trajectory"]
        a, b = history["classical"]
        outcomes.add((a, b))
        assert history["measurements"] == [[1, 0, a], [5, 1, b]]
        assert np.argmax(abs(np.frombuffer(step["state"], dtype="<c16"))) == 2 * a + b
        with pytest.raises(QrtInvalidInput):
            c.checkpoint(
                seed=seed + 1, state=start["state"], metadata=start["metadata"]
            )
    assert len(outcomes) == 4


def test_noise_and_rng_integrity():
    c = Circuit(2).h(0).cx(0, 1).ry(0, 0.7).h(1)
    for kind in ("bit_flip", "phase_flip", "depolarizing"):
        opts = dict(seed=137, noise=(0, kind, 0.7))
        base = c.checkpoint(2, **opts)
        branch = c.checkpoint(state=base["state"], metadata=base["metadata"], **opts)
        assert branch["state"] == c.checkpoint(**opts)["state"]
        bad = json.loads(base["metadata"])
        bad["trajectory"]["rng"][0] ^= 1
        with pytest.raises(QrtInvalidInput):
            c.checkpoint(state=base["state"], metadata=json.dumps(bad), **opts)
    noisy = Circuit(1).x(0).checkpoint(seed=1, noise=(0, "bit_flip", 1.0))
    assert np.frombuffer(noisy["state"], dtype="<c16")[0] == 1
    with pytest.raises(QrtInvalidInput):
        c.checkpoint(noise=(0, "phase_flip", 0.5))
    with pytest.raises(QrtInvalidInput):
        c.checkpoint(seed=0, noise=(0, "bit_flip", 1.01))


def test_large_budget():
    c = Circuit(21).x(20)
    with pytest.raises(Exception, match="budget"):
        c.checkpoint()
    data = c.checkpoint(max_bytes=80 << 20)
    assert data["estimated_bytes"] == (64 << 20) + 65536
    assert len(data["state"]) == 32 << 20
    with pytest.raises(QrtInvalidInput):
        c.checkpoint(max_bytes=5 << 30)


def test_transforms():
    c = Circuit(3).h(2).cx(2, 0).swap(0, 1).rz(0, 0.2).rz(0, 0.3)
    assert compare_unitaries(c, Circuit.from_qasm2(c.to_qasm2()))["equivalent"]
    assert not compare_unitaries(c, c.z(2))["equivalent"]
    for topology in ("line", "full", "directional"):
        _, report = compile_checked(c, "advanced", topology)
        assert report["verification"]["columns"] == 8


def test_cost_policy():
    from heyit.inspection import choose_execution

    assert choose_execution(100, 10, full_ns=100, restore_ns=20)["mode"] == "full"
    assert choose_execution(100, 90, full_ns=100, restore_ns=20)["mode"] == "resume"
    assert (
        choose_execution(100, 10, full_ns=100, restore_ns=20, mode="resume")["mode"]
        == "resume"
    )
    with pytest.raises(ValueError):
        choose_execution(100, 10, full_ns=float("nan"), restore_ns=1)
