"""IBM Quantum adapter using the real pinned Qiskit / IBM Runtime SDKs.

Discovery, planning and offline execution never instantiate
``QiskitRuntimeService`` and never read credentials. Live submission is only
reachable through an explicitly armed bridge command and an injected or real
service boundary. Production code calls the documented SDK methods
(``QiskitRuntimeService``, ``SamplerV2.run``, ``job.*``) directly; offline tests
intercept those boundaries with fakes or monkeypatches.
"""

from __future__ import annotations

import os
from typing import Any

from .common import (
    GATE_SET,
    TWO_QUBIT,
    load_json_fixture,
    reject_unsupported_circuit_features,
    require_sdk,
)
from .cost import decide_cost
from .protocol import (
    AUTH_REQUIRED,
    AUTHORIZATION_REQUIRED,
    INTERNAL,
    NO_SIMULATION,
    NOT_CONFIGURED,
    RESULT_MALFORMED,
    UNSUPPORTED,
    ProtocolError,
)

SDK_MODULES = {
    "qiskit": "qiskit",
    "qiskit_aer": "qiskit-aer",
    "qiskit_ibm_runtime": "qiskit-ibm-runtime",
}

OFFLINE_DEVICE_KINDS = frozenset({"qpu", "simulator"})


def sdk_info() -> dict[str, Any]:
    info: dict[str, Any] = {"provider": "ibm-quantum", "modules": {}}
    try:
        from .common import module_installed, sdk_version

        installed = module_installed("qiskit") and module_installed("qiskit_ibm_runtime")
        info["installed"] = installed
        info["versions"] = {
            "qiskit": sdk_version("qiskit"),
            "qiskit-aer": sdk_version("qiskit-aer"),
            "qiskit-ibm-runtime": sdk_version("qiskit-ibm-runtime"),
        }
    except Exception as error:  # noqa: BLE001 - diagnostics must not crash doctor
        info["installed"] = False
        info["versions"] = {}
        info["error"] = f"{type(error).__name__}: {error}"
    return info


def _require_qiskit() -> None:
    require_sdk({key: value for key, value in SDK_MODULES.items() if key != "qiskit_aer"})


def _require_aer() -> None:
    require_sdk(SDK_MODULES)


def load_target(fixture_path: str) -> tuple[Any, dict[str, Any]]:
    fixture = load_json_fixture(fixture_path)
    if fixture.get("provider") != "ibm-quantum":
        raise ProtocolError(NOT_CONFIGURED, "fixture is not an IBM Quantum target fixture")
    required = (
        "device",
        "device_kind",
        "num_qubits",
        "basis_gates",
        "coupling_map",
        "max_shots",
        "precision",
        "cost",
    )
    for key in required:
        if key not in fixture:
            raise ProtocolError(NOT_CONFIGURED, f"IBM fixture is missing '{key}'")
    if fixture["device_kind"] not in OFFLINE_DEVICE_KINDS:
        raise ProtocolError(NOT_CONFIGURED, "IBM fixture device_kind is invalid")
    num_qubits = fixture["num_qubits"]
    if not isinstance(num_qubits, int) or not (1 <= num_qubits <= 4096):
        raise ProtocolError(NOT_CONFIGURED, "IBM fixture num_qubits is invalid")
    basis = fixture["basis_gates"]
    if not isinstance(basis, list) or not basis or len(basis) > 128:
        raise ProtocolError(NOT_CONFIGURED, "IBM fixture basis_gates is invalid")
    coupling = fixture["coupling_map"]
    if not isinstance(coupling, list) or len(coupling) > 100_000:
        raise ProtocolError(NOT_CONFIGURED, "IBM fixture coupling_map is invalid")
    for edge in coupling:
        if (
            not isinstance(edge, list)
            or len(edge) != 2
            or not all(isinstance(x, int) and 0 <= x < num_qubits for x in edge)
            or edge[0] == edge[1]
        ):
            raise ProtocolError(NOT_CONFIGURED, "IBM fixture coupling edge is invalid")

    _require_qiskit()
    from qiskit.circuit import Measure, Reset
    from qiskit.transpiler import CouplingMap, Target

    target = Target.from_configuration(
        basis_gates=list(basis),
        num_qubits=num_qubits,
        coupling_map=CouplingMap([tuple(edge) for edge in coupling]),
    )
    target.add_instruction(Measure(), {(index,): None for index in range(num_qubits)})
    target.add_instruction(Reset(), {(index,): None for index in range(num_qubits)})
    return target, fixture


def _probe_gates(target: Any, fixture: dict[str, Any]) -> list[str]:
    from qiskit import qasm3, transpile

    support: list[str] = []
    num_qubits = fixture["num_qubits"]
    coupling = fixture["coupling_map"]
    pair = (coupling[0][0], coupling[0][1]) if coupling else None
    for gate in GATE_SET:
        if gate in TWO_QUBIT and pair is None:
            continue
        lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{num_qubits}] q;"]
        if gate in ("rx", "ry", "rz", "cp"):
            if gate == "cp":
                lines.append(f"cp(0.125) q[{pair[0]}], q[{pair[1]}];")
            else:
                lines.append(f"{gate}(0.125) q[0];")
        elif gate in TWO_QUBIT:
            lines.append(f"{gate} q[{pair[0]}], q[{pair[1]}];")
        else:
            lines.append(f"{gate} q[0];")
        circuit = qasm3.loads("\n".join(lines) + "\n")
        try:
            transpile(circuit, target=target, optimization_level=1, seed_transpiler=7)
        except Exception:  # noqa: BLE001 - a target may reject a gate
            continue
        support.append(gate)
    if not support:
        raise ProtocolError(UNSUPPORTED, "target supports none of the QRT gate set")
    return support


