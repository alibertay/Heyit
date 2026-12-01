#!/usr/bin/env python3
"""Shared CuPy state-vector engine for the one-shot bridge and persistent worker.

The engine executes the same complex128 gate kernels as the historical bridge.
It has no CPU fallback: missing CUDA, malformed requests and unsupported gates
raise :class:`GpuError` with a stable kind so the Rust parent can map them to
typed runtime errors. Every logical job allocates a fresh device state vector;
no amplitudes or measurement state survive between jobs.

Stage timings are recorded with ``time.perf_counter`` and CUDA events. They are
diagnostic measurements only and never alter numerical behaviour.
"""
from __future__ import annotations

import ast
import json
import math
import os
import random
import re
import time

_MODULE_START = time.perf_counter()
_IMPORT_START = time.perf_counter()

import cupy as cp  # noqa: E402
import numpy as np  # noqa: E402

_CUPY_IMPORT_SECONDS = time.perf_counter() - _IMPORT_START
_QISKIT_IMPORT_SECONDS = 0.0
_MODULE_IMPORT_SECONDS = time.perf_counter() - _MODULE_START

PROTOCOL_VERSION = 1
MAX_QUBITS = 26
MAX_QASM_BYTES = 1_048_576
MAX_SHOTS = 1_000_000
MAX_FRAME_BYTES = 64 * 1024 * 1024

GATES_1Q = {"id", "x", "y", "z", "h", "s", "sdg", "t", "tdg", "rx", "ry", "rz"}
GATES_2Q = {"cx", "cz", "swap", "cp"}


class GpuError(Exception):
    """Typed worker failure. ``kind`` is part of the framed IPC contract."""

    def __init__(self, kind: str, message: str):
        super().__init__(message)
        self.kind = kind
        self.message = message


_device_info: dict | None = None
_context_init_seconds: float | None = None
_context_init_count = 0
_context_id: str | None = None


def import_timings() -> dict:
    return {
        "cupy_import_seconds": _CUPY_IMPORT_SECONDS,
        "qiskit_import_seconds": _QISKIT_IMPORT_SECONDS,
        "qiskit_imported": _QISKIT_IMPORT_SECONDS > 0.0,
        "module_import_seconds": _MODULE_IMPORT_SECONDS,
    }


class ParsedCircuit:
    def __init__(self, qubits: int, clbits: int, ops: list, parser: str):
        self.qubits = qubits
        self.clbits = clbits
        self.ops = ops
        self.parser = parser


def _safe_angle(text: str) -> float:
    tree = ast.parse(text.strip(), mode="eval")

    def evaluate(node):
        if isinstance(node, ast.Expression):
            return evaluate(node.body)
        if isinstance(node, ast.Constant) and isinstance(node.value, (int, float)):
            return float(node.value)
        if isinstance(node, ast.Name):
            constants = {"pi": math.pi, "e": math.e, "tau": math.tau}
            if node.id in constants:
                return constants[node.id]
            raise ValueError(f"unknown constant {node.id}")
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.UAdd, ast.USub)):
            value = evaluate(node.operand)
            return value if isinstance(node.op, ast.UAdd) else -value
        if isinstance(node, ast.BinOp) and isinstance(
            node.op, (ast.Add, ast.Sub, ast.Mult, ast.Div, ast.Pow)
        ):
            left, right = evaluate(node.left), evaluate(node.right)
            if isinstance(node.op, ast.Add):
                return left + right
            if isinstance(node.op, ast.Sub):
                return left - right
            if isinstance(node.op, ast.Mult):
                return left * right
            if isinstance(node.op, ast.Div):
                return left / right
            return left**right
        raise ValueError("unsupported angle expression")

    value = evaluate(tree)
    if not math.isfinite(value):
        raise ValueError("angle is not finite")
    return value


def _parse_operands(text: str, expected: int) -> list[int]:
    refs = re.findall(r"[A-Za-z_]\w*\s*\[\s*(\d+)\s*\]", text)
    if len(refs) != expected:
        raise ValueError(f"expected {expected} qubit operands, got {len(refs)}")
    return [int(value) for value in refs]


