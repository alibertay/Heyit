"""Shared helpers for provider adapters (no SDK import side effects)."""

from __future__ import annotations

import importlib.metadata
import json
import re
from pathlib import Path
from typing import Any

from .protocol import (
    MAX_QASM_BYTES,
    NO_FIXTURE,
    RESULT_MALFORMED,
    SDK_NOT_INSTALLED,
    UNSUPPORTED,
    ProtocolError,
)

GATE_NAMES = (
    "id",
    "x",
    "y",
    "z",
    "h",
    "s",
    "sdg",
    "t",
    "tdg",
    "rx",
    "ry",
    "rz",
    "cx",
    "cz",
    "swap",
    "cp",
)
GATE_SET = frozenset(GATE_NAMES)
TWO_QUBIT = frozenset({"cx", "cz", "swap", "cp"})
ROTATIONS = frozenset({"rx", "ry", "rz", "cp"})


def sdk_version(distribution: str) -> str | None:
    try:
        return importlib.metadata.version(distribution)
    except importlib.metadata.PackageNotFoundError:
        return None


def module_installed(module: str) -> bool:
    import importlib.util

    try:
        return importlib.util.find_spec(module) is not None
    except (ImportError, ValueError):
        return False


def require_sdk(modules: dict[str, str]) -> dict[str, str]:
    versions: dict[str, str] = {}
    missing: list[str] = []
    for module, distribution in modules.items():
        if not module_installed(module):
            missing.append(module)
            continue
        version = sdk_version(distribution)
        if version is None:
            missing.append(distribution)
        else:
            versions[distribution] = version
    if missing:
        raise ProtocolError(
            SDK_NOT_INSTALLED,
            "required pinned SDK packages are not installed in the bridge interpreter",
            details={"missing": ",".join(sorted(missing))},
        )
    return versions


def load_json_fixture(path_text: str) -> dict[str, Any]:
    path = Path(path_text)
    try:
        if not path.is_file():
            raise ProtocolError(NO_FIXTURE, "offline fixture file does not exist")
        raw = path.read_bytes()
    except OSError as error:
        raise ProtocolError(NO_FIXTURE, f"cannot read offline fixture: {error}") from error
    # The provider fixtures are small JSON documents by contract.
    if len(raw) > MAX_QASM_BYTES:
        raise ProtocolError(NO_FIXTURE, "offline fixture exceeds the size limit")
    try:
        document = json.loads(raw.decode("utf-8"))
    except (ValueError, UnicodeDecodeError) as error:
        raise ProtocolError(NO_FIXTURE, "offline fixture is not valid UTF-8 JSON") from error
    if not isinstance(document, dict) or document.get("schema_version") != 1:
        raise ProtocolError(NO_FIXTURE, "offline fixture schema is unsupported")
    return document


def build_gate_only_qasm(circuit: dict[str, Any]) -> str:
    """Build a gate-only OpenQASM 3 program from canonical operations."""

    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";']
    lines.append(f"qubit[{circuit['num_qubits']}] q;")
    for operation in circuit["operations"]:
        name = operation["name"]
        qubits = operation["qubits"]
        if name in ROTATIONS:
            angle = float(operation["angle"])
            lines.append(f"{name}({angle:.17g}) q[{qubits[0]}]" + (
                f", q[{qubits[1]}];" if len(qubits) == 2 else ";"
            ))
        elif len(qubits) == 1:
            lines.append(f"{name} q[{qubits[0]}];")
        else:
            lines.append(f"{name} q[{qubits[0]}], q[{qubits[1]}];")
    return "\n".join(lines) + "\n"


def measurement_qubits_by_clbit(circuit: dict[str, Any]) -> list[int | None]:
    mapping: list[int | None] = [None] * circuit["num_clbits"]
    for qubit, clbit in circuit["measurements"]:
        mapping[clbit] = qubit
    return mapping


def qrt_bitstring_from_clbit_bits(bits: list[int]) -> str:
    if not bits:
        raise ProtocolError(RESULT_MALFORMED, "counts must contain at least one bit")
    return "".join(str(bits[index]) for index in range(len(bits) - 1, -1, -1))