def _connectivity(fixture: dict[str, Any]) -> str:
    num_qubits = fixture["num_qubits"]
    edges = {(int(a), int(b)) for a, b in fixture["coupling_map"]}
    if not edges:
        return "full"
    max_edges = num_qubits * (num_qubits - 1)
    if len(edges) == max_edges and all(
        (b, a) in edges for a, b in edges
    ):
        return "full"
    undirected = {tuple(sorted(edge)) for edge in edges}
    degrees: dict[int, int] = {}
    for a, b in undirected:
        degrees[a] = degrees.get(a, 0) + 1
        degrees[b] = degrees.get(b, 0) + 1
    is_line = all(degree <= 2 for degree in degrees.values()) and len(undirected) == num_qubits - 1
    if is_line:
        directional = any((b, a) not in edges for a, b in edges)
        return "line_directional" if directional else "line"
    return "graph"


def capabilities(fixture_path: str) -> dict[str, Any]:
    target, fixture = load_target(fixture_path)
    gates = _probe_gates(target, fixture)
    return {
        "provider": "ibm-quantum",
        "device": fixture["device"],
        "device_kind": fixture["device_kind"],
        "max_qubits": fixture["num_qubits"],
        "max_shots": int(fixture["max_shots"]),
        "gates": gates,
        "basis_gates": list(fixture["basis_gates"]),
        "connectivity": _connectivity(fixture),
        "edges": [list(edge) for edge in fixture["coupling_map"]],
        "supports_mid_circuit": bool(fixture.get("supports_mid_circuit", False)),
        "supports_reset": bool(fixture.get("supports_reset", False)),
        "supports_conditionals": bool(fixture.get("supports_conditionals", False)),
        "precision": fixture["precision"],
        "cost": fixture["cost"],
        "queue": fixture.get(
            "queue",
            {"known": False, "estimate_seconds": None, "source": "offline_fixture_unknown"},
        ),
        "region": fixture.get("region"),
        "live": False,
        "sdk": sdk_info(),
        "target_summary": {
            "operation_names": sorted(target.operation_names),
            "num_qubits": target.num_qubits,
            "coupling_edges": [
                [int(a), int(b)] for a, b in (target.build_coupling_map() or [])
            ][:10_000],
        },
    }


def _register_summary(circuit: Any) -> dict[str, Any]:
    return {
        "qregs": [[reg.name, reg.size] for reg in circuit.qregs],
        "cregs": [[reg.name, reg.size] for reg in circuit.cregs],
        "num_qubits": circuit.num_qubits,
        "num_clbits": circuit.num_clbits,
    }


def _measurement_map(circuit: Any) -> list[tuple[int, int]]:
    mapping: list[tuple[int, int]] = []
    for instruction in circuit.data:
        if instruction.operation.name != "measure":
            continue
        qubit = circuit.find_bit(instruction.qubits[0]).index
        clbit = circuit.find_bit(instruction.clbits[0]).index
        mapping.append((qubit, clbit))
    return sorted(mapping)


def _parse_circuit(circuit: dict[str, Any]) -> Any:
    from qiskit import qasm3

    try:
        parsed = qasm3.loads(circuit["qasm"])
    except Exception as error:  # noqa: BLE001 - SDK parse errors are untrusted input
        raise ProtocolError(UNSUPPORTED, f"Qiskit rejected the OpenQASM program: {error}") from error
    if parsed.num_qubits != circuit["num_qubits"]:
        raise ProtocolError(UNSUPPORTED, "QASM qubit width does not match the canonical circuit")
    if parsed.num_clbits != circuit["num_clbits"]:
        raise ProtocolError(UNSUPPORTED, "QASM clbit width does not match the canonical circuit")
    bindings = circuit.get("bindings") or {}
    parameters = sorted(parsed.parameters, key=lambda parameter: parameter.name)
    if parameters:
        missing = [parameter.name for parameter in parameters if parameter.name not in bindings]
        if missing:
            raise ProtocolError(
                UNSUPPORTED,
                "parameterized circuit is not fully bound",
                details={"missing": ",".join(missing)[:256]},
            )
        parsed = parsed.assign_parameters(
            {parameter: float(bindings[parameter.name]) for parameter in parameters}
        )
    if parsed.parameters:
        raise ProtocolError(UNSUPPORTED, "circuit still contains unbound parameters")
    expected_measurements = sorted(
        (int(qubit), int(clbit)) for qubit, clbit in circuit["measurements"]
    )
    if _measurement_map(parsed) != expected_measurements:
        raise ProtocolError(UNSUPPORTED, "measurement mapping differs from the canonical circuit")
    gate_operations: list[tuple[str, list[int]]] = []
    measurement_seen = False
    for operation in parsed.data:
        name = operation.operation.name
        if name == "barrier":
            continue
        if name == "measure":
            measurement_seen = True
            continue
        if name not in GATE_SET:
            raise ProtocolError(UNSUPPORTED, f"circuit contains unsupported operation '{name}'")
        if measurement_seen:
            raise ProtocolError(
                UNSUPPORTED, "mid-circuit operations after measurement are unsupported"
            )
        gate_operations.append(
            (name, [parsed.find_bit(qubit).index for qubit in operation.qubits])
        )
    canonical_operations = [
        (operation["name"], [int(qubit) for qubit in operation["qubits"]])
        for operation in circuit["operations"]
    ]
    if gate_operations != canonical_operations:
        raise ProtocolError(
            UNSUPPORTED, "Qiskit instruction stream differs from the canonical circuit"
        )
    return parsed


