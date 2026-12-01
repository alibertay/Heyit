#!/usr/bin/env python3
"""Optional CUDA-Q local-target benchmark for the HR27 final protocol.

Runs real qpp-cpu and nvidia fp64 targets through the public CLI when the
documented WSL2/Linux bridge is configured. When it is absent the artifact is
explicitly SKIPPED_ENV; no CUDA-Q measurement is claimed.
"""
from __future__ import annotations

import hashlib
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr27_cudaq.json"
BINARY = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
if not BINARY.exists():
    BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
GHZ6 = """OPENQASM 3.0;
include "stdgates.inc";
qubit[6] q;
bit[6] c;
h q[0];
cx q[0], q[1];
cx q[1], q[2];
cx q[2], q[3];
cx q[3], q[4];
cx q[4], q[5];
c = measure q;
"""


def configured() -> bool:
    if os.name == "nt":
        return bool(os.environ.get("QRT_CUDAQ_WSL_DISTRO", "").strip()) and os.environ.get(
            "QRT_CUDAQ_WSL_PYTHON", ""
        ).strip().startswith("/")
    return True


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(args, timeout=600):
    started = time.perf_counter()
    completed = subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=os.environ.copy(),
    )
    elapsed = time.perf_counter() - started
    try:
        document = json.loads(completed.stdout)
    except ValueError as error:
        raise AssertionError(
            f"invalid JSON for {' '.join(args)}: {error}\nstdout={completed.stdout[-1000:]}\nstderr={completed.stderr[-1000:]}"
        ) from error
    assert completed.returncode == 0 and document.get("ok") is True, (
        f"{' '.join(args)} failed: {document}\nstderr={completed.stderr[-1000:]}"
    )
    return document["data"], elapsed


def summarize(values):
    ordered = sorted(values)
    return {
        "count": len(ordered),
        "p50_seconds": round(statistics.median(ordered), 4),
        "p95_seconds": round(ordered[max(0, int(0.95 * len(ordered)) - 1)], 4),
        "min_seconds": round(ordered[0], 4),
        "max_seconds": round(ordered[-1], 4),
    }


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    REPORTS.mkdir(parents=True, exist_ok=True)
    if not configured():
        evidence = {
            "schema": "qrt-hr27-cudaq/1",
            "status": "SKIPPED_ENV",
            "reason": "CUDA-Q bridge is not configured; optional external-engine measurement was not claimed.",
            "limitations": [
                "CUDA-Q is an optional local extension. The Windows Python 3.13 environment has no wheel; configure an isolated WSL2/Linux Python 3.11-3.12 venv to measure it."
            ],
            "network_used": False,
            "credentials_read": False,
            "live_provider_calls": False,
            "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        }
        EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
        print(json.dumps({"ok": True, "status": "SKIPPED_ENV", "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
        return 0
    with tempfile.TemporaryDirectory(prefix="qrt-hr27-cudaq-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        circuit = Path(temp) / "ghz6.qasm"
        circuit.write_text(GHZ6, encoding="utf-8")
        native, native_elapsed = run(
            ["--json", "--no-store", "run", str(circuit), "--shots", "200", "--seed", "17", "--backend", "local-statevector"]
        )
        native_counts = native["outcome"]["result"]["counts"]["counts"]
        assert set(native_counts) <= {"000000", "111111"}, native_counts
        measurements = {}
        for target in ("qpp-cpu", "nvidia"):
            samples = []
            counts_ok = []
            for _ in range(3):
                data, elapsed = run(
                    [
                        "--json",
                        "--no-store",
                        "run",
                        str(circuit),
                        "--shots",
                        "200",
                        "--seed",
                        "17",
                        "--backend",
                        "local-cudaq",
                        "--backend-option",
                        f"cudaq_target={target}",
                    ]
                )
                result = data["outcome"]["result"]["counts"]
                assert result["shots"] == 200, result
                counts = result["counts"]
                assert set(counts) <= {"000000", "111111"}, counts
                samples.append(elapsed)
                counts_ok.append(counts)
            measurements[target] = {
                "timing": summarize(samples),
                "counts_support_matches_native": all(set(item) <= set(native_counts) for item in counts_ok),
                "counts": counts_ok[-1],
                "provenance": data["outcome"]["provenance"]["engine"],
                "fp64_target_notes": [
                    note for note in data["outcome"]["provenance"]["notes"] if "precision=fp64" in note
                ],
            }
            assert measurements[target]["counts_support_matches_native"]
            assert measurements[target]["fp64_target_notes"], measurements[target]
    evidence = {
        "schema": "qrt-hr27-cudaq/1",
        "status": "PASS",
        "bridge": "wsl2" if os.name == "nt" else "linux",
        "source": {"binary": str(BINARY.relative_to(ROOT)), "binary_sha256": sha256(BINARY)},
        "workload": {"circuit": "ghz6", "shots": 200, "seed": 17, "repetitions": 3},
        "native": {"timing_seconds": round(native_elapsed, 4), "counts": native_counts},
        "targets": measurements,
        "network_used": False,
        "credentials_read": False,
        "live_provider_calls": False,
        "hardware_qpu": False,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    text = json.dumps(evidence, indent=2).replace(str(ROOT), "<repo>").replace(str(Path.home()), "<home>")
    EVIDENCE.write_text(text, encoding="utf-8")
    print(json.dumps({"ok": True, "status": "PASS", "targets": list(measurements), "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