def _fast_parse(qasm: str) -> ParsedCircuit:
    """Parse the canonical QASM 3 subset emitted by QRT without importing Qiskit.

    Unknown syntax raises and the caller falls back to the pinned Qiskit parser;
    the fast path never guesses at unsupported operations.
    """
    qubits = None
    clbits = None
    ops: list = []
    measurements: dict[int, int] = {}
    for raw_line in qasm.replace("\r\n", "\n").replace("\r", "\n").split("\n"):
        line = raw_line.split("//", 1)[0].strip()
        if not line:
            continue
        if line.startswith("OPENQASM") or line.startswith("include ") or line.startswith("input "):
            continue
        match = re.fullmatch(r"qubit\s*\[\s*(\d+)\s*\]\s*[A-Za-z_]\w*\s*;", line)
        if match:
            qubits = int(match.group(1))
            continue
        match = re.fullmatch(r"bit\s*\[\s*(\d+)\s*\]\s*[A-Za-z_]\w*\s*;", line)
        if match:
            clbits = int(match.group(1))
            continue
        if line.startswith("barrier"):
            continue
        match = re.fullmatch(
            r"[A-Za-z_]\w*\s*\[\s*(\d+)\s*\]\s*=\s*measure\s+[A-Za-z_]\w*\s*\[\s*(\d+)\s*\]\s*;",
            line,
        )
        if match:
            if qubits is None:
                raise ValueError("measurement before qubit declaration")
            clbit, qubit = int(match.group(1)), int(match.group(2))
            measurements[clbit] = qubit
            ops.append(("measure", qubit, clbit))
            continue
        if re.fullmatch(r"[A-Za-z_]\w*\s*=\s*measure\s+[A-Za-z_]\w*\s*;", line):
            if qubits is None or clbits is None:
                raise ValueError("bulk measurement before declarations")
            for index in range(min(qubits, clbits)):
                measurements[index] = index
                ops.append(("measure", index, index))
            continue
        match = re.fullmatch(r"([A-Za-z_]\w*)\s*(?:\((.*)\))?\s*(.*?)\s*;", line)
        if not match:
            raise ValueError(f"unsupported QASM line {line!r}")
        name = match.group(1).lower()
        angle_text = match.group(2)
        if name not in GATES_1Q and name not in GATES_2Q:
            raise ValueError(f"unsupported gate {name}")
        if qubits is None:
            raise ValueError("gate before qubit declaration")
        targets = _parse_operands(match.group(3), 1 if name in GATES_1Q else 2)
        if any(target >= qubits for target in targets):
            raise ValueError("gate target outside the declared qubit register")
        angle = _safe_angle(angle_text) if angle_text is not None else None
        if name in GATES_1Q:
            ops.append(("1q", name, targets[0], angle))
        else:
            ops.append(("2q", name, targets[0], targets[1], angle))
    if qubits is None:
        raise ValueError("no qubit declaration")
    return ParsedCircuit(qubits, clbits if clbits is not None else 0, ops, "fast")


def _qiskit_parse(qasm: str) -> ParsedCircuit:
    global _QISKIT_IMPORT_SECONDS
    started = time.perf_counter()
    from qiskit import qasm3  # noqa: PLC0415

    _QISKIT_IMPORT_SECONDS += time.perf_counter() - started
    circuit = qasm3.loads(qasm)
    n = circuit.num_qubits
    ops: list = []
    for instruction in circuit.data:
        operation = instruction.operation
        name = operation.name
        targets = [circuit.find_bit(qubit).index for qubit in instruction.qubits]
        if name in GATES_1Q:
            angle = float(operation.params[0]) if operation.params else None
            ops.append(("1q", name, targets[0], angle))
        elif name in GATES_2Q:
            angle = float(operation.params[0]) if operation.params else None
            ops.append(("2q", name, targets[0], targets[1], angle))
        elif name == "measure":
            clbits = [circuit.find_bit(bit).index for bit in instruction.clbits]
            ops.append(("measure", targets[0], clbits[0]))
        elif name == "barrier":
            continue
        else:
            raise GpuError("unsupported", f"unsupported dynamic/unsupported operation {name}")
    return ParsedCircuit(n, circuit.num_clbits, ops, "qiskit")