def _inverse_layout(isa: Any, num_qubits: int, num_clbits: int) -> dict[str, Any]:
    layout = isa.layout
    if layout is None:
        raise ProtocolError(UNSUPPORTED, "transpiled circuit has no layout information")
    final = layout.final_index_layout()
    if final is None or len(final) != num_qubits or any(index is None for index in final):
        raise ProtocolError(
            UNSUPPORTED, "transpiled layout contains ancillas or has an unexpected width"
        )
    inverse = {int(physical): virtual for virtual, physical in enumerate(final)}
    if len(inverse) != num_qubits:
        raise ProtocolError(UNSUPPORTED, "transpiled layout is not a permutation")
    routing = layout.routing_permutation()
    initial_index = layout.initial_index_layout()
    if initial_index is None:
        raise ProtocolError(UNSUPPORTED, "transpiled circuit has no initial layout")
    initial_map = {
        int(physical): virtual for virtual, physical in enumerate(initial_index)
    }
    if isa.num_clbits != num_clbits:
        raise ProtocolError(UNSUPPORTED, "transpilation changed the classical register width")
    return {
        "initial_layout_physical_to_virtual": {
            str(key): value for key, value in sorted(initial_map.items())
        },
        "final_index_layout_virtual_to_physical": [int(index) for index in final],
        "routing_permutation": [int(index) for index in routing],
        "inverse_physical_to_virtual": {
            str(key): value for key, value in sorted(inverse.items())
        },
    }


def _verify_isa(isa: Any, target: Any, circuit: dict[str, Any], layout: dict[str, Any]) -> None:
    allowed = set(target.operation_names) | {"measure", "barrier"}
    names = {instruction.operation.name for instruction in isa.data}
    unsupported = sorted(names - allowed)
    if unsupported:
        raise ProtocolError(
            UNSUPPORTED,
            "transpiled circuit contains operations outside the ISA target",
            details={"operations": ",".join(unsupported)[:256]},
        )
    inverse = {
        int(physical): virtual
        for physical, virtual in layout["inverse_physical_to_virtual"].items()
    }
    expected = {int(clbit): int(qubit) for qubit, clbit in circuit["measurements"]}
    seen: set[int] = set()
    for instruction in isa.data:
        if instruction.operation.name != "measure":
            continue
        physical = isa.find_bit(instruction.qubits[0]).index
        clbit = isa.find_bit(instruction.clbits[0]).index
        if clbit in seen:
            raise ProtocolError(UNSUPPORTED, "transpilation duplicated a classical measurement")
        seen.add(clbit)
        if expected.get(clbit) != inverse.get(physical):
            raise ProtocolError(
                UNSUPPORTED,
                "transpiled measurement/layout mapping is not equivalent to the source circuit",
            )
    if seen != set(expected):
        raise ProtocolError(UNSUPPORTED, "transpilation dropped a classical measurement")


def transpile_isa(parsed: Any, target: Any, circuit: dict[str, Any], seed: int) -> tuple[Any, dict[str, Any]]:
    from qiskit import qasm3, transpile

    try:
        isa = transpile(
            parsed,
            target=target,
            optimization_level=1,
            seed_transpiler=int(seed),
        )
    except Exception as error:  # noqa: BLE001 - target/transpiler failure is typed
        raise ProtocolError(UNSUPPORTED, f"Qiskit transpilation failed: {error}") from error
    layout = _inverse_layout(isa, circuit["num_qubits"], circuit["num_clbits"])
    _verify_isa(isa, target, circuit, layout)
    return isa, {
        "layout": layout,
        "isa_qasm": qasm3.dumps(isa),
        "registers": _register_summary(isa),
        "operations": sorted({instruction.operation.name for instruction in isa.data}),
    }


