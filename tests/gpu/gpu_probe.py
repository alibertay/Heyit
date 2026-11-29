#!/usr/bin/env python3
"""GPU probe: actual CUDA device, CuPy version, and real GPU worker round-trip."""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if sys.platform.startswith("win") else "bin/python")
WORKER = ROOT / "python" / "qrt_gpu" / "gpu_worker.py"
QASM = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c[0] = measure q[0];
c[1] = measure q[1];
"""


def invoke(payload: dict) -> dict:
    completed = subprocess.run(
        [str(TOOLS), str(WORKER)],
        input=json.dumps(payload),
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
    )
    try:
        document = json.loads(completed.stdout)
    except Exception as error:  # noqa: BLE001
        raise AssertionError(f"worker output invalid: {error}: {completed.stderr[-1000:]}") from error
    if completed.returncode != 0 or not document.get("ok"):
        raise AssertionError(f"worker failed: {document} {completed.stderr[-1000:]}")
    return document


def main() -> int:
    if not TOOLS.exists() or not WORKER.exists():
        raise SystemExit("GPU tool worker missing")
    counts = invoke({"mode": "counts", "qasm": QASM, "shots": 512, "seed": 7})
    if sum(counts["counts"].values()) != 512 or not set(counts["counts"]) <= {"00", "11"}:
        raise AssertionError(f"GPU counts invalid: {counts}")
    state = invoke({"mode": "statevector", "qasm": QASM.replace("c[0] = measure q[0];\n", "").replace("c[1] = measure q[1];\n", ""), "shots": 1, "seed": 1})
    amplitudes = state["amplitudes"]
    if abs(abs(amplitudes[0][0]) - 0.7071067811865476) > 1e-9 or abs(abs(amplitudes[3][0]) - 0.7071067811865476) > 1e-9:
        raise AssertionError(f"GPU statevector invalid: {amplitudes}")
    report = {
        "ok": True,
        "device": counts["metadata"],
        "counts": counts["counts"],
        "statevector_check": True,
    }
    out = ROOT / "artifacts" / "reports" / "gpu_probe.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