def parse_circuit(qasm: str) -> ParsedCircuit:
    try:
        return _fast_parse(qasm)
    except Exception:  # noqa: BLE001
        try:
            return _qiskit_parse(qasm)
        except GpuError:
            raise
        except Exception as error:  # noqa: BLE001
            raise GpuError("invalid_input", f"QASM parse failed: {error}") from error


def _now_ms() -> int:
    return int(time.time() * 1000)


def _check_deadline(deadline_unix_ms: int | None, stage: str) -> None:
    if deadline_unix_ms is not None and _now_ms() > int(deadline_unix_ms):
        raise GpuError("timeout", f"request deadline exceeded during {stage}")


def ensure_device(device_index: int = 0) -> dict:
    """Initialize exactly one CUDA context per process and cache device facts."""
    global _device_info, _context_init_seconds, _context_init_count, _context_id
    if _device_info is not None:
        return _device_info
    started = time.perf_counter()
    try:
        count = cp.cuda.runtime.getDeviceCount()
    except Exception as error:  # noqa: BLE001
        raise GpuError("backend_unavailable", f"CUDA device discovery failed: {error}") from error
    if count < 1:
        raise GpuError("backend_unavailable", "no CUDA device is visible")
    if device_index < 0 or device_index >= count:
        raise GpuError("invalid_input", f"CUDA device index {device_index} is outside 0..{count - 1}")
    try:
        cp.cuda.Device(device_index).use()
        # Touch device memory so the context is created before the first job.
        scratch = cp.zeros(1, dtype=cp.complex128)
        scratch[0] = 1.0
        cp.cuda.Stream.null.synchronize()
        del scratch
        props = cp.cuda.runtime.getDeviceProperties(device_index)
        free_memory, total_memory = cp.cuda.Device(device_index).mem_info
        driver_version = cp.cuda.runtime.driverGetVersion()
        runtime_version = cp.cuda.runtime.runtimeGetVersion()
        name = props["name"].decode() if isinstance(props["name"], bytes) else str(props["name"])
        compute = f"{props['major']}.{props['minor']}"
        multi_processors = int(props["multiProcessorCount"])
        clock_rate_khz = int(props["clockRate"])
    except Exception as error:  # noqa: BLE001
        raise GpuError("backend_unavailable", f"CUDA context initialization failed: {error}") from error
    _context_init_seconds = time.perf_counter() - started
    _context_init_count += 1
    _context_id = f"{os.getpid()}:{name}:{time.time_ns()}"
    _device_info = {
        "device_index": device_index,
        "device": name,
        "compute_capability": compute,
        "multiprocessors": multi_processors,
        "clock_rate_khz": clock_rate_khz,
        "total_memory_bytes": int(total_memory),
        "free_memory_bytes": int(free_memory),
        "driver_version": int(driver_version),
        "runtime_version": int(runtime_version),
        "cupy_version": str(cp.__version__),
        "numpy_version": str(np.__version__),
        "pid": os.getpid(),
        "context_id": _context_id,
        "context_init_count": _context_init_count,
        "context_init_seconds": _context_init_seconds,
    }
    return _device_info


def device_snapshot() -> dict:
    """Return current device facts; initializes the context when necessary."""
    info = dict(ensure_device())
    free_memory, total_memory = cp.cuda.Device(0).mem_info
    pool = cp.get_default_memory_pool()
    info["free_memory_bytes"] = int(free_memory)
    info["total_memory_bytes"] = int(total_memory)
    info["memory_pool_used_bytes"] = int(pool.used_bytes())
    info["memory_pool_total_bytes"] = int(pool.total_bytes())
    info["probe_unix_ms"] = _now_ms()
    return info


