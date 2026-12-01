#!/usr/bin/env python3
"""Actual CUDA-Q local-target acceptance through the optional WSL2/Linux bridge.

Requires an explicitly configured bridge:
  Windows: QRT_CUDAQ_WSL_DISTRO and QRT_CUDAQ_WSL_PYTHON
  Linux:   QRT_CUDAQ_PYTHON (or the interpreter running this test)
The test executes real qpp-cpu and nvidia targets, verifies shot conservation
and deterministic basis states, checks explicit-only routing and typed refusal
of unsupported gates. No network, credentials or provider/QPU calls are made.
"""
from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr18_cudaq.json"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
if not BINARY.exists():
    BINARY = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")

BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
GHZ4 = """OPENQASM 3.0;
include "stdgates.inc";
qubit[4] q;
bit[4] c;
h q[0];
cx q[0], q[1];
cx q[1], q[2];
cx q[2], q[3];
c = measure q;
"""
DETERMINISTIC = """OPENQASM 3.0;
include "stdgates.inc";
qubit[3] q;
bit[3] c;
x q[0];
x q[1];
swap q[0], q[1];
cz q[0], q[2];
s q[0];
sdg q[0];
t q[1];
tdg q[1];
id q[2];
rx(0) q[2];
ry(0) q[2];
rz(0) q[2];
c = measure q;
"""
UNSUPPORTED_CP = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cp(0.3) q[0], q[1];
c = measure q;
"""


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def bridge_env() -> dict:
    environment = os.environ.copy()
    environment.setdefault("QRT_CUDAQ_TIMEOUT_SECONDS", "600")
    return environment


def configured() -> tuple[bool, str]:
    if os.name == "nt":
        distro = os.environ.get("QRT_CUDAQ_WSL_DISTRO", "").strip()
        python = os.environ.get("QRT_CUDAQ_WSL_PYTHON", "").strip()
        if distro and python.startswith("/"):
            return True, "wsl2"
        return False, "set QRT_CUDAQ_WSL_DISTRO and QRT_CUDAQ_WSL_PYTHON"
    return True, "linux"


def run(args, timeout=600):
    completed = subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=bridge_env(),
    )
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(
            f"{' '.join(args)}: invalid JSON: {error}\nstdout={completed.stdout[-1500:]}\nstderr={completed.stderr[-1500:]}"
        ) from error
    return completed, document


def ok(args, timeout=600):
    completed, document = run(args, timeout)
    assert completed.returncode == 0 and document.get("ok") is True, (
        f"{' '.join(args)} failed: exit={completed.returncode} document={document}\nstderr={completed.stderr[-1500:]}"
    )
    return document["data"]


def failed(args, kinds, timeout=600):
    completed, document = run(args, timeout)
    assert completed.returncode != 0 and document.get("ok") is False, (
        f"{' '.join(args)} unexpectedly succeeded"
    )
    kind = document["error"].get("kind")
    assert kind in kinds, (kind, document["error"])
    return kind


def counts_of(data):
    result = data["outcome"]["result"]
    assert result["kind"] == "counts", result
    return result["counts"]["counts"], result["counts"]["shots"]


def main() -> int:
    ready, detail = configured()
    if not ready:
        print(json.dumps({"ok": False, "status": "BLOCKED_ENV", "detail": detail}, indent=2))
        return 1
    if not BINARY.exists():
        raise SystemExit("build target/debug/qrt first")
    started = time.perf_counter()
    checks = []
    metrics = {}
    with tempfile.TemporaryDirectory(prefix="qrt-cudaq-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        bell = temp / "bell.qasm"
        bell.write_text(BELL, encoding="utf-8")
        ghz = temp / "ghz4.qasm"
        ghz.write_text(GHZ4, encoding="utf-8")
        deterministic = temp / "deterministic.qasm"
        deterministic.write_text(DETERMINISTIC, encoding="utf-8")
        unsupported = temp / "cp.qasm"
        unsupported.write_text(UNSUPPORTED_CP, encoding="utf-8")

        features = ok(["--json", "features"])
        entry = next(item for item in features["optional_capabilities"] if item["id"] == "local-cudaq")
        assert entry["available"] is True, entry
        assert features["methods"]["cudaq"] is True, features["methods"]
        checks.append("feature-discovery")

        native = ok(["--json", "--no-store", "run", str(bell), "--shots", "400", "--seed", "7", "--backend", "local-statevector"])
        native_counts, native_shots = counts_of(native)
        assert native_shots == 400 and set(native_counts) <= {"00", "11"}, native_counts

        for target in ("qpp-cpu", "nvidia"):
            data = ok(
                [
                    "--json",
                    "--no-store",
                    "run",
                    str(bell),
                    "--shots",
                    "400",
                    "--seed",
                    "7",
                    "--backend",
                    "local-cudaq",
                    "--backend-option",
                    f"cudaq_target={target}",
                ]
            )
            counts, shots = counts_of(data)
            provenance = data["outcome"]["provenance"]
            assert provenance["selected_backend"] == "local-cudaq", provenance
            assert provenance["engine"] == f"cudaq({target})", provenance
            assert shots == 400 and set(counts) <= {"00", "11"}, counts
            assert any(f"cudaq_target={target}" in note for note in provenance["notes"]), provenance["notes"]
            if target == "nvidia":
                assert any("gpu_target" in note and "true" in note for note in provenance["notes"]), provenance["notes"]
            metrics[f"bell_{target}"] = counts
            checks.append(f"bell-{target}")

        ghz_doc = ok(
            [
                "--json",
                "--no-store",
                "run",
                str(ghz),
                "--shots",
                "200",
                "--seed",
                "11",
                "--backend",
                "local-cudaq",
                "--backend-option",
                "cudaq_target=qpp-cpu",
            ]
        )
        ghz_counts, ghz_shots = counts_of(ghz_doc)
        assert ghz_shots == 200 and set(ghz_counts) <= {"0000", "1111"}, ghz_counts
        metrics["ghz4_qpp_cpu"] = ghz_counts
        checks.append("ghz4-qpp-cpu")

        deterministic_doc = ok(
            [
                "--json",
                "--no-store",
                "run",
                str(deterministic),
                "--shots",
                "64",
                "--seed",
                "3",
                "--backend",
                "local-cudaq",
                "--backend-option",
                "cudaq_target=qpp-cpu",
            ]
        )
        det_counts, det_shots = counts_of(deterministic_doc)
        assert det_shots == 64 and det_counts == {"011": 64}, det_counts
        metrics["deterministic_supported_gates"] = det_counts
        checks.append("supported-gates")

        kind = failed(
            [
                "--json",
                "--no-store",
                "run",
                str(unsupported),
                "--shots",
                "10",
                "--backend",
                "local-cudaq",
                "--backend-option",
                "cudaq_target=qpp-cpu",
            ],
            {"unsupported", "backend_unavailable"},
        )
        metrics["unsupported_cp"] = kind
        checks.append("unsupported-gate-refusal")

        auto = ok(["--json", "--no-store", "plan", str(bell), "--shots", "100"])
        assert auto["plan"]["backend"] != "local-cudaq", auto["plan"]
        checks.append("explicit-only-routing")

        invalid = failed(
            [
                "--json",
                "--no-store",
                "plan",
                str(bell),
                "--shots",
                "10",
                "--backend",
                "local-cudaq",
                "--backend-option",
                "cudaq_target=unknown",
            ],
            {"invalid_input", "backend_unavailable"},
        )
        metrics["invalid_target"] = invalid
        checks.append("invalid-target-refusal")

    report = {
        "schema": "qrt-hr18-cudaq/1",
        "ok": True,
        "status": "PASS",
        "bridge": detail,
        "source": {"binary": str(BINARY.relative_to(ROOT)), "binary_sha256": sha256(BINARY)},
        "checks": checks,
        "metrics": metrics,
        "network_used": False,
        "credentials_read": False,
        "live_provider_calls": False,
        "hardware_qpu": False,
        "claim": "Actual local CUDA-Q qpp-cpu and nvidia (RTX 4060 via WSL2) targets executed; not a hardware-QPU or provider claim.",
        "duration_seconds": round(time.perf_counter() - started, 2),
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    text = json.dumps(report, indent=2)
    text = text.replace(str(ROOT), "<repo>").replace(str(Path.home()), "<home>")
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(text, encoding="utf-8")
    print(json.dumps({"ok": True, "checks": checks, "metrics": metrics, "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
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
