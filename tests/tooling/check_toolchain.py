#!/usr/bin/env python3
"""Verify optional SDK/toolchain imports and real public API boundaries offline."""
from __future__ import annotations

import importlib.metadata as md
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent


def version(name: str) -> str:
    try:
        return md.version(name)
    except Exception:  # noqa: BLE001
        return "unknown"


def main() -> int:
    report = {
        "ok": False,
        "python": sys.version.split()[0],
        "packages": {},
        "imports": {},
        "api_boundaries": {},
        "gpu": {},
    }
    failures = []
    packages = [
        "qiskit", "qiskit-aer", "qiskit-ibm-runtime", "amazon-braket-sdk",
        "amazon-braket-default-simulator", "stim", "pyqir", "numpy", "scipy", "cupy-cuda13x",
    ]
    for name in packages:
        report["packages"][name] = version(name)

    def check(module: str, attrs: list[str]):
        try:
            mod = __import__(module, fromlist=["*"])
            report["imports"][module] = True
            for attr in attrs:
                if not hasattr(mod, attr):
                    failures.append(f"{module}.{attr} missing")
            report["api_boundaries"][module] = {a: hasattr(mod, a) for a in attrs}
        except Exception as error:  # noqa: BLE001
            report["imports"][module] = False
            failures.append(f"{module}: {type(error).__name__}: {error}")

    check("qiskit", ["QuantumCircuit", "qasm3", "transpile"])
    check("qiskit.transpiler", ["Target"])
    check("qiskit.quantum_info", ["Statevector", "SparsePauliOp", "DensityMatrix"])
    check("qiskit_aer", ["AerSimulator", "AerError"])
    check("qiskit_ibm_runtime", ["QiskitRuntimeService", "SamplerV2", "EstimatorV2", "RuntimeJobV2"])
    check("qiskit_ibm_runtime.options", ["SamplerOptions"])
    check("braket.circuits", ["Circuit", "Gate", "Observable"])
    check("braket.devices", ["LocalSimulator"])
    check("braket.aws", ["AwsDevice", "AwsQuantumTask", "AwsSession", "AwsQuantumTaskBatch"])
    check("braket.ir.openqasm", ["Program"])
    check("stim", ["Circuit", "TableauSimulator"])
    check("pyqir", ["Module", "IntType", "qubit", "result", "BasicQisBuilder", "qir_module", "is_entry_point"])
    check("pyqir.rt", ["initialize", "array_record_output", "result_record_output"])
    check("cupy", ["cuda"])
    try:
        from qiskit.qasm3 import loads, dumps  # noqa: F401
        report["api_boundaries"]["qiskit.qasm3.loads"] = True
        report["api_boundaries"]["qiskit.qasm3.dumps"] = True
    except Exception as error:  # noqa: BLE001
        failures.append(f"qiskit.qasm3: {error}")
    try:
        from qiskit_aer import AerSimulator
        methods = sorted(AerSimulator().available_methods())
        report["aer_methods"] = methods
        for required in ("statevector", "stabilizer", "matrix_product_state", "density_matrix"):
            if required not in methods:
                failures.append(f"Aer method missing: {required}")
    except Exception as error:  # noqa: BLE001
        failures.append(f"Aer methods: {error}")
    try:
        import cupy as cp
        count = int(cp.cuda.runtime.getDeviceCount())
        report["gpu"] = {
            "cuda_available": count > 0,
            "device_count": count,
            "device_name": cp.cuda.runtime.getDeviceProperties(0)["name"].decode() if count else None,
            "mem_info": cp.cuda.Device(0).mem_info if count else None,
            "cupy_version": cp.__version__,
        }
        if count < 1:
            failures.append("no CUDA GPU device")
    except Exception as error:  # noqa: BLE001
        report["gpu"] = {"cuda_available": False, "error": f"{type(error).__name__}: {error}"}
        failures.append(f"cupy/CUDA: {error}")
    report["ok"] = not failures
    report["failures"] = failures
    out = ROOT / "artifacts" / "reports" / "toolchain_v2.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    raise SystemExit(main())
