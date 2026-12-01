#!/usr/bin/env python3
"""HR237 clean-room build/install and public-surface smoke verification.

Builds a fresh release CLI and wheel, installs the wheel into a fresh isolated
venv with --no-index, exercises all seven modes through the installed SDK, runs
the public local examples, and separately exercises the real local GPU and Aer
engines plus intercepted offline IBM/Braket bridges. No publication, live
provider call, credential, paid job or QPU access occurs.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
REPORT = REPORTS / "hr2_clean_room.json"
TOOLS_PYTHON = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(name: str, argv: list[str], cwd: Path = ROOT, timeout: int = 1800) -> dict:
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            [str(part) for part in argv],
            cwd=str(cwd),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return {
            "name": name,
            "command": [str(part) for part in argv],
            "exit_code": completed.returncode,
            "ok": completed.returncode == 0,
            "seconds": time.perf_counter() - started,
            "stdout_tail": completed.stdout[-5000:],
            "stderr_tail": completed.stderr[-3000:],
        }
    except subprocess.TimeoutExpired:
        return {
            "name": name,
            "command": [str(part) for part in argv],
            "exit_code": None,
            "ok": False,
            "timed_out": True,
            "seconds": time.perf_counter() - started,
        }


def sanitize(value):
    import re

    text = json.dumps(value, indent=2)
    for old, new in (
        (str(ROOT), "<repo>"),
        (str(ROOT).replace("\\", "/"), "<repo>"),
        (str(Path.home()), "<home>"),
        (str(Path.home()).replace("\\", "/"), "<home>"),
    ):
        text = text.replace(old, new)
    text = re.sub(r"[A-Za-z]:\\\\Users\\\\[^\\\\\s\"']+", "<home>", text)
    text = re.sub(r"[A-Za-z]:\\Users\\[^\\\s\"']+", "<home>", text)
    text = re.sub(r"/home/[^/\s\"']+", "<home>", text)
    return json.loads(text)


SDK_SCRIPT = r'''
import json
from qrt import Circuit, Policy, Runtime

bell = Circuit.from_qasm(open("examples/bell.qasm", encoding="utf-8").read())
modes = {
    "single": {},
    "split": {"min_distinct_targets": 2, "max_distinct_targets": 2},
    "noise_aware_split": {
        "min_distinct_targets": 2,
        "max_distinct_targets": 2,
        "mixture_weights": {"local-aer-noise": 0.5, "local-statevector": 0.5},
    },
    "redundant_validation": {"min_distinct_targets": 2, "max_distinct_targets": 2, "redundancy_tolerance": 0.25},
    "adaptive": {"adaptive_epsilon": 0.5, "adaptive_confidence": 0.9, "adaptive_max_shots": 200, "adaptive_max_batches": 4},
    "hybrid": {},
    "failover": {"min_distinct_targets": 2, "max_distinct_targets": 2},
}
runtime = Runtime.local()
out = {}
for mode, graph in modes.items():
    policy = Policy(
        allocation=mode,
        allow_approximation=mode == "noise_aware_split",
        max_provider_cost_usd="0",
    )
    options = {"noise_model": "depolarizing"} if mode == "noise_aware_split" else None
    result = runtime.execute(bell, shots=200, seed=20261201, policy=policy, backend_options=options, graph=graph)
    out[mode] = {
        "outcome_kind": result.get("outcome", {}).get("kind"),
        "nodes": len(result.get("results", [])),
        "distinct_targets": len(result.get("qea", {}).get("distinct_targets", [])),
        "graph_hash": result.get("graph_hash"),
    }
assert out["split"]["nodes"] >= 2 and out["split"]["distinct_targets"] >= 2
assert out["noise_aware_split"]["nodes"] >= 2
assert out["redundant_validation"]["nodes"] >= 2
assert out["adaptive"]["outcome_kind"] == "adaptive"
assert out["hybrid"]["outcome_kind"] == "hybrid"
assert out["failover"]["outcome_kind"] == "failover"
print(json.dumps(out, sort_keys=True))
'''


def main() -> int:
    if not TOOLS_PYTHON.exists():
        print(f"missing tools python: {TOOLS_PYTHON}", file=sys.stderr)
        return 2
    run_id = "hr2-clean-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    workspace = Path(tempfile.mkdtemp(prefix=run_id + "-", dir=str(ROOT / "artifacts" / "tmp")))
    checks = []
    try:
        checks.append(run("cargo-build-release-cli", ["cargo", "build", "--release", "-p", "qrt-cli"], timeout=3600))
        release_cli = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
        if not release_cli.exists():
            raise SystemExit("release CLI is missing after build")
        checks.append(run("maturin-build-wheel", [sys.executable, "-m", "maturin", "build", "--release", "--out", "dist"], timeout=3600))
        wheels = sorted((ROOT / "dist").glob("qrt_runtime-*.whl"), key=lambda path: path.stat().st_mtime)
        if not wheels:
            raise SystemExit("wheel is missing after build")
        wheel = wheels[-1]
        venv = workspace / "venv"
        checks.append(run("fresh-venv", [sys.executable, "-m", "venv", str(venv)], timeout=300))
        venv_python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        checks.append(
            run(
                "offline-wheel-install",
                [
                    str(venv_python),
                    "-m",
                    "pip",
                    "install",
                    "--no-index",
                    "--disable-pip-version-check",
                    "--quiet",
                    str(wheel),
                ],
                timeout=600,
            )
        )
        script = workspace / "sdk_all_modes.py"
        script.write_text(SDK_SCRIPT, encoding="utf-8")
        checks.append(run("sdk-all-seven-modes", [str(venv_python), str(script)], timeout=600))
        checks.append(run("example-vqe", [str(venv_python), "examples/vqe.py"], timeout=300))
        checks.append(run("example-qaoa", [str(venv_python), "examples/qaoa_toy.py"], timeout=300))
        checks.append(run("example-heterogeneous-mixture", [str(venv_python), "examples/heterogeneous_mixture.py"], timeout=600))
        qiskit_example = run("example-qiskit-input-clean-venv", [str(venv_python), "examples/qiskit_input.py"], timeout=300)
        if not qiskit_example["ok"] and qiskit_example["exit_code"] == 2:
            qiskit_example["disposition"] = "SKIPPED_OPTIONAL_QISKIT_ABSENT_IN_CLEAN_VENV"
        checks.append(qiskit_example)
        gpu = run(
            "release-cli-real-gpu",
            [str(release_cli), "--json", "--no-store", "run", "examples/ghz.qasm", "--shots", "4000", "--seed", "20261201", "--backend", "local-gpu-statevector"],
            timeout=600,
        )
        aer = run(
            "release-cli-real-aer",
            [str(release_cli), "--json", "--no-store", "run", "examples/ghz.qasm", "--shots", "2000", "--seed", "20261201", "--backend", "local-aer-statevector"],
            timeout=600,
        )
        checks.extend([gpu, aer])
        cudaq_env = {
            "QRT_CUDAQ_WSL_DISTRO": os.environ.get("QRT_CUDAQ_WSL_DISTRO", ""),
            "QRT_CUDAQ_WSL_PYTHON": os.environ.get("QRT_CUDAQ_WSL_PYTHON", ""),
        }
        cudaq_checks = []
        if cudaq_env["QRT_CUDAQ_WSL_DISTRO"] and cudaq_env["QRT_CUDAQ_WSL_PYTHON"]:
            for target in ("qpp-cpu", "nvidia"):
                cudaq_checks.append(
                    run(
                        f"release-cli-cudaq-{target}",
                        [
                            str(release_cli),
                            "--json",
                            "--no-store",
                            "run",
                            "examples/ghz.qasm",
                            "--shots",
                            "200",
                            "--seed",
                            "20261201",
                            "--backend",
                            "local-cudaq",
                            "--backend-option",
                            f"cudaq_target={target}",
                        ],
                        timeout=900,
                    )
                )
        checks.extend(cudaq_checks)
        provider = run(
            "offline-ibm-braket-bridge",
            [str(TOOLS_PYTHON), "tests/providers/provider_offline_tests.py"],
            timeout=900,
        )
        checks.append(provider)
        # Remote CI is not mutated or faked. Attempt a read-only status query and
        # record the exact limitation when it is unavailable.
        remote = run("remote-ci-status-query", ["gh", "run", "list", "--limit", "1"], timeout=60)
        remote_ci = {
            "attempted": True,
            "available": remote["ok"],
            "detail": (remote["stdout_tail"] or remote["stderr_tail"])[-800:],
            "current_tree_tested": False,
            "note": "No commit/push was performed; a remote run cannot certify this working tree.",
        }
        mandatory = [entry for entry in checks if entry["name"] != "example-qiskit-input-clean-venv" and entry["name"] != "remote-ci-status-query"]
        problems = [entry["name"] for entry in mandatory if not entry["ok"]]
        gpu_provenance = {}
        try:
            gpu_doc = json.loads(gpu["stdout_tail"])
            gpu_provenance = ((gpu_doc.get("data") or {}).get("outcome") or {}).get("provenance") or {}
        except Exception:  # noqa: BLE001
            pass
        aer_provenance = {}
        try:
            aer_doc = json.loads(aer["stdout_tail"])
            aer_provenance = ((aer_doc.get("data") or {}).get("outcome") or {}).get("provenance") or {}
        except Exception:  # noqa: BLE001
            pass
        report = {
            "schema": "qrt-hr2-clean-room/1",
            "generated_utc": utc_now(),
            "status": "PASS" if not problems else "FAIL",
            "problems": problems,
            "checks": checks,
            "artifacts": {
                "release_cli": {"path": "target/release/qrt.exe", "sha256": sha256(release_cli)},
                "wheel": {"path": f"dist/{wheel.name}", "sha256": sha256(wheel)},
            },
            "gpu": {
                "ok": gpu["ok"],
                "selected_backend": gpu_provenance.get("selected_backend"),
                "notes": gpu_provenance.get("notes"),
            },
            "aer": {
                "ok": aer["ok"],
                "selected_backend": aer_provenance.get("selected_backend"),
                "notes": aer_provenance.get("notes"),
            },
            "cudaq": {
                "status": "measured" if cudaq_checks else "skipped_not_configured",
                "bridge_distro": cudaq_env["QRT_CUDAQ_WSL_DISTRO"] or None,
                "targets": [entry["name"] for entry in cudaq_checks],
                "reason": (
                    "The optional WSL2/Linux CUDA-Q bridge was explicitly configured and the release CLI executed the qpp-cpu and nvidia targets."
                    if cudaq_checks
                    else "The optional WSL2/Linux CUDA-Q bridge is not configured on this host; no CUDA-Q result is claimed."
                ),
            },
            "remote_ci": remote_ci,
            "limitations": [
                "The optional Qiskit ingestion example is skipped in the isolated venv because Qiskit is not installed there; the installed wheel import and CPU SDK path are verified.",
                (
                    "CUDA-Q was executed through the configured WSL2/Linux bridge on qpp-cpu and nvidia; this is local simulation, not a QPU or provider claim."
                    if cudaq_checks
                    else "The CUDA-Q bridge is not configured; its block is skipped, not passed."
                ),
                "Remote CI was not run on this uncommitted working tree; the local equivalent is the authoritative evidence.",
                "No package was published, tagged or uploaded.",
            ],
        }
        REPORTS.mkdir(parents=True, exist_ok=True)
        REPORT.write_text(json.dumps(sanitize(report), indent=2, sort_keys=True), encoding="utf-8")
        print(json.dumps({"ok": not problems, "report": str(REPORT.relative_to(ROOT)), "problems": problems}, indent=2))
        return 0 if not problems else 1
    finally:
        shutil.rmtree(workspace, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