def _normalize_ibm_counts(result: Any, circuit: dict[str, Any], shots: int, isa: Any) -> dict[str, Any]:
    """Convert Aer/Qiskit or SamplerV2 results to QRT clbit order."""

    raw: dict[str, int] | None = None
    if hasattr(result, "get_counts"):
        counts = result.get_counts()
        if isinstance(counts, dict):
            raw = {str(key): int(value) for key, value in counts.items()}
        elif isinstance(counts, list):
            merged: dict[str, int] = {}
            for entry in counts:
                for key, value in entry.items():
                    merged[str(key)] = merged.get(str(key), 0) + int(value)
            raw = merged
    if raw is None and hasattr(result, "__getitem__"):
        try:
            pub = result[0]
            data = pub.data
        except Exception:  # noqa: BLE001 - not a PrimitiveResult
            data = None
        if data is not None:
            bits_by_shot: dict[int, list[int]] = {}
            registers = {reg.name: reg for reg in isa.cregs}
            keys = list(data.keys())
            for key in keys:
                bitarray = data[key]
                if hasattr(bitarray, "to_bool_array"):
                    array = bitarray.to_bool_array()
                else:
                    array = getattr(bitarray, "array", None)
                if array is None:
                    continue
                import numpy as np

                values = np.asarray(array, dtype=bool)
                if values.ndim == 1:
                    values = values.reshape(1, -1)
                if values.ndim != 2 or values.shape[0] != shots:
                    raise ProtocolError(RESULT_MALFORMED, "SamplerV2 BitArray shape is invalid")
                if key in registers:
                    register = registers[key]
                    if values.shape[1] != register.size:
                        raise ProtocolError(RESULT_MALFORMED, "SamplerV2 register width is invalid")
                    targets = [
                        isa.find_bit(register[register.size - 1 - column]).index
                        for column in range(register.size)
                    ]
                elif len(keys) == 1 and values.shape[1] == circuit["num_clbits"]:
                    targets = [
                        circuit["num_clbits"] - 1 - column
                        for column in range(circuit["num_clbits"])
                    ]
                else:
                    raise ProtocolError(
                        RESULT_MALFORMED, "SamplerV2 result does not map to the circuit registers"
                    )
                for shot in range(shots):
                    bits = bits_by_shot.setdefault(shot, [0] * circuit["num_clbits"])
                    for column, target in enumerate(targets):
                        bits[target] = int(values[shot, column])
            if bits_by_shot:
                merged: dict[str, int] = {}
                for shot in range(shots):
                    bits = bits_by_shot.get(shot)
                    if bits is None:
                        raise ProtocolError(RESULT_MALFORMED, "SamplerV2 result is missing shots")
                    key = "".join(str(bits[index]) for index in range(len(bits) - 1, -1, -1))
                    merged[key] = merged.get(key, 0) + 1
                raw = merged
    if raw is None:
        raise ProtocolError(RESULT_MALFORMED, "cannot decode the IBM SDK result object")
    normalized: dict[str, int] = {}
    total = 0
    widths = [(reg, reg.size) for reg in reversed(isa.cregs)]
    if not widths:
        raise ProtocolError(RESULT_MALFORMED, "transpiled circuit has no classical registers")
    for key, count in raw.items():
        if count <= 0:
            raise ProtocolError(RESULT_MALFORMED, "IBM result contains a nonpositive count")
        compact = key.replace(" ", "")
        expected_width = sum(size for _, size in widths)
        if len(compact) != expected_width or any(ch not in "01" for ch in compact):
            raise ProtocolError(RESULT_MALFORMED, "IBM result bitstring width is invalid")
        bits = [0] * circuit["num_clbits"]
        position = 0
        for register, size in widths:
            segment = compact[position : position + size]
            position += size
            for column, character in enumerate(segment):
                bit = register[size - 1 - column]
                bits[isa.find_bit(bit).index] = int(character)
        text = "".join(str(bits[index]) for index in range(len(bits) - 1, -1, -1))
        normalized[text] = normalized.get(text, 0) + count
        total += count
    if total != shots:
        raise ProtocolError(
            RESULT_MALFORMED,
            "IBM counts do not sum to the requested shots",
            details={"received": str(total), "expected": str(shots)},
        )
    return {
        "counts": dict(sorted(normalized.items())),
        "shots": shots,
        "num_bits": circuit["num_clbits"],
        "bit_order": "char_at_len_minus_1_minus_k_is_clbit_k",
    }


def plan(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    cost_policy: dict[str, Any] | None,
) -> dict[str, Any]:
    reject_unsupported_circuit_features(circuit)
    target, fixture = load_target(fixture_path)
    if circuit["num_qubits"] > fixture["num_qubits"]:
        raise ProtocolError(UNSUPPORTED, "circuit exceeds target qubit count")
    if shots > int(fixture["max_shots"]):
        raise ProtocolError(UNSUPPORTED, "shots exceed target limit")
    parsed = _parse_circuit(circuit)
    isa, details = transpile_isa(parsed, target, circuit, seed)
    decision = decide_cost(
        fixture.get("cost"),
        shots,
        (cost_policy or {}).get("max_cost_microusd"),
        bool((cost_policy or {}).get("allow_unknown", False)),
        max_quote_age_seconds=int((cost_policy or {}).get("max_quote_age_seconds", 86_400)),
    )
    return {
        "provider": "ibm-quantum",
        "device": fixture["device"],
        "device_kind": fixture["device_kind"],
        "execution": "dry_run_no_auth_no_network",
        "shots": shots,
        "seed": seed,
        "registers": details["registers"],
        "parameters": sorted(parameter.name for parameter in parsed.parameters),
        "layout": details["layout"],
        "isa_qasm": details["isa_qasm"],
        "isa_operations": details["operations"],
        "target": {
            "num_qubits": fixture["num_qubits"],
            "basis_gates": fixture["basis_gates"],
            "coupling_map": fixture["coupling_map"],
            "precision": fixture["precision"],
        },
        "cost": decision,
        "hardware_simulation": False,
        "notes": [
            "offline target fixture; no IBM authentication or network call",
            "ISA transpilation used the actual pinned Qiskit transpiler and Target",
        ],
    }


