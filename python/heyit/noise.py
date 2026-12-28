"""Exact terminal one-wire channels on a bounded local CPU state. NumPy is optional."""

import math


def channels(model, p=0.0, *, duration=None, t1=None, t2=None, kraus=None):
    import numpy as np

    if not math.isfinite(p) or not 0 <= p <= 1:
        raise ValueError("p must be in [0,1]")
    identity = np.eye(2)
    x = np.array([[0, 1], [1, 0]])
    y = np.array([[0, -1j], [1j, 0]])
    z = np.diag([1, -1])
    a, b = math.sqrt(1 - p), math.sqrt(p)
    if model in ("bit_flip", "phase_flip"):
        return [a * identity, b * (x if model == "bit_flip" else z)]
    if model == "depolarizing":
        return [a * identity, *[b / math.sqrt(3) * op for op in (x, y, z)]]
    if model == "amplitude_damping":
        return [np.diag([1, a]), np.array([[0, b], [0, 0]])]
    if model == "phase_damping":
        return [np.diag([1, a]), np.diag([0, b])]
    if model == "thermal_relaxation":
        if (
            any(v is None or not math.isfinite(v) for v in (duration, t1, t2))
            or duration < 0
            or min(t1, t2) <= 0
            or t2 > 2 * t1
        ):
            raise ValueError("Require duration >= 0 and 0 < T2 <= 2 T1")
        decay = -math.expm1(-duration / t1)
        dephase = -math.expm1(-2 * duration * max(0.0, 1 / t2 - 0.5 / t1))
        return [
            u @ v
            for u in channels("phase_damping", dephase)
            for v in channels("amplitude_damping", decay)
        ]
    if model == "kraus" and kraus is not None and 1 <= len(kraus) <= 16:
        ops = [np.asarray(k, dtype=complex) for k in kraus]
        if any(
            k.shape != (2, 2) or not np.isfinite(k).all() for k in ops
        ) or not np.allclose(
            sum(k.conj().T @ k for k in ops), identity, rtol=0, atol=1e-10
        ):
            raise ValueError("Kraus matrices must be finite 2x2 and trace preserving")
        return ops
    raise ValueError("Unsupported channel or invalid Kraus list")


def probabilities(circuit, wire, model, p=0.0, **settings):
    """Z-basis probabilities after a single terminal channel, without sampling."""
    import numpy as np

    n = circuit.num_qubits
    if not 1 <= n <= 16 or type(wire) is not int or not 0 <= wire < n:
        raise ValueError("Use 1–16 qubits and an existing wire")
    if not math.isfinite(p) or not 0 <= p <= 1:
        raise ValueError("p must be in [0,1]")
    ops = channels(model, p, **settings) if model != "readout" else None
    state = np.frombuffer(circuit.checkpoint()["state"], dtype="<c16").reshape(
        -1, 2, 1 << wire
    )
    if ops is None:
        ideal = abs(state) ** 2
        return ((1 - p) * ideal + p * ideal[:, ::-1, :]).ravel()
    return sum(abs(np.einsum("ab,ibj->iaj", op, state)) ** 2 for op in ops).ravel()