def matrix_1q(name: str, angle: float | None):
    if name == "id":
        return cp.array([[1, 0], [0, 1]], dtype=cp.complex128)
    if name == "x":
        return cp.array([[0, 1], [1, 0]], dtype=cp.complex128)
    if name == "y":
        return cp.array([[0, -1j], [1j, 0]], dtype=cp.complex128)
    if name == "z":
        return cp.array([[1, 0], [0, -1]], dtype=cp.complex128)
    if name == "h":
        return cp.array([[1, 1], [1, -1]], dtype=cp.complex128) / math.sqrt(2)
    if name == "s":
        return cp.diag(cp.array([1, 1j], dtype=cp.complex128))
    if name == "sdg":
        return cp.diag(cp.array([1, -1j], dtype=cp.complex128))
    if name == "t":
        return cp.diag(
            cp.array([1, complex(math.cos(math.pi / 4), math.sin(math.pi / 4))], dtype=cp.complex128)
        )
    if name == "tdg":
        return cp.diag(
            cp.array([1, complex(math.cos(math.pi / 4), -math.sin(math.pi / 4))], dtype=cp.complex128)
        )
    theta = float(angle)
    c, s = math.cos(theta / 2), math.sin(theta / 2)
    if name == "rx":
        return cp.array([[c, -1j * s], [-1j * s, c]], dtype=cp.complex128)
    if name == "ry":
        return cp.array([[c, -s], [s, c]], dtype=cp.complex128)
    if name == "rz":
        return cp.diag(
            cp.array(
                [
                    complex(math.cos(theta / 2), -math.sin(theta / 2)),
                    complex(math.cos(theta / 2), math.sin(theta / 2)),
                ],
                dtype=cp.complex128,
            )
        )
    raise GpuError("unsupported", f"unsupported 1q gate {name}")


def apply_1q(state: cp.ndarray, n: int, target: int, matrix: cp.ndarray):
    low = 1 << target
    high = 1 << (n - target - 1)
    view = state.reshape(high, 2, low)
    a = view[:, 0, :].copy()
    b = view[:, 1, :].copy()
    view[:, 0, :] = matrix[0, 0] * a + matrix[0, 1] * b
    view[:, 1, :] = matrix[1, 0] * a + matrix[1, 1] * b


def matrix_2q(name: str, angle: float | None):
    if name == "cx":
        return cp.array(
            [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 0, 1], [0, 0, 1, 0]], dtype=cp.complex128
        )
    if name == "cz":
        return cp.diag(cp.array([1, 1, 1, -1], dtype=cp.complex128))
    if name == "swap":
        return cp.array(
            [[1, 0, 0, 0], [0, 0, 1, 0], [0, 1, 0, 0], [0, 0, 0, 1]], dtype=cp.complex128
        )
    if name == "cp":
        phase = complex(math.cos(float(angle)), math.sin(float(angle)))
        return cp.diag(cp.array([1, 1, 1, phase], dtype=cp.complex128))
    raise GpuError("unsupported", f"unsupported 2q gate {name}")


def apply_2q(state: cp.ndarray, n: int, a: int, b: int, matrix: cp.ndarray):
    size = state.size
    indices = cp.arange(size, dtype=cp.uint64)
    ma, mb = 1 << a, 1 << b
    base = indices[(indices & cp.uint64(ma | mb)) == 0]
    i00 = base
    i01 = base | cp.uint64(mb)
    i10 = base | cp.uint64(ma)
    i11 = base | cp.uint64(ma | mb)
    amps = [state[i00].copy(), state[i01].copy(), state[i10].copy(), state[i11].copy()]
    for out, idx in enumerate((i00, i01, i10, i11)):
        state[idx] = (
            matrix[out, 0] * amps[0]
            + matrix[out, 1] * amps[1]
            + matrix[out, 2] * amps[2]
            + matrix[out, 3] * amps[3]
        )


