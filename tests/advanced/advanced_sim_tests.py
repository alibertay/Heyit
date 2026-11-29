#!/usr/bin/env python3
"""N06/N07 acceptance via the forced Qiskit Aer noise/MPS bridges."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
CLI = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
GHZ = """OPENQASM 3.0;
include "stdgates.inc";
qubit[3] q;
bit[3] c;
h q[0];
cx q[0], q[1];
cx q[1], q[2];
c = measure q;
"""
FLIP = """OPENQASM 3.0;
include "stdgates.inc";
qubit[1] q;
bit[1] c;
x q[0];
c[0] = measure q[0];
"""


def run(qasm: str, extra: list[str], temp: Path):
    path = temp / "circuit.qasm"
    path.write_text(qasm, encoding="utf-8")
    return subprocess.run(
        [str(CLI), "--json", "--no-store", "run", str(path), *extra],
        cwd=str(ROOT), capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=300,
    )


def ok_run(qasm, extra, temp, label):
    completed = run(qasm, extra, temp)
    if completed.returncode != 0:
        raise AssertionError(f"{label} failed: {completed.stderr[-1500:]}")
    return json.loads(completed.stdout)["data"]


def main() -> int:
    if not CLI.exists():
        raise SystemExit("build qrt first")
    failures = []
    checks = []
    with tempfile.TemporaryDirectory(prefix="qrt-advanced-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        ideal = ok_run(BELL, ["--shots", "1000", "--seed", "7"], temp, "ideal")
        ideal_counts = ideal["outcome"]["result"]["counts"]["counts"]
        if not set(ideal_counts) <= {"00", "11"}:
            failures.append({"id": "ideal-bell", "counts": ideal_counts})
        checks.append("ideal-baseline")

        noisy = ok_run(
            BELL,
            [
                "--shots", "2000", "--seed", "7", "--backend", "local-aer-noise",
                "--allow-approximation", "--backend-option", "noise_model=depolarizing",
                "--backend-option", "p=0.2",
            ],
            temp, "noisy",
        )
        provenance = noisy["outcome"]["provenance"]
        counts = noisy["outcome"]["result"]["counts"]["counts"]
        if provenance["selected_backend"] != "local-aer-noise" or provenance["mode"] != "noisy_simulation":
            failures.append({"id": "noise-provenance", "provenance": provenance})
        if sum(counts.values()) != 2000 or len(counts) <= 2:
            failures.append({"id": "noise-counts", "counts": counts})
        checks.append("depolarizing-noise")

        flipped = ok_run(
            FLIP,
            [
                "--shots", "1000", "--seed", "2", "--backend", "local-aer-noise",
                "--allow-approximation", "--backend-option", "noise_model=bit_flip",
                "--backend-option", "p=1.0",
            ],
            temp, "bitflip",
        )
        flip_counts = flipped["outcome"]["result"]["counts"]["counts"]
        if flip_counts != {"0": 1000}:
            failures.append({"id": "bit-flip-analytic", "counts": flip_counts})
        checks.append("bit-flip-analytic")

        mps = ok_run(
            GHZ,
            [
                "--shots", "1000", "--seed", "3", "--backend", "local-aer-mps",
                "--allow-approximation", "--backend-option", "max_bond_dimension=16",
            ],
            temp, "mps",
        )
        mps_provenance = mps["outcome"]["provenance"]
        mps_counts = mps["outcome"]["result"]["counts"]["counts"]
        if mps_provenance["mode"] != "approximate_simulation":
            failures.append({"id": "mps-provenance", "provenance": mps_provenance})
        if not set(mps_counts) <= {"000", "111"}:
            failures.append({"id": "mps-ghz", "counts": mps_counts})
        if not mps_provenance.get("approximation"):
            failures.append({"id": "mps-approximation-missing"})
        checks.append("mps-ghz")

        refused = run(
            BELL,
            ["--shots", "10", "--backend", "local-aer-noise", "--backend-option", "noise_model=depolarizing"],
            temp,
        )
        if refused.returncode == 0:
            failures.append({"id": "noise-opt-in-not-enforced"})
        checks.append("explicit-opt-in")

        auto = ok_run(
            BELL,
            ["--shots", "100", "--seed", "5", "--backend", "auto", "--allow-approximation"],
            temp, "auto",
        )
        if auto["plan"]["backend"] in {"local-aer-noise", "local-aer-mps"}:
            failures.append({"id": "advanced-auto-selected", "plan": auto["plan"]["backend"]})
        checks.append("auto-does-not-select-advanced")

        invalid = run(
            BELL,
            [
                "--shots", "10", "--backend", "local-aer-noise", "--allow-approximation",
                "--backend-option", "noise_model=teleport",
            ],
            temp,
        )
        if invalid.returncode == 0:
            failures.append({"id": "invalid-noise-model-accepted"})
        checks.append("invalid-noise-model-rejected")

    report = {
        "schema": "qrt-advanced-tests/1",
        "ok": not failures,
        "checks": checks,
        "failures": failures,
    }
    out = ROOT / "artifacts" / "reports" / "advanced_sim.json"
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