def run_offline(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    cost_policy: dict[str, Any] | None,
) -> dict[str, Any]:
    plan_data = plan(fixture_path, circuit, shots, seed, cost_policy)
    _require_aer()
    target, fixture = load_target(fixture_path)
    parsed = _parse_circuit(circuit)
    isa, details = transpile_isa(parsed, target, circuit, seed)
    from qiskit_aer import AerSimulator

    simulator = AerSimulator()
    try:
        raw = simulator.run(isa, shots=shots, seed_simulator=int(seed)).result()
        counts = _normalize_ibm_counts(raw, circuit, shots, isa)
    except ProtocolError:
        raise
    except Exception as error:  # noqa: BLE001 - Aer failure is typed
        raise ProtocolError(INTERNAL, f"local Aer execution failed: {error}") from error
    plan_data.update(
        {
            "execution": "offline_fixture_simulation_not_hardware",
            "simulator": {
                "engine": "qiskit-aer",
                "mode": "local_ideal_statevector",
                "hardware": False,
            },
            "counts": counts,
            "layout": details["layout"],
            "isa_qasm": details["isa_qasm"],
            "hardware_simulation": False,
        }
    )
    return plan_data


class IbmRuntimeBoundary:
    """Narrow, injectable production boundary over the pinned IBM SDK."""

    def create_service(
        self,
        credential_env: str,
        channel: str | None,
        instance: str | None,
        region: str | None,
    ) -> Any:
        token = os.environ.get(credential_env)
        if not token:
            raise ProtocolError(
                AUTH_REQUIRED, "the referenced IBM credential environment variable is not set"
            )
        from qiskit_ibm_runtime import QiskitRuntimeService

        options: dict[str, Any] = {"token": token}
        if channel:
            options["channel"] = channel
        if instance:
            options["instance"] = instance
        if region:
            options["region"] = region
        try:
            return QiskitRuntimeService(**options)
        except Exception as error:  # noqa: BLE001 - auth/transport classification
            text = str(error).lower()
            code = "AUTH" if ("auth" in text or "token" in text or "unauthor" in text) else "THROTTLE" if "throttl" in text else "UNKNOWN"
            if code == "AUTH":
                from .protocol import PROVIDER_AUTH_FAILED

                raise ProtocolError(PROVIDER_AUTH_FAILED, "IBM service authentication failed") from error
            if code == "THROTTLE":
                from .protocol import PROVIDER_THROTTLED

                raise ProtocolError(
                    PROVIDER_THROTTLED, "IBM service throttled the request", retryable=True
                ) from error
            from .protocol import PROVIDER_TIMEOUT

            raise ProtocolError(PROVIDER_TIMEOUT, "IBM service request failed") from error

    def get_backend(self, service: Any, device: str) -> Any:
        try:
            return service.backend(device)
        except Exception as error:  # noqa: BLE001
            text = str(error).lower()
            from .protocol import PROVIDER_THROTTLED

            if "throttl" in text:
                raise ProtocolError(
                    PROVIDER_THROTTLED, "IBM backend lookup was throttled", retryable=True
                ) from error
            from .protocol import PROVIDER_TIMEOUT

            raise ProtocolError(PROVIDER_TIMEOUT, "IBM backend lookup failed") from error

    def create_sampler(self, backend: Any, options: dict[str, Any] | None) -> Any:
        from qiskit_ibm_runtime import SamplerV2

        return SamplerV2(mode=backend, options=options or None)

    def get_job(self, service: Any, job_id: str) -> Any:
        return service.job(job_id)


def _job_status_text(job: Any) -> str:
    try:
        status = job.status()
    except Exception as error:  # noqa: BLE001
        text = str(error).lower()
        from .protocol import PROVIDER_THROTTLED, PROVIDER_TIMEOUT

        if "throttl" in text:
            raise ProtocolError(
                PROVIDER_THROTTLED, "IBM job status read was throttled", retryable=True
            ) from error
        raise ProtocolError(PROVIDER_TIMEOUT, "IBM job status read failed") from error
    name = getattr(status, "name", None) or str(status)
    return str(name).upper()


def map_status(status_text: str) -> tuple[str, bool]:
    normalized = str(status_text).upper()
    if normalized in {"QUEUED", "INITIALIZING", "VALIDATING", "PENDING"}:
        return ("QUEUED", False)
    if normalized in {"RUNNING", "EXECUTING"}:
        return ("RUNNING", False)
    if normalized in {"DONE", "COMPLETED", "JOB_COMPLETED"}:
        return ("COMPLETED", True)
    if normalized in {"CANCELLED", "CANCELED", "CANCELLING"}:
        return ("CANCELLED", True)
    if normalized == "PARTIALLY_COMPLETED":
        return ("PARTIAL", True)
    if normalized in {"ERROR", "FAILED", "JOB_ERROR"}:
        return ("FAILED", True)
    return ("UNKNOWN", False)


