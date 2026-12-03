#!/usr/bin/env python3
"""HR16-HR18 acceptance evidence: policy schema, Smart Router parity, engines.

Runs the actual debug CLI and HTTP service, the pinned Aer bridge, the optional
Qiskit conversion in the pinned tools environment and records the CUDA-Q
environment blocker. Writes sanitized JSON under artifacts/reports/.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
TOOLS = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
REPORTS = ROOT / "artifacts" / "reports"
TMP_ROOT = ROOT / "artifacts" / "tmp"
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
BELL_UNITARY = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
h q[0];
cx q[0], q[1];
"""


def sanitize(value):
    text = json.dumps(value, sort_keys=True)
    for absolute, replacement in (
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
    ):
        text = text.replace(absolute, replacement)
    return json.loads(text)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(argv, *, env=None, timeout=300, cwd=ROOT):
    environment = dict(os.environ)
    environment.update(env or {})
    return subprocess.run(
        argv,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=environment,
    )


def cli_json(args, *, env=None, timeout=300):
    completed = run([str(BINARY), *args], env=env, timeout=timeout)
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError:
        return completed, None
    return completed, document


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def http(port: int, method: str, path: str, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read())


def wait_ready(port: int, process: subprocess.Popen, deadline: float = 30.0):
    end = time.time() + deadline
    while time.time() < end:
        if process.poll() is not None:
            raise AssertionError("server exited before becoming ready")
        try:
            status, _ = http(port, "GET", "/healthz")
            if status == 200:
                return
        except Exception:  # noqa: BLE001
            pass
        time.sleep(0.1)
    raise AssertionError("server did not become ready")


def plan_summary(document):
    plan = document["data"]["plan"]
    return {
        "backend": plan["backend"],
        "method": plan["method"],
        "objective": plan["objective"],
        "allocation": plan["allocation"],
        "scope": plan["scope"],
        "manual_selection": plan["manual_selection"],
        "normalized_weights": plan.get("normalized_weights"),
        "frontier": plan.get("frontier"),
        "baseline_backend": plan.get("baseline_backend"),
        "decision_trace": plan.get("decision_trace"),
        "alternatives": [
            {
                "backend": item["backend"],
                "eligible": item["eligible"],
                "scope": item.get("scope"),
                "frontier": item.get("frontier"),
                "dominated_by": item.get("dominated_by"),
                "quality_known": bool(
                    (item.get("quality") or {}).get("upper_abs_error") is not None
                ),
                "rejection_reason": item.get("rejection_reason"),
            }
            for item in plan["alternatives"]
        ],
    }


