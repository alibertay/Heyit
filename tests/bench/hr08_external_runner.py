#!/usr/bin/env python3
"""Persistent Aer/Stim process for HR08 fair paired measurements.

Reads one JSON request per line, writes one JSON result per line. Circuits are
parsed/transpiled/compiled once per request and only repeated execution is
timed, matching the QRT runner's prepare-once/execute-many protocol.
"""
from __future__ import annotations

import argparse
import ctypes
import json
import os
import sys
import time
from pathlib import Path


def peak_working_set_bytes() -> int | None:
    try:
        import psutil

        return int(psutil.Process().memory_info().peak_wset)
    except Exception:  # noqa: BLE001
        pass
    if os.name == "nt":
        class ProcessMemoryCounters(ctypes.Structure):
            _fields_ = [
                ("cb", ctypes.c_ulong),
                ("PageFaultCount", ctypes.c_ulong),
                ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t),
                ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t),
            ]

        counters = ProcessMemoryCounters()
        counters.cb = ctypes.sizeof(counters)
        process = ctypes.windll.kernel32.GetCurrentProcess()
        if ctypes.windll.psapi.GetProcessMemoryInfo(process, ctypes.byref(counters), counters.cb):
            return int(counters.PeakWorkingSetSize)
        return None
    try:
        import resource

        return int(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss) * 1024
    except Exception:  # noqa: BLE001
        return None


def counts_from_samples(samples, qubits: int) -> dict[str, int]:
    counts: dict[str, int] = {}
    for row in samples:
        bits = "".join("1" if bit else "0" for bit in row)
        counts[bits] = counts.get(bits, 0) + 1
    return counts


class AerEngine:
    def __init__(self):
        from qiskit import qasm3, transpile
        from qiskit_aer import AerSimulator

        self.qasm3 = qasm3
        self.transpile = transpile
        self.sim = AerSimulator(
            method="statevector",
            precision="double",
            max_parallel_threads=1,
            max_parallel_experiments=1,
        )
        import qiskit
        import qiskit_aer

        self.versions = {"qiskit": qiskit.__version__, "qiskit_aer": qiskit_aer.__version__}

    def prepare(self, request: dict) -> dict:
        started = time.perf_counter()
        circuit = self.qasm3.loads(request["qasm"])
        transpiled = self.transpile(circuit, self.sim, optimization_level=0)
        return {
            "circuit": transpiled,
            "qubits": circuit.num_qubits,
            "prepare_seconds": time.perf_counter() - started,
        }

    def run(self, prepared: dict, request: dict) -> dict:
        shots = int(request.get("shots", 1024))
        seed = int(request.get("seed", 42)) & 0xFFFF_FFFF
        if request.get("mode", "counts") == "statevector":
            from qiskit.quantum_info import Statevector

            state = Statevector.from_instruction(prepared["circuit"])
            amplitudes = [[float(value.real), float(value.imag)] for value in state]
            return {"amplitudes": amplitudes, "counts": None, "counts_total": None}
        result = self.sim.run(
            prepared["circuit"], shots=shots, seed_simulator=seed
        ).result()
        counts = result.get_counts()
        counts = {str(key).replace(" ", ""): int(value) for key, value in counts.items()}
        return {"amplitudes": None, "counts": counts, "counts_total": sum(counts.values())}


class StimEngine:
    def __init__(self):
        import stim

        self.stim = stim
        self.versions = {"stim": stim.__version__}

    def prepare(self, request: dict) -> dict:
        started = time.perf_counter()
        if "stim_qasm" not in request:
            raise ValueError("Stim workload is unsupported: no Clifford stim program supplied")
        circuit = self.stim.Circuit(request["stim_qasm"])
        sampler = circuit.compile_sampler()
        return {
            "sampler": sampler,
            "qubits": circuit.num_qubits,
            "prepare_seconds": time.perf_counter() - started,
        }

    def run(self, prepared: dict, request: dict) -> dict:
        if request.get("mode", "counts") == "statevector":
            raise ValueError("Stim state-vector materialization is unsupported here")
        shots = int(request.get("shots", 1024))
        samples = prepared["sampler"].sample(shots)
        counts = counts_from_samples(samples, prepared["qubits"])
        return {"amplitudes": None, "counts": counts, "counts_total": sum(counts.values())}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--engine", choices=["aer", "stim"], required=True)
    parser.add_argument("--cold", action="store_true")
    args = parser.parse_args()
    started = time.perf_counter()
    engine = AerEngine() if args.engine == "aer" else StimEngine()
    startup_seconds = time.perf_counter() - started
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError as error:
            print(json.dumps({"ok": False, "error": f"invalid request: {error}"}), flush=True)
            continue
        request_id = request.get("id", "job")
        try:
            prepared = engine.prepare(request)
            warmups = int(request.get("warmups", 1))
            reps = int(request.get("reps", 5))
            for _ in range(warmups):
                engine.run(prepared, request)
            timings = []
            last = None
            for _ in range(reps):
                began = time.perf_counter()
                last = engine.run(prepared, request)
                timings.append(time.perf_counter() - began)
            print(json.dumps({
                "id": request_id,
                "ok": True,
                "engine": args.engine,
                "versions": engine.versions,
                "startup_seconds": startup_seconds,
                "prepare_seconds": prepared["prepare_seconds"],
                "timings_seconds": timings,
                "counts": (last or {}).get("counts"),
                "counts_total": (last or {}).get("counts_total"),
                "amplitudes": (last or {}).get("amplitudes"),
                "peak_working_set_bytes": peak_working_set_bytes(),
            }), flush=True)
        except Exception as error:  # noqa: BLE001
            print(json.dumps({
                "id": request_id,
                "ok": False,
                "engine": args.engine,
                "error": f"{type(error).__name__}: {error}",
                "unsupported": True,
            }), flush=True)
        if args.cold:
            return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