def _validate_request(request: dict) -> tuple[str, str, int, int, int | None, bool]:
    if not isinstance(request, dict):
        raise GpuError("invalid_input", "request must be a JSON object")
    qasm = request.get("qasm")
    if not isinstance(qasm, str) or not qasm:
        raise GpuError("invalid_input", "qasm must be a non-empty string")
    if len(qasm.encode("utf-8", errors="replace")) > MAX_QASM_BYTES:
        raise GpuError("invalid_input", f"qasm exceeds {MAX_QASM_BYTES} bytes")
    mode = request.get("mode", "counts")
    if mode not in {"counts", "statevector"}:
        raise GpuError("unsupported", f"unsupported GPU mode {mode!r}")
    try:
        shots = int(request.get("shots", 1024))
        seed = int(request.get("seed", 0))
    except (TypeError, ValueError) as error:
        raise GpuError("invalid_input", f"shots/seed must be integers: {error}") from error
    if shots < 1 or shots > MAX_SHOTS:
        raise GpuError("invalid_input", f"shots {shots} outside 1..={MAX_SHOTS}")
    if seed < 0 or seed > 0xFFFF_FFFF_FFFF_FFFF:
        raise GpuError("invalid_input", "seed must fit in an unsigned 64-bit integer")
    deadline = request.get("deadline_unix_ms")
    if deadline is not None:
        try:
            deadline = int(deadline)
        except (TypeError, ValueError) as error:
            raise GpuError("invalid_input", f"deadline_unix_ms must be an integer: {error}") from error
    profile = bool(request.get("profile", False))
    return qasm, mode, shots, seed, deadline, profile