def policy_matrix(temp: Path):
    qasm = temp / "bell.qasm"
    qasm.write_text(BELL, encoding="utf-8")
    checks = []
    plans = {}
    cases = [
        ("default", []),
        ("balanced", ["--objective", "balanced"]),
        ("max-performance", ["--objective", "max-performance"]),
        ("min-time-legacy", ["--objective", "min-time"]),
        ("min-cost", ["--objective", "min-cost"]),
        ("max-accuracy", ["--objective", "max-accuracy"]),
        (
            "custom",
            [
                "--objective",
                "custom",
                "--cost-weight",
                "1",
                "--time-weight",
                "2",
                "--quality-weight",
                "3",
                "--scope",
                "local-only",
            ],
        ),
        ("local-only", ["--scope", "local-only"]),
    ]
    for name, extra in cases:
        completed, document = cli_json(
            ["--json", "--no-store", "plan", str(qasm), "--shots", "100", "--seed", "5", *extra]
        )
        if completed.returncode != 0 or not document or not document.get("ok"):
            raise AssertionError(f"plan case {name} failed: {completed.stderr[-1000:]}")
        plans[name] = plan_summary(document)
        checks.append(f"plan-{name}")
    if plans["default"]["objective"] != "balanced":
        raise AssertionError("BALANCED is not the default objective")
    if plans["min-time-legacy"]["objective"] != "min_time":
        raise AssertionError("legacy min-time alias was not preserved")
    if plans["max-accuracy"]["backend"] not in {"local-statevector", "local-stabilizer"}:
        raise AssertionError(f"max-accuracy selected {plans['max-accuracy']['backend']}")
    # Bell is Clifford, so the exact stabilizer and exact statevector both have
    # zero declared error; deterministic tie-breaking may choose either.
    weights = plans["custom"]["normalized_weights"]
    if abs(weights["cost"] - 1 / 6) > 1e-9 or abs(weights["quality"] - 0.5) > 1e-9:
        raise AssertionError(f"custom weights not normalized: {weights}")
    for name in ("default", "balanced", "max-performance", "min-cost", "max-accuracy", "custom"):
        if not plans[name]["baseline_backend"]:
            raise AssertionError(f"{name} plan lacks a baseline comparison")
        if plans[name]["frontier"] is None:
            raise AssertionError(f"{name} plan lacks a frontier")
    for candidate in plans["max-performance"]["alternatives"]:
        if candidate["eligible"] and candidate["dominated_by"] is None and not candidate["frontier"]:
            raise AssertionError("eligible non-dominated candidate was omitted from frontier")
    repeat = plan_summary(
        cli_json(
            ["--json", "--no-store", "plan", str(qasm), "--shots", "100", "--seed", "5"]
        )[1]
    )
    if repeat != plans["default"]:
        raise AssertionError("default policy planning is not deterministic on a frozen request")
    checks.append("deterministic-default-plan")

    failures = [
        (["--objective", "custom"], "custom-without-weights"),
        (
            ["--objective", "custom", "--cost-weight", "0", "--time-weight", "0", "--quality-weight", "0"],
            "all-zero-weights",
        ),
        (["--objective", "custom", "--cost-weight", "NaN", "--time-weight", "1"], "nan-weight"),
        (["--allocation", "bogus-allocation"], "unknown-allocation"),
        (["--scope", "qpu-only", "--mode", "hardware"], "qpu-only-no-fallback"),
    ]
    for extra, name in failures:
        completed, document = cli_json(
            ["--json", "--no-store", "plan", str(qasm), "--shots", "10", *extra]
        )
        if completed.returncode == 0 or not document or document.get("ok"):
            raise AssertionError(f"invalid policy {name} was accepted")
        checks.append(f"reject-{name}")
    return plans, checks


