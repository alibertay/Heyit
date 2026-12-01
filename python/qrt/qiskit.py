"""Optional Qiskit circuit ingestion bridge.

This module is imported explicitly by users. The base ``qrt`` wheel never
requires Qiskit; when Qiskit is unavailable the import fails with a typed
``QiskitUnavailable`` error. Circuits are converted through Qiskit's documented
OpenQASM 3 exporter and then parsed by the QRT OpenQASM 3 subset. Logical qubit
and classical-bit indices are validated before execution; unsupported gates or
dynamic control flow are rejected by the QRT parser rather than approximated.
"""
from __future__ import annotations

from typing import Any

from . import Circuit


class QiskitInputError(ValueError):
    """The Qiskit circuit cannot be represented faithfully by the QRT contract."""


class QiskitUnavailable(RuntimeError):
    """Qiskit is not installed in this Python environment."""


def _qiskit_modules() -> tuple[Any, Any]:
    try:
        from qiskit import qasm3  # type: ignore
        from qiskit.circuit import QuantumCircuit  # type: ignore
    except ImportError as error:  # pragma: no cover - environment dependent
        raise QiskitUnavailable(
            "Qiskit is not installed; install qiskit in an optional environment "
            "or pass OpenQASM 3 directly to Circuit.from_qasm"
        ) from error
    return qasm3, QuantumCircuit


def _measurement_pairs(circuit: Any) -> list[tuple[int, int]]:
    pairs: list[tuple[int, int]] = []
    for instruction in circuit.data:
        operation = instruction.operation
        if operation.name != "measure":
            continue
        if len(instruction.qubits) != 1 or len(instruction.clbits) != 1:
            raise QiskitInputError("measure instructions must have one qubit and one clbit")
        pairs.append(
            (
                circuit.find_bit(instruction.qubits[0]).index,
                circuit.find_bit(instruction.clbits[0]).index,
            )
        )
    return pairs


def _reject_dynamic_control(circuit: Any) -> None:
    dynamic = {
        "if_else",
        "while_loop",
        "for_loop",
        "switch_case",
        "break_loop",
        "continue_loop",
    }
    for instruction in circuit.data:
        name = instruction.operation.name
        if name in dynamic:
            raise QiskitInputError(
                f"Qiskit operation '{name}' is dynamic control flow; provide explicit "
                "OpenQASM 3 static control or a flattened circuit"
            )
        if getattr(instruction.operation, "condition", None) is not None:
            raise QiskitInputError(
                "legacy c_if conditions are not part of the supported QRT Qiskit bridge"
            )


def circuit_from_qiskit(circuit: Any, *, validate: bool = True) -> Circuit:
    """Convert a Qiskit ``QuantumCircuit`` into a validated QRT ``Circuit``.

    The conversion preserves logical qubit/clbit index order. It rejects
    duplicate measurement mappings, unsupported operations and dynamic control
    flow instead of silently rewriting the circuit.
    """
    _, quantum_circuit = _qiskit_modules()
    if not isinstance(circuit, quantum_circuit):
        raise TypeError("expected a qiskit.QuantumCircuit")
    _reject_dynamic_control(circuit)
    if circuit.num_clbits > 0 and not circuit.cregs:
        raise QiskitInputError("classical bits without a classical register are unsupported")
    qasm3, _ = _qiskit_modules()
    try:
        source = qasm3.dumps(circuit)
    except Exception as error:  # noqa: BLE001
        raise QiskitInputError(f"Qiskit could not export this circuit to OpenQASM 3: {error}") from error
    qrt_circuit = Circuit.from_qasm(source)
    if validate:
        if qrt_circuit.num_qubits != circuit.num_qubits:
            raise QiskitInputError(
                f"logical qubit count changed during conversion: "
                f"{circuit.num_qubits} -> {qrt_circuit.num_qubits}"
            )
        if qrt_circuit.num_clbits != circuit.num_clbits:
            raise QiskitInputError(
                f"logical clbit count changed during conversion: "
                f"{circuit.num_clbits} -> {qrt_circuit.num_clbits}"
            )
        expected = _measurement_pairs(circuit)
        observed = qrt_circuit.measurements()
        if observed != expected:
            raise QiskitInputError(
                "logical measurement mapping changed during conversion: "
                f"expected {expected}, observed {observed}"
            )
    return qrt_circuit


__all__ = ["QiskitInputError", "QiskitUnavailable", "circuit_from_qiskit"]