def usage(job: Any) -> dict[str, Any]:
    try:
        value = job.usage()
    except Exception:  # noqa: BLE001 - usage is frequently unavailable
        return {"status": "UNKNOWN", "source": "ibm_job_usage_unavailable"}
    if isinstance(value, dict):
        safe: dict[str, Any] = {}
        for key, item in list(value.items())[:64]:
            if isinstance(key, str) and len(key) <= 64 and isinstance(
                item, (str, int, float, bool, type(None))
            ):
                safe[key] = item
        return {"status": "REPORTED", "source": "ibm_job_usage", "usage": safe}
    return {"status": "UNKNOWN", "source": "ibm_job_usage_malformed"}


def error_message(job: Any) -> str | None:
    try:
        message = job.error_message()
    except Exception:  # noqa: BLE001
        return None
    return str(message)[:500] if message else None


def cancel_job(boundary: IbmRuntimeBoundary, service: Any, job_id: str) -> dict[str, Any]:
    job = boundary.get_job(service, job_id)
    try:
        job.cancel()
    except Exception as error:  # noqa: BLE001
        text = str(error).lower()
        from .protocol import PROVIDER_THROTTLED, PROVIDER_TIMEOUT

        if "throttl" in text:
            raise ProtocolError(
                PROVIDER_THROTTLED, "IBM cancellation request was throttled", retryable=True
            ) from error
        raise ProtocolError(PROVIDER_TIMEOUT, "IBM cancellation request failed") from error
    status = _job_status_text(job)
    mapped, terminal = map_status(status)
    return {
        "provider": "ibm-quantum",
        "job_id": job_id,
        "cancel_requested": True,
        "status": mapped,
        "terminal": terminal,
        "raw_status": status[:64],
        "notes": ["cancellation was requested; IBM confirmation is not guaranteed"],
    }


def fetch_result(
    fixture_path: str,
    boundary: IbmRuntimeBoundary,
    service: Any,
    job_id: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
) -> dict[str, Any]:
    job = boundary.get_job(service, job_id)
    status = _job_status_text(job)
    mapped, terminal = map_status(status)
    if mapped != "COMPLETED":
        raise ProtocolError(
            UNSUPPORTED, "IBM job is not completed; results are not available"
        )
    target, _fixture = load_target(fixture_path)
    parsed = _parse_circuit(circuit)
    isa, details = transpile_isa(parsed, target, circuit, seed)
    counts = normalize_job_result(job, circuit, shots, isa)
    return {
        "provider": "ibm-quantum",
        "job_id": job_id,
        "status": mapped,
        "terminal": terminal,
        "counts": counts,
        "usage": usage(job),
        "layout": details["layout"],
        "notes": ["result decoded through the actual pinned IBM SDK result object"],
    }


def normalize_job_result(job: Any, circuit: dict[str, Any], shots: int, isa: Any) -> dict[str, Any]:
    try:
        result = job.result()
    except Exception as error:  # noqa: BLE001
        text = str(error).lower()
        from .protocol import PROVIDER_THROTTLED, PROVIDER_TIMEOUT

        if "throttl" in text:
            raise ProtocolError(
                PROVIDER_THROTTLED, "IBM result retrieval was throttled", retryable=True
            ) from error
        if "timeout" in text or "timed out" in text:
            raise ProtocolError(PROVIDER_TIMEOUT, "IBM result retrieval timed out") from error
        raise ProtocolError(RESULT_MALFORMED, "IBM result retrieval failed") from error
    return _normalize_ibm_counts(result, circuit, shots, isa)


def submit(
    fixture_path: str,
    circuit: dict[str, Any],
    shots: int,
    seed: int,
    device_name: str,
    authorization: dict[str, Any],
    credential_env: str,
    config: dict[str, Any],
    cost_decision: dict[str, Any],
    boundary: IbmRuntimeBoundary | None = None,
    attempt_store: Any = None,
    attempt_id: str | None = None,
) -> dict[str, Any]:
    """Submit a real job. Only called by an explicitly armed bridge command."""

    if authorization.get("armed") is not True or authorization.get("allow_live") is not True:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "live IBM submission is not authorized")
    if device_name not in authorization.get("device_allowlist", []):
        raise ProtocolError(AUTHORIZATION_REQUIRED, "device is not in the authorization allowlist")
    if cost_decision.get("status") != "KNOWN":
        raise ProtocolError(
            "COST_UNKNOWN" if cost_decision.get("status") != "STALE" else "COST_STALE",
            "a hard cost bound is unavailable; refusing live submission",
        )
    if cost_decision.get("reservation_microusd", 0) > authorization["max_cost_microusd"]:
        raise ProtocolError("COST_EXCEEDED", "reservation exceeds the authorized spend")
    if not credential_env:
        raise ProtocolError(AUTHORIZATION_REQUIRED, "no IBM credential reference is configured")
    _require_qiskit()
    target, fixture = load_target(fixture_path)
    parsed = _parse_circuit(circuit)
    isa, details = transpile_isa(parsed, target, circuit, seed)
    boundary = boundary or IbmRuntimeBoundary()
    service = boundary.create_service(
        credential_env, config.get("channel"), config.get("instance"), config.get("region")
    )
    backend = boundary.get_backend(service, device_name)
    sampler = boundary.create_sampler(backend, config.get("sampler_options"))
    if attempt_store is not None and attempt_id is not None:
        attempt_store.update(
            attempt_id,
            state="intent",
            status="SUBMITTING",
            layout=details["layout"],
        )
    try:
        job = sampler.run([(isa,)], shots=int(shots))
    except Exception as error:  # noqa: BLE001 - ambiguous writes are never retried
        if attempt_store is not None and attempt_id is not None:
            attempt_store.update(attempt_id, state="submission_unknown", status="LOST_ACK")
        raise ProtocolError(
            "SUBMISSION_UNKNOWN",
            "IBM SamplerV2 submission outcome is unknown; do not blindly resubmit",
            details={"cause": type(error).__name__},
        ) from error
    job_id = job.job_id()
    if not isinstance(job_id, str) or not job_id or len(job_id) > 128:
        if attempt_store is not None and attempt_id is not None:
            attempt_store.update(attempt_id, state="submission_unknown", status="NO_ID")
        raise ProtocolError(
            "SUBMISSION_UNKNOWN", "IBM SDK returned no usable job id; submission is ambiguous"
        )
    if attempt_store is not None and attempt_id is not None:
        attempt_store.update(
            attempt_id, state="submitted", status="SUBMITTED", external_id=job_id
        )
    return {
        "provider": "ibm-quantum",
        "device": device_name,
        "device_kind": fixture["device_kind"],
        "job_id": job_id,
        "status": "SUBMITTED",
        "usage": {"status": "UNKNOWN", "source": "ibm_usage_not_queried"},
        "layout": details["layout"],
        "isa_operations": details["operations"],
        "shots": shots,
        "seed": seed,
        "cost_reserved_microusd": cost_decision["reservation_microusd"],
        "notes": [
            "live submission was explicitly armed by the caller",
            "provider idempotency is not asserted where the SDK does not guarantee it",
        ],
    }


