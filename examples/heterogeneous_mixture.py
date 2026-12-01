#!/usr/bin/env python3
"""Heterogeneous Bell mixture demonstration and refusal contract.

Runs two actual local engines (ideal native statevector and explicit Aer
depolarizing simulation), reports each stratum separately, and only then forms a
declared fixed-weight mixture. It deliberately does not present the mixture as
ideal truth and refuses fidelity/total-error claims from Bell counts alone.
"""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNTIME = ROOT / "target" / "debug" / ("qrt.exe" if sys.platform == "win32" else "qrt")
if not RUNTIME.exists():
    RUNTIME = ROOT / "target" / "release" / ("qrt.exe" if sys.platform == "win32" else "qrt")
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""


def run_counts(backend: str, extra: list[str], shots: int, seed: int) -> dict:
    with tempfile.TemporaryDirectory(prefix="qrt-mixture-") as temp:
        path = Path(temp) / "bell.qasm"
        path.write_text(BELL, encoding="utf-8")
        completed = subprocess.run(
            [
                str(RUNTIME),
                "--json",
                "--no-store",
                "run",
                str(path),
                "--shots",
                str(shots),
                "--seed",
                str(seed),
                "--backend",
                backend,
                *extra,
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
    if completed.returncode != 0:
        raise SystemExit(f"{backend} failed: {completed.stderr[-1000:]}")
    document = json.loads(completed.stdout)
    provenance = document["data"]["outcome"]["provenance"]
    counts = document["data"]["outcome"]["result"]["counts"]["counts"]
    return {"backend": backend, "counts": counts, "provenance": provenance}


def main() -> None:
    if not RUNTIME.exists():
        raise SystemExit("build the qrt CLI first: cargo build -p qrt-cli")
    ideal = run_counts("local-statevector", [], 2000, 42)
    noisy = run_counts(
        "local-aer-noise",
        ["--allow-approximation", "--backend-option", "noise_model=depolarizing", "--backend-option", "p=0.1"],
        2000,
        43,
    )
    weights = {"ideal": 0.5, "noisy": 0.5}
    total = sum(sum(stratum["counts"].values()) for stratum in (ideal, noisy))
    mixture = {}
    for label, stratum in (("ideal", ideal), ("noisy", noisy)):
        for bits, count in stratum["counts"].items():
            mixture[bits] = mixture.get(bits, 0.0) + weights[label] * count / sum(stratum["counts"].values())
    invalid = mixture.get("01", 0.0) + mixture.get("10", 0.0)
    print("strata are kept separate:")
    for label, stratum in (("ideal", ideal), ("noisy", noisy)):
        print(f"  {label:6s} backend={stratum['backend']} provenance_noise={stratum['provenance']['mode']} counts={stratum['counts']}")
    print("declared fixed-weight mixture (not an ideal distribution):")
    print(f"  weights={weights} total_samples={total} invalid_outcome_probability={invalid:.6f}")
    print("  P_mix(01)+P_mix(10) = %.6f" % invalid)
    if invalid <= 0.0:
        raise SystemExit("mixture did not expose any noisy stratum; check the noise model")
    print(
        "refusal: this mixture is not ideal truth, no fidelity or total-error bound is "
        "derived from Bell counts, and the two noise strata are not pooled as if they "
        "shared one target distribution."
    )
    print("heterogeneous mixture example completed with explicit strata and refusal.")


if __name__ == "__main__":
    main()