def http_parity(temp: Path, cli_plans):
    store = temp / "jobs.sqlite"
    port = free_port()
    process = subprocess.Popen(
        [str(BINARY), "--store", str(store), "serve", "--listen", f"127.0.0.1:{port}"],
        cwd=str(ROOT),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    checks = []
    try:
        wait_ready(port, process)
        body = {
            "qasm": BELL,
            "shots": 100,
            "seed": 5,
            "objective": "custom",
            "cost_weight": 1,
            "time_weight": 2,
            "quality_weight": 3,
            "scope": "local_only",
        }
        status, document = http(port, "POST", "/v1/plan", body)
        if status != 200 or not document.get("ok"):
            raise AssertionError(f"HTTP plan failed: {status} {document}")
        plan = document["data"]["plan"]
        if plan["objective"] != "custom" or plan["scope"] != "local_only":
            raise AssertionError(f"HTTP policy fields differ: {plan['objective']} {plan['scope']}")
        if not plan.get("decision_trace") or plan.get("frontier") is None:
            raise AssertionError("HTTP plan lacks decision trace/frontier")
        if plan["backend"] != cli_plans["custom"]["backend"]:
            raise AssertionError(
                f"CLI/HTTP backend mismatch: {cli_plans['custom']['backend']} vs {plan['backend']}"
            )
        for key in ("objective", "allocation", "scope", "baseline_backend"):
            if plan[key] != cli_plans["custom"][key]:
                raise AssertionError(f"CLI/HTTP {key} mismatch")
        checks.append("cli-http-policy-parity")

        status, submitted = http(
            port,
            "POST",
            "/v1/jobs",
            {"qasm": BELL, "shots": 100, "seed": 9, "objective": "max-accuracy"},
        )
        if status != 202 or not submitted.get("ok"):
            raise AssertionError(f"HTTP job submit failed: {status} {submitted}")
        job_id = submitted["data"]["job_id"]
        deadline = time.time() + 120
        record = None
        while time.time() < deadline:
            status, fetched = http(port, "GET", f"/v1/jobs/{job_id}")
            record = fetched.get("data")
            if record and record.get("state") in {
                "succeeded",
                "failed",
                "cancelled",
                "timed_out",
                "reconciled",
            }:
                break
            time.sleep(0.1)
        if not record or record["state"] != "succeeded":
            raise AssertionError(f"HTTP policy job did not succeed: {record}")
        checks.append("http-policy-execution")
        return checks, record["result"]["provenance"]["selected_backend"]
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def aer_engine_checks(temp: Path):
    qasm = temp / "bell.qasm"
    qasm.write_text(BELL, encoding="utf-8")
    unitary = temp / "bell_u.qasm"
    unitary.write_text(BELL_UNITARY, encoding="utf-8")
    checks = []
    completed, native_counts = cli_json(
        ["--json", "--no-store", "run", str(qasm), "--shots", "500", "--seed", "7", "--backend", "local-statevector"]
    )
    if completed.returncode != 0:
        raise AssertionError(f"native counts failed: {completed.stderr[-1000:]}")
    completed, aer_counts = cli_json(
        [
            "--json",
            "--no-store",
            "run",
            str(qasm),
            "--shots",
            "500",
            "--seed",
            "7",
            "--backend",
            "local-aer-statevector",
        ]
    )
    if completed.returncode != 0:
        raise AssertionError(f"Aer counts failed: {completed.stderr[-1000:]}")
    native = native_counts["data"]["outcome"]
    aer = aer_counts["data"]["outcome"]
    if aer["provenance"]["selected_backend"] != "local-aer-statevector":
        raise AssertionError("Aer counts used the wrong backend")
    if "qiskit-aer(statevector)" not in (aer["provenance"].get("engine") or ""):
        raise AssertionError("Aer provenance lacks the actual engine")
    if not set(aer["result"]["counts"]["counts"]) <= {"00", "11"}:
        raise AssertionError(f"Aer Bell counts invalid: {aer['result']}")
    checks.append("aer-counts-invocation")

    completed, native_sv = cli_json(
        ["--json", "--no-store", "run", str(unitary), "--statevector", "--backend", "local-statevector"]
    )
    completed_aer, aer_sv = cli_json(
        ["--json", "--no-store", "run", str(unitary), "--statevector", "--backend", "local-aer-statevector"]
    )
    if completed.returncode != 0 or completed_aer.returncode != 0:
        raise AssertionError("statevector parity invocation failed")
    native_amplitudes = native_sv["data"]["outcome"]["result"]["state_vector"]["amplitudes"]
    aer_amplitudes = aer_sv["data"]["outcome"]["result"]["state_vector"]["amplitudes"]
    if len(native_amplitudes) != len(aer_amplitudes):
        raise AssertionError("statevector lengths differ")
    max_error = max(
        abs(a - b)
        for left, right in zip(native_amplitudes, aer_amplitudes)
        for a, b in zip(left, right)
    )
    if max_error > 1e-9:
        raise AssertionError(f"Aer statevector parity error {max_error}")
    checks.append("aer-statevector-parity")

    completed, native_expectation = cli_json(
        [
            "--json",
            "--no-store",
            "estimate",
            str(unitary),
            "--observable",
            "ZZ",
            "--backend",
            "local-statevector",
        ]
    )
    completed_aer, aer_expectation = cli_json(
        [
            "--json",
            "--no-store",
            "estimate",
            str(unitary),
            "--observable",
            "ZZ",
            "--backend",
            "local-aer-statevector",
        ]
    )
    if completed.returncode != 0 or completed_aer.returncode != 0:
        raise AssertionError("expectation parity invocation failed")
    native_value = native_expectation["data"]["outcome"]["result"]["expectation"]["value"]
    aer_value = aer_expectation["data"]["outcome"]["result"]["expectation"]["value"]
    expectation_error = abs(native_value - aer_value)
    if expectation_error > 1e-9:
        raise AssertionError(f"Aer expectation parity error {expectation_error}")
    checks.append("aer-expectation-parity")

    completed, document = cli_json(
        [
            "--json",
            "--no-store",
            "run",
            str(qasm),
            "--shots",
            "100",
            "--backend",
            "local-aer-statevector",
            "--allow-approximation",
        ]
    )
    auto_plan = cli_json(
        ["--json", "--no-store", "plan", str(qasm), "--shots", "100", "--allow-approximation"]
    )[1]
    if auto_plan["data"]["plan"]["backend"].startswith("local-aer-"):
        raise AssertionError("auto planning silently selected an external engine")
    checks.append("external-engine-not-silent")
    fixed_expectation = cli_json(
        [
            "--json",
            "--no-store",
            "estimate",
            str(unitary),
            "--observable",
            "ZZ",
            "--shots",
            "100",
            "--backend",
            "local-aer-statevector",
        ]
    )
    if fixed_expectation[0].returncode == 0:
        raise AssertionError("Aer fixed-shot expectation should be typed unsupported")
    checks.append("aer-typed-unsupported")
    return {
        "checks": checks,
        "aer_metadata": aer["provenance"]["notes"],
        "statevector_max_abs_error": max_error,
        "expectation_abs_error": expectation_error,
        "native_counts": native["result"]["counts"]["counts"],
        "aer_counts": aer["result"]["counts"]["counts"],
    }


def qiskit_and_sdk_checks(temp: Path):
    if not TOOLS.exists():
        return {"status": "BLOCKED_ENV", "reason": "pinned .venv-tools interpreter missing"}
    package = temp / "sdkpkg"
    package.mkdir(parents=True, exist_ok=True)
    shutil.copytree(ROOT / "python" / "qrt", package / "qrt")
    completed = run(
        ["cargo", "build", "-p", "qrt-python", "--features", "python"], timeout=900
    )
    if completed.returncode != 0:
        raise AssertionError(f"qrt-python debug build failed: {completed.stderr[-1500:]}")
    dll = ROOT / "target" / "debug" / ("_qrt.dll" if os.name == "nt" else "lib_qrt.so")
    if not dll.exists():
        raise AssertionError("built Python extension not found")
    shutil.copy2(dll, package / "qrt" / ("_qrt.pyd" if os.name == "nt" else "_qrt.so"))
    script = temp / "sdk_check.py"
    script.write_text(
        """
import json, sys
sys.path.insert(0, sys.argv[1])
import qrt
from qiskit import QuantumCircuit
qc = QuantumCircuit(2, 2)
qc.h(0)
qc.cx(0, 1)
qc.measure([0, 1], [1, 0])
circuit = qrt.circuit_from_qiskit(qc)
assert circuit.measurements() == [(0, 1), (1, 0)]
unsupported_rejected = False
try:
    bad = QuantumCircuit(1, 1)
    bad.sx(0)
    bad.measure(0, 0)
    qrt.circuit_from_qiskit(bad)
except qrt.QrtError:
    unsupported_rejected = True
assert unsupported_rejected
policy = qrt.Policy(objective="custom", cost_weight=1, time_weight=2, quality_weight=3, scope="local_only")
sample = qrt.Runtime.local().sample(circuit, shots=100, seed=4, policy=policy)
plan = qrt.Runtime.local().plan(circuit, shots=100, seed=4, policy=policy)
print(json.dumps({
    "qubits": circuit.num_qubits,
    "clbits": circuit.num_clbits,
    "measurements": circuit.measurements(),
    "backend": sample.backend,
    "counts": dict(sample.counts),
    "plan_backend": plan["plan"]["backend"],
    "plan_objective": plan["plan"]["objective"],
    "plan_frontier": plan["plan"]["frontier"],
    "plan_trace_present": bool(plan["plan"]["decision_trace"]),
    "policy_objective": policy.objective,
    "policy_scope": policy.scope,
    "policy_weights": policy.custom_weights,
    "unsupported_qiskit_rejected": unsupported_rejected,
}))
""",
        encoding="utf-8",
    )
    completed = run(
        [str(TOOLS), str(script), str(package)],
        env={"PYTHONPATH": str(package)},
        timeout=300,
    )
    if completed.returncode != 0:
        raise AssertionError(f"Qiskit/SDK check failed: {completed.stderr[-1500:]}")
    document = json.loads(completed.stdout.strip().splitlines()[-1])
    if document["measurements"] != [[0, 1], [1, 0]]:
        raise AssertionError("Qiskit logical measurement order changed")
    if not set(document["counts"]) <= {"00", "11"}:
        raise AssertionError(f"Qiskit-ingested Bell counts invalid: {document['counts']}")
    if document["plan_objective"] != "custom" or document["policy_scope"] != "local_only":
        raise AssertionError("SDK policy fields are not preserved")
    return {"status": "PASS", "result": document, "checks": ["qiskit-ingestion", "sdk-policy-plan"]}


def cudaq_status():
    evidence_path = REPORTS / "hr18_cudaq.json"
    if evidence_path.exists():
        try:
            evidence = json.loads(evidence_path.read_text(encoding="utf-8"))
        except ValueError:
            evidence = {}
        source = evidence.get("source") or {}
        binary_hash = source.get("binary_sha256")
        if evidence.get("status") == "PASS" and binary_hash == sha256(BINARY):
            return {
                "status": "PASS",
                "cudaq_importable": True,
                "actual_execution": True,
                "bridge": evidence.get("bridge"),
                "checks": evidence.get("checks"),
                "metrics": evidence.get("metrics"),
                "evidence": "artifacts/reports/hr18_cudaq.json",
                "evidence_sha256": sha256(evidence_path),
                "documented_install": "isolated Linux/WSL2 Python 3.11/3.12 venv plus QRT_CUDAQ_WSL_DISTRO/QRT_CUDAQ_WSL_PYTHON (the pinned Windows Python 3.13 has no wheel)",
                "claim": evidence.get("claim"),
            }
    probe = run(
        [str(TOOLS), "-c", "import importlib.util; print(bool(importlib.util.find_spec('cudaq')))"],
        timeout=60,
    )
    available = probe.returncode == 0 and probe.stdout.strip() == "True"
    dry = run(
        [str(TOOLS), "-m", "pip", "install", "--dry-run", "--only-binary=:all:", "--no-deps", "cudaq==0.17.0"],
        timeout=180,
    )
    return {
        "status": "AVAILABLE_UNVERIFIED" if available else "BLOCKED_ENV",
        "cudaq_importable": available,
        "actual_execution": False,
        "pip_dry_run_exit_code": dry.returncode,
        "pip_dry_run_detail": sanitize(
            (dry.stdout + dry.stderr).strip().splitlines()[-3:]
        ),
        "python": sys.version.split()[0],
        "documented_install": "Install cudaq in an isolated Linux/WSL2 Python 3.11/3.12 venv; the pinned Windows Python 3.13 has no compatible wheel. Set QRT_CUDAQ_WSL_DISTRO and QRT_CUDAQ_WSL_PYTHON.",
        "claim": "No CUDA-Q local target execution is claimed when the bridge is not configured or its evidence is stale.",
    }


def gpu_status():
    probe = ROOT / "tests" / "gpu" / "gpu_probe.py"
    if not probe.exists():
        return {"status": "BLOCKED_ENV", "reason": "GPU probe missing"}
    completed = run([sys.executable, str(probe)], timeout=600)
    report = ROOT / "artifacts" / "reports" / "gpu_probe.json"
    if completed.returncode != 0 or not report.exists():
        return {
            "status": "BLOCKED_ENV",
            "detail": sanitize(completed.stderr[-1000:]),
        }
    return {"status": "PASS", "detail": sanitize(json.loads(report.read_text(encoding="utf-8")))}


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build target/debug/qrt first")
    REPORTS.mkdir(parents=True, exist_ok=True)
    TMP_ROOT.mkdir(parents=True, exist_ok=True)
    temp = Path(tempfile.mkdtemp(prefix="hr16-18-", dir=str(TMP_ROOT)))
    try:
        plans, policy_checks = policy_matrix(temp)
        http_checks, http_backend = http_parity(temp, plans)
        aer = aer_engine_checks(temp)
        sdk = qiskit_and_sdk_checks(temp)
        cudaq = cudaq_status()
        gpu = gpu_status()
        evidence = {
            "schema": "qrt-hr16-18-evidence/1",
            "ok": True,
            "source": {
                "binary": str(BINARY.relative_to(ROOT)),
                "binary_sha256": sha256(BINARY),
            },
            "hr16": {
                "checks": policy_checks,
                "plans": plans,
                "default_objective": plans["default"]["objective"],
                "legacy_alias": plans["min-time-legacy"]["objective"],
            },
            "hr17": {
                "checks": http_checks,
                "http_max_accuracy_backend": http_backend,
                "cli_http_same_backend": http_backend
                == plans["max-accuracy"]["backend"],
                "manual_and_scope_tests": "see planner::tests and policy checks",
                "gpu": gpu,
            },
            "hr18": {
                "aer": aer,
                "qiskit_sdk": sdk,
                "cudaq": cudaq,
                "stim": {
                    "status": "OPTIONAL_NOT_EXPOSED",
                    "reason": "No parity-certified Stim execution backend is registered; pinned Stim remains an oracle/benchmark dependency.",
                },
            },
            "live_calls_made": False,
            "network_used_for_provider": False,
        }
        sanitized = sanitize(evidence)
        outputs = {
            "hr16_18_router_engines.json": sanitized,
            "hr16_policy.json": {
                "schema": "qrt-hr16-policy/1",
                "ok": True,
                **sanitized["hr16"],
                "source": sanitized["source"],
                "live_calls_made": False,
            },
            "hr17_router.json": {
                "schema": "qrt-hr17-router/1",
                "ok": True,
                **sanitized["hr17"],
                "source": sanitized["source"],
                "live_calls_made": False,
            },
            "hr18_engines.json": {
                "schema": "qrt-hr18-engines/1",
                "ok": True,
                **sanitized["hr18"],
                "capability_matrix": {
                    "local-statevector": {"engine": "native", "status": "MEASURED_LOCAL"},
                    "local-stabilizer": {"engine": "native", "status": "MEASURED_LOCAL"},
                    "local-gpu-statevector": {
                        "engine": "cupy-cuda",
                        "status": sanitized["hr17"]["gpu"]["status"],
                    },
                    "local-aer-noise": {"engine": "qiskit-aer", "status": "MEASURED_LOCAL"},
                    "local-aer-mps": {"engine": "qiskit-aer", "status": "MEASURED_LOCAL"},
                    "local-aer-statevector": {"engine": "qiskit-aer", "status": "MEASURED_LOCAL"},
                    "provider-ibm-quantum": {
                        "engine": "qiskit-ibm-runtime",
                        "status": "OFFLINE_INTERCEPTED_ONLY",
                    },
                    "provider-aws-braket": {
                        "engine": "amazon-braket-sdk",
                        "status": "OFFLINE_INTERCEPTED_ONLY",
                    },
                    "local-cudaq": {
                        "engine": "cudaq",
                        "status": sanitized["hr18"]["cudaq"]["status"],
                    },
                    "local-stim-clifford": {"engine": "stim", "status": "OPTIONAL_NOT_EXPOSED"},
                },
                "source": sanitized["source"],
                "live_calls_made": False,
            },
        }
        for name, payload in outputs.items():
            (REPORTS / name).write_text(json.dumps(payload, indent=2), encoding="utf-8")
        manifest = {
            name: {
                "sha256": sha256(REPORTS / name),
                "bytes": (REPORTS / name).stat().st_size,
            }
            for name in outputs
        }
        (REPORTS / "hr16_18_manifest.json").write_text(
            json.dumps(
                {
                    "schema": "qrt-hr16-18-manifest/1",
                    "source_binary_sha256": sha256(BINARY),
                    "artifacts": manifest,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        print(
            json.dumps(
                {
                    "ok": True,
                    "reports": sorted(outputs) + ["hr16_18_manifest.json"],
                    "checks": {
                        "hr16": len(policy_checks),
                        "hr17": len(http_checks),
                        "hr18": len(aer["checks"]) + len(sdk.get("checks", [])),
                    },
                },
                indent=2,
            )
        )
        return 0
    finally:
        shutil.rmtree(temp, ignore_errors=True)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001
        import traceback

        print(traceback.format_exc())
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}, indent=2))
        raise SystemExit(1)