def run(request: dict) -> dict:
    """Execute one independent job and return a JSON-serializable response."""
    started = time.perf_counter()
    qasm, mode, shots, seed, deadline, profile = _validate_request(request)
    _check_deadline(deadline, "request validation")
    info = ensure_device()
    timings = import_timings()
    timings["context_init_seconds"] = _context_init_seconds or 0.0

    parse_started = time.perf_counter()
    circuit = parse_circuit(qasm)
    timings["parse_qasm_seconds"] = time.perf_counter() - parse_started
    timings["qasm_parser"] = circuit.parser
    timings["qiskit_import_seconds"] = _QISKIT_IMPORT_SECONDS
    n = circuit.qubits
    if n < 1 or n > MAX_QUBITS:
        raise GpuError("unsupported", f"GPU qubit count {n} outside 1..{MAX_QUBITS}")
    _check_deadline(deadline, "QASM parse")

    free_before, total_memory = cp.cuda.Device(0).mem_info
    allocate_started = time.perf_counter()
    host_state = np.zeros(1 << n, dtype=np.complex128)
    host_state[0] = 1.0
    timings["host_allocation_seconds"] = time.perf_counter() - allocate_started

    h2d_started = time.perf_counter()
    try:
        state = cp.asarray(host_state)
    except cp.cuda.memory.OutOfMemoryError as error:
        raise GpuError(
            "out_of_memory",
            f"GPU allocation failed for {1 << n} complex128 amplitudes: {error}",
        ) from error
    timings["h2d_seconds"] = time.perf_counter() - h2d_started
    timings["h2d_bytes"] = int(host_state.nbytes)
    timings["state_bytes"] = int(host_state.nbytes)

    measurements: list[tuple[int, int]] = []
    gate_count = 0
    kernel_start = cp.cuda.Event()
    kernel_stop = cp.cuda.Event()
    kernel_start.record()
    kernel_started = time.perf_counter()
    for op in circuit.ops:
        try:
            kind = op[0]
            if kind == "1q":
                _, name, target, angle = op
                apply_1q(state, n, target, matrix_1q(name, angle))
                gate_count += 1
            elif kind == "2q":
                _, name, first, second, angle = op
                apply_2q(state, n, first, second, matrix_2q(name, angle))
                gate_count += 1
            elif kind == "measure":
                _, qubit, clbit = op
                measurements.append((clbit, qubit))
            else:
                raise GpuError("unsupported", f"unsupported parsed operation {kind}")
        except cp.cuda.memory.OutOfMemoryError as error:
            raise GpuError("out_of_memory", f"GPU kernel allocation failed: {error}") from error
        except GpuError:
            raise
        except Exception as error:  # noqa: BLE001
            if "out of memory" in str(error).lower():
                raise GpuError("out_of_memory", f"GPU kernel allocation failed: {error}") from error
            raise GpuError("backend_unavailable", f"CUDA kernel failed: {error}") from error
        if gate_count % 32 == 0:
            _check_deadline(deadline, "kernel execution")
    kernel_stop.record()
    kernel_stop.synchronize()
    timings["kernel_cuda_event_seconds"] = (
        cp.cuda.runtime.eventElapsedTime(kernel_start.ptr, kernel_stop.ptr) / 1000.0
    )
    timings["kernel_wall_seconds"] = time.perf_counter() - kernel_started
    timings["gates"] = gate_count
    timings["qubits"] = n
    free_after, _ = cp.cuda.Device(0).mem_info
    pool = cp.get_default_memory_pool()
    timings["device_memory_used_bytes"] = max(0, int(free_before - free_after))
    timings["memory_pool_used_bytes"] = int(pool.used_bytes())
    timings["memory_pool_total_bytes"] = int(pool.total_bytes())
    timings["device_total_memory_bytes"] = int(total_memory)
    timings["device_free_before_bytes"] = int(free_before)
    timings["device_free_after_bytes"] = int(free_after)

    metadata = dict(info)
    metadata["timings"] = timings
    metadata["qubits"] = n
    metadata["gates"] = gate_count

    if mode == "statevector":
        d2h_started = time.perf_counter()
        try:
            amplitudes = cp.asnumpy(state)
        except Exception as error:  # noqa: BLE001
            raise GpuError("backend_unavailable", f"GPU state transfer failed: {error}") from error
        timings["d2h_seconds"] = time.perf_counter() - d2h_started
        timings["d2h_bytes"] = int(amplitudes.nbytes)
        run_total = time.perf_counter() - started
        metadata["timings"]["run_total_seconds"] = run_total
        return {
            "ok": True,
            "amplitudes": [[float(value.real), float(value.imag)] for value in amplitudes],
            "num_qubits": n,
            "metadata": metadata,
        }

    d2h_started = time.perf_counter()
    try:
        probabilities = cp.asnumpy(cp.abs(state) ** 2)
    except Exception as error:  # noqa: BLE001
        raise GpuError("backend_unavailable", f"GPU probability transfer failed: {error}") from error
    timings["d2h_seconds"] = time.perf_counter() - d2h_started
    timings["d2h_bytes"] = int(probabilities.nbytes)

    sampling_started = time.perf_counter()
    probabilities /= probabilities.sum()
    cdf = np.cumsum(probabilities)
    cdf[-1] = 1.0
    rng = random.Random(seed)
    random_values = np.fromiter((rng.random() for _ in range(shots)), dtype=np.float64, count=shots)
    indices = np.searchsorted(cdf, random_values, side="right")
    indices = np.minimum(indices, state.size - 1)
    clbit_count = circuit.clbits
    measurement_map = {clbit: qubit for clbit, qubit in measurements}
    counts: dict[str, int] = {}
    if measurement_map:
        unique, frequencies = np.unique(indices, return_counts=True)
        for index, count in zip(unique.tolist(), frequencies.tolist()):
            bits = ["0"] * clbit_count
            for clbit, qubit in measurement_map.items():
                if (index >> qubit) & 1:
                    bits[clbit_count - 1 - clbit] = "1"
            counts["".join(bits)] = int(count)
    timings["sampling_seconds"] = time.perf_counter() - sampling_started
    timings["run_total_seconds"] = time.perf_counter() - started
    return {"ok": True, "counts": counts, "shots": shots, "metadata": metadata}


def encode_frame(document: dict, max_bytes: int = MAX_FRAME_BYTES) -> bytes:
    payload = json.dumps(document, separators=(",", ":"), allow_nan=False).encode("utf-8")
    if len(payload) > max_bytes:
        raise GpuError("invalid_input", f"encoded response exceeds {max_bytes} bytes")
    return len(payload).to_bytes(4, "big") + payload


def error_document(error: Exception, request_id: str | None = None) -> dict:
    if isinstance(error, GpuError):
        kind = error.kind
        message = error.message
    elif "out of memory" in str(error).lower():
        kind = "out_of_memory"
        message = str(error)
    elif "cuda" in type(error).__name__.lower() or "cuda" in str(error).lower():
        kind = "backend_unavailable"
        message = f"{type(error).__name__}: {error}"
    else:
        kind = "internal"
        message = f"{type(error).__name__}: {error}"
    return {
        "protocol": PROTOCOL_VERSION,
        "id": request_id,
        "ok": False,
        "error": {"kind": kind, "message": message[:2000]},
    }
