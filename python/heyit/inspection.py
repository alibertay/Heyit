"""Small-circuit phase-sensitive compiler and QASM verification."""

from math import isfinite


def compare_unitaries(original, candidate, mapping=None, *, atol=1e-10):
    """Compare all basis columns, including relative phase and target permutation."""
    import numpy as np

    width = original.num_qubits
    if not 1 <= width <= 6 or width != candidate.num_qubits:
        raise ValueError("Use equal widths in 1..6 for exhaustive validation")
    if not isfinite(atol) or not 0 <= atol <= 1e-6:
        raise ValueError("Invalid verification tolerance")
    mapping = list(range(width)) if mapping is None else list(mapping)
    if sorted(mapping) != list(range(width)):
        raise ValueError("Expected a logical to physical permutation")
    indexes = [
        sum(((i >> j) & 1) << mapping[j] for j in range(width))
        for i in range(1 << width)
    ]
    worst = 0.0
    for col in range(1 << width):
        v = np.zeros(1 << width, dtype="<c16")
        v[col] = 1
        initial = v.tobytes()
        a = np.frombuffer(original.checkpoint(initial=initial)["state"], dtype="<c16")
        b = np.frombuffer(candidate.checkpoint(initial=initial)["state"], dtype="<c16")
        worst = max(worst, float(abs(a - b[indexes]).max()))
    return {
        "columns": 1 << width,
        "max_error": worst,
        "equivalent": worst <= atol,
        "atol": atol,
    }


def compile_checked(
    circuit, profile="adaptive", target=None, *, cancel=True, merge=True
):
    """Return a compiler candidate only after checking all input basis states."""
    optimized, report = circuit.optimize(profile, cancel, merge)
    mapping = None
    if target is not None:
        optimized, layout = optimized.lower(target)
        mapping = layout["logical_to_physical"]
        report["layout"] = layout
    report["verification"] = compare_unitaries(circuit, optimized, mapping)
    if not report["verification"]["equivalent"]:
        raise ValueError("Compiled candidate differs from source")
    return optimized, report


def choose_execution(depth, prefix, *, full_ns, restore_ns, mode="auto", margin=0.1):
    """Estimate a homogeneous suffix from measured costs, excluding common export."""
    if not all(type(x) is int for x in (depth, prefix)) or not 0 < prefix <= depth:
        raise ValueError("Invalid checkpoint position")
    if mode not in ("auto", "full", "resume"):
        raise ValueError("Invalid execution policy")
    if not (
        0 <= margin < 1 and all(isfinite(x) and x >= 0 for x in (full_ns, restore_ns))
    ):
        raise ValueError("Invalid execution costs")
    avoided = full_ns * (prefix / depth)
    resume = mode == "resume" or (
        mode == "auto" and restore_ns < avoided * (1 - margin)
    )
    return {
        "mode": "resume" if resume else "full",
        "estimated_saving_ns": avoided - restore_ns,
    }