# ---------------------------------------------------------------------------
# Read-only live discovery (HR206). This is the only code path that creates a
# real QiskitRuntimeService from a credential reference. Offline commands never
# call it. Tests intercept the documented SDK boundary; live use is owner-run.
# ---------------------------------------------------------------------------

DISCOVERY_MAX_DEVICES = 256


def _backend_name(backend: Any) -> str:
    for attribute in ("name", "backend_name"):
        value = getattr(backend, attribute, None)
        if callable(value):
            value = value()
        if isinstance(value, str) and value:
            return value[:128]
    raise ProtocolError(UNSUPPORTED, "IBM SDK returned a backend without a name")


def _backend_configuration(backend: Any) -> dict[str, Any]:
    for attribute in ("configuration", "config"):
        value = getattr(backend, attribute, None)
        if callable(value):
            value = value()
        if isinstance(value, dict):
            return value
        if value is not None and hasattr(value, "to_dict"):
            try:
                converted = value.to_dict()
            except Exception:  # noqa: BLE001
                converted = None
            if isinstance(converted, dict):
                return converted
    return {}


def _backend_status(backend: Any) -> dict[str, Any]:
    status = getattr(backend, "status", None)
    if callable(status):
        try:
            status = status()
        except Exception:  # noqa: BLE001 - status outage must not crash discovery
            return {"operational": None, "pending_jobs": None, "source": "status_unavailable"}
    operational = getattr(status, "operational", None)
    pending = getattr(status, "pending_jobs", None)
    return {
        "operational": bool(operational) if operational is not None else None,
        "pending_jobs": int(pending) if isinstance(pending, int) else None,
        "source": "sdk_backend_status",
    }


def _backend_coupling(backend: Any, configuration: dict[str, Any]) -> list[list[int]]:
    coupling = configuration.get("coupling_map")
    if coupling is None:
        target = getattr(backend, "target", None)
        if target is not None and hasattr(target, "build_coupling_map"):
            try:
                built = target.build_coupling_map()
                coupling = list(built) if built is not None else []
            except Exception:  # noqa: BLE001
                coupling = []
    edges: list[list[int]] = []
    if isinstance(coupling, (list, tuple)):
        for edge in coupling[:100_000]:
            try:
                pair = [int(edge[0]), int(edge[1])]
            except (TypeError, ValueError, IndexError):
                continue
            if pair[0] != pair[1]:
                edges.append(pair)
    return edges


def _backend_calibration_epoch(backend: Any) -> str | None:
    properties = getattr(backend, "properties", None)
    if not callable(properties):
        return None
    try:
        value = properties()
    except Exception:  # noqa: BLE001 - calibration is optional read-only metadata
        return None
    for attribute in ("last_update_date", "datetime"):
        candidate = getattr(value, attribute, None)
        if candidate is not None:
            text = str(candidate)
            return text[:128] if text else None
    return None


