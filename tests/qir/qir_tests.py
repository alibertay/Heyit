#!/usr/bin/env python3
"""F04 acceptance: real PyQIR-generated .ll/.bc ingestion and rejection rules."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from pyqir import BasicQisBuilder, SimpleModule, const, Type

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def write_fixture(name: str, builder, temp: Path) -> tuple[Path, Path]:
    module = SimpleModule(name, builder["qubits"], builder["results"])
    qis = BasicQisBuilder(module.builder)
    builder["build"](module, qis)
    ll = temp / f"{name}.ll"
    bc = temp / f"{name}.bc"
    ll.write_text(module.ir(), encoding="utf-8")
    bc.write_bytes(module.bitcode())
    return ll, bc


def run(args: list[str], env=None):
    environment = os.environ.copy()
    if env:
        environment.update(env)
    return subprocess.run(
        [str(CLI), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
        env=environment,
    )


def counts_for(qasm_path: Path | None, qir_path: Path | None, shots: int, seed: int) -> dict:
    args = ["--json", "--no-store", "run"]
    if qir_path is not None:
        args += [str(qir_path), "--qir"]
    else:
        args += [str(qasm_path)]
    args += ["--shots", str(shots), "--seed", str(seed)]
    completed = run(args)
    if completed.returncode != 0:
        raise AssertionError(f"run failed: {completed.stderr[-1000:]}")
    document = json.loads(completed.stdout)
    return document["data"]["outcome"]["result"]["counts"]["counts"]


def main() -> int:
    if not CLI.exists():
        raise SystemExit("build qrt first")
    failures = []
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-qir-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        fixtures = {
            "bell": {
                "qubits": 2, "results": 2,
                "build": lambda m, q: (q.h(m.qubits[0]), q.cx(m.qubits[0], m.qubits[1]), q.mz(m.qubits[0], m.results[0]), q.mz(m.qubits[1], m.results[1])),
                "qasm": 'OPENQASM 3.0;\nqubit[2] q; bit[2] c; h q[0]; cx q[0], q[1]; c[0] = measure q[0]; c[1] = measure q[1];\n',
                "allowed": {"00", "11"},
            },
            "ghz3": {
                "qubits": 3, "results": 3,
                "build": lambda m, q: (q.h(m.qubits[0]), q.cx(m.qubits[0], m.qubits[1]), q.cx(m.qubits[1], m.qubits[2]), q.mz(m.qubits[0], m.results[0]), q.mz(m.qubits[1], m.results[1]), q.mz(m.qubits[2], m.results[2])),
                "qasm": 'OPENQASM 3.0;\nqubit[3] q; bit[3] c; h q[0]; cx q[0], q[1]; cx q[1], q[2]; c[0] = measure q[0]; c[1] = measure q[1]; c[2] = measure q[2];\n',
                "allowed": {"000", "111"},
            },
            "rotation": {
                "qubits": 1, "results": 1,
                "build": lambda m, q: (q.rx(const(Type.double(m.context), 0.5), m.qubits[0]), q.mz(m.qubits[0], m.results[0])),
                "qasm": "OPENQASM 3.0;\nqubit[1] q; bit[1] c; rx(0.5) q[0]; c[0] = measure q[0];\n",
                "allowed": {"0", "1"},
            },
        }
        for name, spec in fixtures.items():
            ll, bc = write_fixture(name, spec, temp)
            qasm_path = temp / f"{name}.qasm"
            qasm_path.write_text(spec["qasm"], encoding="utf-8")
            for qir_path in (ll, bc):
                analyzed = run(["--json", "analyze", str(qir_path), "--qir"])
                if analyzed.returncode != 0:
                    failures.append({"id": f"{name}-{qir_path.suffix}-analyze", "error": analyzed.stderr[-800:]})
                    continue
                qir_counts = counts_for(None, qir_path, 512, 42)
                direct_counts = counts_for(qasm_path, None, 512, 42)
                if qir_counts != direct_counts:
                    failures.append({"id": f"{name}-{qir_path.suffix}-counts", "qir": qir_counts, "qasm": direct_counts})
                if not set(qir_counts) <= spec["allowed"]:
                    failures.append({"id": f"{name}-{qir_path.suffix}-support", "counts": qir_counts})
        checks.append("pyqir-ll-bc-parity")
        # Unsupported CCX intrinsic (valid LLVM module text, rejected by policy).
        ccx_path = temp / "ccx.ll"
        ir = (temp / "bell.ll").read_text(encoding="utf-8")
        ir = ir.replace(
            "  call void @__quantum__qis__h__body(ptr null)",
            "  call void @__quantum__qis__ccx__body(ptr null, ptr inttoptr (i64 1 to ptr), ptr null)",
        )
        ir += "\ndeclare void @__quantum__qis__ccx__body(ptr, ptr, ptr)\n"
        ccx_path.write_text(ir, encoding="utf-8")
        rejected = run(["--json", "analyze", str(ccx_path), "--qir"])
        if rejected.returncode == 0 or "unsupported" not in rejected.stdout.lower():
            failures.append({"id": "unsupported-ccx", "stdout": rejected.stdout[-800:]})
        checks.append("unsupported-intrinsic-rejected")
        # Malformed LLVM.
        bad = temp / "bad.ll"
        bad.write_text("this is not llvm ir\n", encoding="utf-8")
        rejected = run(["--json", "analyze", str(bad), "--qir"])
        if rejected.returncode == 0:
            failures.append({"id": "malformed-llvm-not-rejected"})
        checks.append("malformed-rejected")
        # Branch/control flow injection into a valid fixture.
        branch = temp / "branch.ll"
        ir = (temp / "bell.ll").read_text(encoding="utf-8")
        ir = ir.replace("  ret void\n}", "  br label %other\n}\ndefine void @other() {\n  ret void\n}")
        branch.write_text(ir, encoding="utf-8")
        rejected = run(["--json", "analyze", str(branch), "--qir"])
        if rejected.returncode == 0:
            failures.append({"id": "branch-not-rejected"})
        checks.append("control-flow-rejected")
        # Dynamic allocation intrinsic.
        dynamic = temp / "dynamic.ll"
        ir = (temp / "bell.ll").read_text(encoding="utf-8")
        ir = ir.replace("  ret void\n}", "  call void @__quantum__rt__qubit_allocate_array(i64 1)\n  ret void\n}")
        dynamic.write_text(ir, encoding="utf-8")
        rejected = run(["--json", "analyze", str(dynamic), "--qir"])
        if rejected.returncode == 0:
            failures.append({"id": "dynamic-allocation-not-rejected"})
        checks.append("dynamic-allocation-rejected")
    report = {
        "schema": "qrt-qir-tests/1",
        "ok": not failures,
        "checks": checks,
        "pyqir_version": __import__("importlib.metadata").metadata.version("pyqir"),
        "failures": failures,
    }
    out = ROOT / "artifacts" / "reports" / "qir_tests.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if not failures else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback
        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
