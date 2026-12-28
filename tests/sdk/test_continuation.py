import json
import math
import numpy as np
import pytest
from heyit import Circuit
from heyit.noise import probabilities, channels


def array(cp):
    return np.frombuffer(cp["state"], dtype="<c16")


def test_branch():
    root = Circuit(3).h(0).cx(0, 2).s(2)
    for i in range(897):
        root = root.ry(i % 3, (i + 1) * 0.0002)
    cp = root.checkpoint()
    assert cp["executed"] == 900
    for angle in (0.3, 0.8):
        branch = root
        for i in range(100):
            branch = branch.rz(i % 3, angle if i == 49 else 0.01)
        resumed = branch.checkpoint(metadata=cp["metadata"], state=cp["state"])
        assert (resumed["restored"], resumed["executed"]) == (900, 100)
        np.testing.assert_allclose(
            array(resumed), branch.statevector(), rtol=0, atol=1e-12
        )
        assert abs(np.linalg.norm(array(resumed)) - 1) < 1e-12
    for metadata, state in [
        (cp["metadata"], cp["state"][:-1]),
        (cp["metadata"], bytes(len(cp["state"]))),
        (json.dumps({**json.loads(cp["metadata"]), "format": 2}), cp["state"]),
    ]:
        with pytest.raises(Exception):
            root.checkpoint(metadata=metadata, state=state)
    with pytest.raises(Exception):
        root.checkpoint(max_bytes=1)
    with pytest.raises(Exception):
        root.measure_all().checkpoint()
    initial = np.array([0, 1j, 0, 0], dtype="<c16").tobytes()
    np.testing.assert_allclose(
        array(Circuit(2).x(1).checkpoint(initial=initial)), [0, 0, 0, 1j]
    )
    with pytest.raises(Exception):
        Circuit(2).checkpoint(initial=bytes(64))


def test_dialects():
    from qiskit import qasm2
    from qiskit.quantum_info import Statevector

    src = 'OPENQASM 2.0; include "qelib1.inc"; qreg a[1]; qreg b[1]; gate custom(t) u,v { ry(t) u; cx u,v; } custom(pi/3) a[0],b[0];'
    c = Circuit.from_qasm2(src)
    for code in (src, c.to_qasm2()):
        np.testing.assert_allclose(
            c.statevector(),
            Statevector.from_instruction(qasm2.loads(code)).data,
            atol=1e-12,
        )
    dynamic = Circuit.from_qasm2(
        "OPENQASM 2.0; qreg a[2]; creg c[2]; barrier a; reset a[0]; measure a -> c;"
    )
    assert Circuit.from_qasm2(dynamic.to_qasm2()).hash() == dynamic.hash()
    with pytest.raises(Exception):
        Circuit.from_qasm2('OPENQASM 2.0; include "unknown.inc";')


def test_optimizer():
    c = Circuit(3).x(0).x(0).h(2).rz(0, 0.2).rz(0, 0.3)
    for profile in ["disabled", "basic", "standard", "advanced", "adaptive", "custom"]:
        out, report = c.optimize(profile)
        np.testing.assert_allclose(out.statevector(), c.statevector(), atol=1e-12)
        if profile not in ("disabled", "basic"):
            assert report["output_sources"] == [[2], [3, 4]] and report["removed"] == [
                0,
                1,
            ]
    assert c.cx(0, 2).lower()[1]["logical_to_physical"]


def test_noise():
    one = Circuit(2).x(1)
    for kind in ["amplitude_damping", "bit_flip", "readout"]:
        np.testing.assert_allclose(
            probabilities(one, 1, kind, 0.25), [0.25, 0, 0.75, 0]
        )
    np.testing.assert_allclose(
        probabilities(one, 1, "thermal_relaxation", duration=math.log(2), t1=1, t2=1),
        [0.5, 0, 0.5, 0],
    )
    np.testing.assert_allclose(
        probabilities(one, 1, "depolarizing", 0.3), [0.2, 0, 0.8, 0]
    )
    for model in ["phase_flip", "phase_damping"]:
        rho = np.full((2, 2), 0.5)
        r = sum(k @ rho @ k.conj().T for k in channels(model, 0.5))
        assert (
            abs(r[0, 1] - (0 if model == "phase_flip" else 0.5 / math.sqrt(2))) < 1e-12
        )
    with pytest.raises(ValueError):
        channels("kraus", kraus=[np.zeros((2, 2))])
    np.testing.assert_allclose(
        probabilities(one, 1, "kraus", kraus=[np.eye(2)]), [0, 0, 1, 0]
    )