def discover(
    credential_env: str,
    config: dict[str, Any] | None = None,
    service: Any = None,
    boundary: "IbmRuntimeBoundary | None" = None,
    max_devices: int = DISCOVERY_MAX_DEVICES,
) -> dict[str, Any]:
    """List IBM devices read-only through the official pinned SDK.

    Returns one explicit fixture document per discovered device plus provider
    wire capabilities. Missing required fields are reported as per-device errors
    and never replaced with invented values.
    """

    config = config or {}
    if not credential_env:
        raise ProtocolError(AUTH_REQUIRED, "live IBM discovery requires a credential reference")
    boundary = boundary or IbmRuntimeBoundary()
    if service is None:
        service = boundary.create_service(
            credential_env, config.get("channel"), config.get("instance"), config.get("region")
        )
    try:
        backends = list(service.backends())
    except Exception as error:  # noqa: BLE001 - classify transport failures
        text = str(error).lower()
        if "auth" in text or "token" in text or "unauthor" in text:
            from .protocol import PROVIDER_AUTH_FAILED

            raise ProtocolError(PROVIDER_AUTH_FAILED, "IBM discovery authentication failed") from error
        from .protocol import PROVIDER_TIMEOUT

        raise ProtocolError(PROVIDER_TIMEOUT, "IBM device listing failed") from error
    if len(backends) > int(max_devices):
        backends = backends[: int(max_devices)]
    devices: list[dict[str, Any]] = []
    errors: list[dict[str, str]] = []
    sdk = sdk_info()
    for backend in backends:
        try:
            name = _backend_name(backend)
        except ProtocolError as error:
            errors.append({"device": "unknown", "code": error.code})
            continue
        configuration = _backend_configuration(backend)
        num_qubits = getattr(backend, "num_qubits", None) or configuration.get("n_qubits")
        if not isinstance(num_qubits, int) or not (1 <= num_qubits <= 4096):
            errors.append({"device": name, "code": "MISSING_NUM_QUBITS"})
            continue
        max_shots = configuration.get("max_shots")
        if not isinstance(max_shots, int) or not (1 <= max_shots <= 1_000_000_000):
            max_shots = 100_000
            shots_source = "ibm_documented_default_not_device_specific"
        else:
            shots_source = "sdk_backend_configuration"
        coupling = _backend_coupling(backend, configuration)
        status = _backend_status(backend)
        basis = configuration.get("basis_gates") or []
        if not isinstance(basis, list):
            basis = []
        fixture_probe = {
            "num_qubits": num_qubits,
            "coupling_map": coupling,
        }
        try:
            from qiskit.transpiler import CouplingMap, Target
            from qiskit.circuit import Measure, Reset

            target = Target.from_configuration(
                basis_gates=list(basis) or ["rz", "sx", "x", "cx"],
                num_qubits=num_qubits,
                coupling_map=CouplingMap([tuple(edge) for edge in coupling]) if coupling else None,
            )
            target.add_instruction(Measure(), {(index,): None for index in range(num_qubits)})
            target.add_instruction(Reset(), {(index,): None for index in range(num_qubits)})
            gates = _probe_gates(target, fixture_probe)
        except Exception:  # noqa: BLE001 - fall back to advertised names
            advertised = set()
            op_names = getattr(backend, "operation_names", None) or configuration.get("basis_gates") or []
            for item in op_names:
                text = str(item).lower()
                if text in GATE_SET:
                    advertised.add(text)
            gates = sorted(advertised)
        if not gates:
            errors.append({"device": name, "code": "NO_QRT_GATE_SUPPORT"})
            continue
        connectivity = _connectivity(fixture_probe)
        calibration_epoch = _backend_calibration_epoch(backend)
        fixture = {
            "schema_version": 1,
            "provider": "ibm-quantum",
            "device": name,
            "device_kind": "qpu",
            "num_qubits": num_qubits,
            "basis_gates": list(basis) or gates,
            "coupling_map": coupling,
            "max_shots": max_shots,
            "precision": "f64",
            "cost": {
                "fixed_microusd": None,
                "per_shot_microusd": None,
                "source": "ibm_live_discovery_price_unknown",
                "quoted_unix": None,
            },
            "queue": {
                "known": False,
                "estimate_seconds": None,
                "source": "ibm_discovery_queue_not_exposed_as_seconds",
            },
            "region": config.get("region"),
        }
        wire = {
            "provider": "ibm-quantum",
            "device": name,
            "device_kind": "qpu",
            "max_qubits": num_qubits,
            "max_shots": max_shots,
            "max_shots_source": shots_source,
            "gates": gates,
            "basis_gates": list(basis),
            "connectivity": connectivity,
            "edges": coupling[:10_000],
            "supports_mid_circuit": bool(configuration.get("supports_mid_circuit", False)),
            "supports_reset": bool(configuration.get("supports_reset", False)),
            "supports_conditionals": bool(configuration.get("supports_conditionals", False)),
            "precision": "f64",
            "cost": fixture["cost"],
            "queue": fixture["queue"],
            "region": config.get("region"),
            "live": True,
            "sdk": sdk,
            "target_summary": {
                "calibration_epoch": calibration_epoch,
                "backend_status": status,
                "sdk_version": (sdk.get("versions") or {}).get("qiskit-ibm-runtime"),
            },
            "device_status": "online" if status.get("operational") is not False else "unavailable",
            "disabled": False,
        }
        devices.append(
            {
                "provider": "ibm-quantum",
                "device": name,
                "device_kind": "qpu",
                "status": wire["device_status"],
                "disabled": False,
                "sdk_version": (sdk.get("versions") or {}).get("qiskit-ibm-runtime"),
                "source": "ibm_sdk_read_only_discovery",
                "evidence_class": "configured_live",
                "fixture": fixture,
                "wire_capabilities": wire,
            }
        )
    return {
        "provider": "ibm-quantum",
        "devices": devices,
        "errors": errors,
        "auth_attempted": True,
        "network_attempted": True,
        "sdk": sdk,
        "notes": [
            "read-only device listing; no job, reservation, bucket or spend was created",
            "missing max_shots uses a documented provider default and is labelled",
        ],
    }