def normalize_provider_counts(
    raw_counts: Any,
    circuit: dict[str, Any],
    shots: int,
    key_order: str,
) -> dict[str, Any]:
    """Normalize provider counts into QRT clbit order.

    ``key_order`` documents where a key position comes from:
    - ``measured_order``: position j is the j-th measured qubit in the canonical
      measurement map (Braket local simulator).
    - ``physical_qubit_order``: position j is physical qubit j (some devices).
    - ``qrt``: already in QRT clbit order.
    """

    if not isinstance(raw_counts, dict) or not raw_counts:
        raise ProtocolError(RESULT_MALFORMED, "provider returned no counts")
    measured = measurement_qubits_by_clbit(circuit)
    measured_order = [
        (qubit, clbit)
        for clbit, qubit in enumerate(measured)
        if qubit is not None
    ]
    # Keep the canonical order (ascending clbit) used by both adapters.
    measured_order.sort(key=lambda item: item[1])
    normalized: dict[str, int] = {}
    total = 0
    for key, count in raw_counts.items():
        if not isinstance(key, str) or not isinstance(count, int) or isinstance(count, bool):
            raise ProtocolError(RESULT_MALFORMED, "provider counts are malformed")
        if count <= 0:
            raise ProtocolError(RESULT_MALFORMED, "zero-count outcomes must be omitted")
        bits = [0] * circuit["num_clbits"]
        if key_order == "qrt":
            if len(key) != circuit["num_clbits"] or any(ch not in "01" for ch in key):
                raise ProtocolError(RESULT_MALFORMED, "provider bitstring width/order mismatch")
            normalized[key] = normalized.get(key, 0) + count
            total += count
            continue
        if key_order == "measured_order":
            if len(key) != len(measured_order) or any(ch not in "01" for ch in key):
                raise ProtocolError(RESULT_MALFORMED, "provider bitstring width/order mismatch")
            for position, (_, clbit) in enumerate(measured_order):
                bits[clbit] = int(key[position])
        elif key_order == "physical_qubit_order":
            if len(key) != circuit["num_qubits"] or any(ch not in "01" for ch in key):
                raise ProtocolError(RESULT_MALFORMED, "provider bitstring width/order mismatch")
            qubit_bits = {index: int(ch) for index, ch in enumerate(key)}
            for qubit, clbit in measured_order:
                bits[clbit] = qubit_bits[qubit]
        else:
            raise ProtocolError(RESULT_MALFORMED, "unknown provider key order")
        text = qrt_bitstring_from_clbit_bits(bits)
        normalized[text] = normalized.get(text, 0) + count
        total += count
    if total != shots:
        raise ProtocolError(
            RESULT_MALFORMED,
            "provider counts do not sum to the requested shots",
            details={"received": str(total), "expected": str(shots)},
        )
    return {
        "counts": dict(sorted(normalized.items())),
        "shots": shots,
        "num_bits": circuit["num_clbits"],
        "bit_order": "char_at_len_minus_1_minus_k_is_clbit_k",
    }


def normalize_gate_names(names: list[str]) -> list[str]:
    mapping = {
        "cnot": "cx",
        "CX": "cx",
        "ccnot": None,
        "cphaseshift": "cp",
        "cphase": "cp",
        "phaseshift": None,
        "i": "id",
        "u1": None,
        "u2": None,
        "u3": None,
        "sx": None,
        "reset": None,
        "measure": None,
        "barrier": None,
    }
    supported: list[str] = []
    for name in names:
        normalized = mapping.get(name, name if name in GATE_SET else None)
        if normalized in GATE_SET and normalized not in supported:
            supported.append(normalized)
    return [name for name in GATE_NAMES if name in supported]


def reject_unsupported_circuit_features(circuit: dict[str, Any]) -> None:
    if len(circuit["measurements"]) != len({clbit for _, clbit in circuit["measurements"]}):
        raise ProtocolError(UNSUPPORTED, "duplicate classical bit mappings are unsupported")
    for operation in circuit["operations"]:
        if operation["name"] not in GATE_SET:
            raise ProtocolError(UNSUPPORTED, "unsupported gate in canonical circuit")


def redact_path(path: str) -> str:
    text = str(path)
    if len(text) > 1024:
        text = text[:1024]
    return re.sub(r"[\r\n]", " ", text)

