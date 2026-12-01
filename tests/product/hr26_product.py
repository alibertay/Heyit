#!/usr/bin/env python3
"""HR26 product integration checks: CLI, HTTP, SDK-facing behavior.

Exercises the public product paths on one machine:
- discovery, pure plan, execute planned job, every policy objective, explicit
  split, durable lifecycle, QEA/explanation, manual override, LOCAL_ONLY/QPU_ONLY
- HTTP parity for the same semantic request
- actual local GPU execution and a second local engine (Aer statevector)
- provider common-flow tests are registered separately in the harness
- docs feature-matrix classification (no speculative commands)

No provider network call, credential, paid job or publication is performed.
"""
from __future__ import annotations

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
REPORTS = ROOT / "artifacts" / "reports"
EVIDENCE = REPORTS / "hr26_product.json"
BINARY_DIRS = [ROOT / "target" / "debug", ROOT / "target" / "release"]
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
GHZ4_UNITARY = """OPENQASM 3.0;
include "stdgates.inc";
qubit[4] q;
h q[0];
cx q[0], q[1];
cx q[1], q[2];
cx q[2], q[3];
"""
BELL_UNITARY = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
h q[0];
cx q[0], q[1];
"""
POLICY_OBJECTIVES = {
    "balanced": [],
    "min-cost": ["--objective", "min-cost"],
    "max-performance": ["--objective", "max-performance"],
    "max-accuracy": ["--objective", "max-accuracy"],
    "custom": [
        "--objective",
        "custom",
        "--cost-weight",
        "0.2",
        "--time-weight",
        "0.3",
        "--quality-weight",
        "0.5",
    ],
    "min-time": ["--objective", "min-time"],
}
MATRIX_STATUSES = {
    "implemented",
    "offline verified",
    "offline-verified",
    "live unverified",
    "live-unverified",
    "unsupported",
    "blocked environment",
    "blocked-environment",
    "verified local",
    "verified-local",
    "not exposed",
    "not-exposed",
}


def binary() -> Path:
    suffix = ".exe" if os.name == "nt" else ""
    for directory in BINARY_DIRS:
        candidate = directory / ("qrt" + suffix)
        if candidate.exists():
            return candidate
    raise SystemExit("build the qrt CLI first")


def run(args, timeout=180, env=None):
    environment = os.environ.copy()
    environment.setdefault("QRT_TOOLS_PYTHON", str(ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")))
    if env:
        environment.update(env)
    completed = subprocess.run(
        [str(binary()), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        env=environment,
    )
    return completed


def parse(completed, label):
    try:
        return json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(
            f"{label}: invalid JSON: {error}\nstdout={completed.stdout[-2000:]}\nstderr={completed.stderr[-2000:]}"
        ) from error


def ok(completed, label):
    document = parse(completed, label)
    assert completed.returncode == 0 and document.get("ok") is True, (
        f"{label}: exit={completed.returncode} document={document}\nstderr={completed.stderr[-2000:]}"
    )
    return document["data"]


def expect_error(completed, label, kinds):
    document = parse(completed, label)
    assert completed.returncode != 0 and document.get("ok") is False, f"{label}: expected typed error"
    kind = document["error"].get("kind")
    assert kind in kinds, f"{label}: kind {kind} not in {kinds}: {document['error']}"
    return document["error"]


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
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read())


def wait_ready(port: int, process: subprocess.Popen, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError(f"server exited early: {process.stderr.read()[-1500:]}")
        try:
            status, _ = http(port, "GET", "/healthz")
            if status == 200:
                return
        except Exception:  # noqa: BLE001
            pass
        time.sleep(0.1)
    raise AssertionError("server did not become ready")


def counts_support(document):
    result = document["outcome"]["result"]
    assert result["kind"] == "counts", result
    counts = result["counts"]["counts"]
    return counts, sum(counts.values())


def phase_aligned_l2(left, right):
    size = min(len(left), len(right))
    assert size > 0, "state vectors are empty"
    index = max(range(size), key=lambda i: left[i][0] ** 2 + left[i][1] ** 2)
    a_re, a_im = left[index]
    b_re, b_im = right[index]
    norm = (b_re * b_re + b_im * b_im) ** 0.5
    assert norm > 1e-15, "reference amplitude is zero"
    p_re = (a_re * b_re + a_im * b_im) / (norm * norm)
    p_im = (a_im * b_re - a_re * b_im) / (norm * norm)
    total = 0.0
    for offset in range(size):
        a = left[offset]
        b = right[offset]
        b_real = b[0] * p_re - b[1] * p_im
        b_imag = b[0] * p_im + b[1] * p_re
        total += (a[0] - b_real) ** 2 + (a[1] - b_imag) ** 2
    return total ** 0.5


def sanitize(value):
    text = json.dumps(value, indent=2)
    replacements = [
        (str(ROOT), "<repo>"),
        (str(ROOT.parent), "<workspace>"),
        (str(Path.home()), "<home>"),
        (str(ROOT / "artifacts" / "tmp"), "<tmp>"),
        ("C:\\\\Users\\\\", "<home>\\\\"),
        ("C:\\Users\\", "<home>\\"),
    ]
    for old, new in replacements:
        text = text.replace(old, new)
    return json.loads(text)


def qiskit_input_check(temp: Path):
    tools = ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    assert tools.exists(), "pinned .venv-tools interpreter is missing"
    probe = subprocess.run(
        [str(tools), "-c", "import pathlib,qrt; print(pathlib.Path(qrt.__file__).parent.parent)"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=120,
    )
    assert probe.returncode == 0, (
        "install the current wheel into .venv-tools before running the Qiskit journey",
        probe.stdout[-1000:],
        probe.stderr[-1000:],
    )
    package_root = probe.stdout.strip()
    environment = os.environ.copy()
    environment["PYTHONPATH"] = package_root
    completed = subprocess.run(
        [str(tools), str(ROOT / "examples" / "qiskit_input.py")],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
        env=environment,
    )
    assert completed.returncode == 0, (completed.stdout[-1000:], completed.stderr[-1500:])
    assert "qiskit-input backend=" in completed.stdout and "plan_hash=" in completed.stdout, completed.stdout
    return completed.stdout.strip().splitlines()[-2:]


def toy_examples_check():
    results = {}
    for name in ("vqe.py", "qaoa_toy.py"):
        completed = subprocess.run(
            [sys.executable, str(ROOT / "examples" / name)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=300,
        )
        assert completed.returncode == 0, (name, completed.stdout[-1000:], completed.stderr[-1500:])
        results[name] = completed.stdout.strip().splitlines()[-1][:180]
    return results


def validate_feature_matrix():
    path = ROOT / "docs" / "FEATURE_MATRIX.md"
    assert path.exists(), "docs/FEATURE_MATRIX.md is missing"
    required = {
        "local statevector",
        "stabilizer",
        "aer statevector",
        "gpu",
        "qiskit input",
        "split",
        "ibm",
        "braket",
        "cuda-q",
        "qpu-only",
        "qea",
    }
    text = path.read_text(encoding="utf-8").lower()
    rows = [line for line in text.splitlines() if line.strip().startswith("|")]
    statuses = set()
    for row in rows:
        cells = [cell.strip().lower() for cell in row.strip().strip("|").split("|")]
        if len(cells) >= 2:
            statuses.add(cells[1])
    missing = sorted(name for name in required if name not in text)
    assert not missing, f"feature matrix lacks: {missing}"
    assert statuses & MATRIX_STATUSES, f"feature matrix has no classified status cells: {statuses}"
    return {"path": "docs/FEATURE_MATRIX.md", "rows": len(rows), "statuses": sorted(statuses)}


def main() -> int:
    started = time.perf_counter()
    checks = []
    metrics = {}
    with tempfile.TemporaryDirectory(prefix="qrt-hr26-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        bell = temp / "bell.qasm"
        bell.write_text(BELL, encoding="utf-8")
        ghz4 = temp / "ghz4.qasm"
        ghz4.write_text(GHZ4, encoding="utf-8")
        ghz4_unitary = temp / "ghz4_unitary.qasm"
        ghz4_unitary.write_text(GHZ4_UNITARY, encoding="utf-8")
        store = temp / "jobs.sqlite"
        no_store = ["--no-store", "--json"]

        version = ok(run(no_store[:-1] + ["--json", "version"]), "version")
        assert version["runtime_version"] and version["ir_version"] == 1
        features = ok(run(no_store[:-1] + ["--json", "features"]), "features")
        assert features["schema"] == "qrt-features/1"
        assert features["external_execution"]["enabled_by_default"] is False
        assert features["policy"]["schema_version"] == 2
        for objective in ("balanced", "max-performance", "min-cost", "max-accuracy", "custom"):
            assert objective in features["policy"]["objectives"], (objective, features["policy"])
        for scope in ("local-only", "qpu-only"):
            assert scope in features["policy"]["scopes"], (scope, features["policy"])
        checks.append("feature-discovery")

        analyze = ok(run(no_store + ["analyze", str(bell)]), "analyze")
        assert analyze["analysis"]["qubits"] == 2
        checks.append("analyze")

        for name, extra in POLICY_OBJECTIVES.items():
            plan = ok(run(no_store + ["plan", str(bell), "--shots", "100", "--seed", "5", *extra]), f"plan-{name}")
            expected = name.replace("-", "_")
            assert plan["plan"]["objective"] == expected, (name, plan["plan"]["objective"])
            assert plan["explanation"] and plan["decision_trace"]
            assert plan["plan"]["backend"].startswith("local-")
            assert plan["plan"]["allocation"] == "single"
            assert plan["plan"]["scope"] in {"any", "local_only", "qpu_only"}
            metrics[f"plan_{name}_ms"] = None
        checks.append("all-policy-objectives")

        custom = ok(
            run(no_store + ["plan", str(bell), "--shots", "40", "--objective", "custom", "--cost-weight", "0.2", "--time-weight", "0.3", "--quality-weight", "0.5"]),
            "custom-normalization",
        )
        weights = custom["plan"]["normalized_weights"]
        assert abs(sum(weights.values()) - 1.0) < 1e-12, weights
        for invalid in (
            ["--objective", "custom", "--cost-weight", "0", "--time-weight", "0", "--quality-weight", "0"],
        ):
            expect_error(run(no_store + ["plan", str(bell), "--shots", "40", *invalid]), "invalid-custom", {"invalid_input"})
        negative_policy = temp / "negative-policy.json"
        negative_policy.write_text(
            json.dumps(
                {
                    "schema_version": 2,
                    "mode": "simulation",
                    "objective": "custom",
                    "custom_weights": {"cost": -1.0, "time": 1.0, "quality": 1.0},
                }
            ),
            encoding="utf-8",
        )
        expect_error(
            run(no_store + ["plan", str(bell), "--shots", "40", "--policy", str(negative_policy)]),
            "negative-custom-policy",
            {"invalid_input"},
        )
        checks.append("custom-weight-validation")

        manual_plan = ok(run(no_store + ["plan", str(bell), "--shots", "100", "--seed", "5", "--backend", "local-stabilizer"]), "manual-plan")
        assert manual_plan["plan"]["backend"] == "local-stabilizer"
        assert manual_plan["plan"]["manual_selection"] is True
        assert manual_plan["plan"]["method"] == "stabilizer"
        manual_run = ok(run(no_store + ["run", str(bell), "--shots", "200", "--seed", "5", "--backend", "local-stabilizer"]), "manual-run")
        counts, shots = counts_support(manual_run)
        assert shots == 200 and set(counts) <= {"00", "11"}, counts
        checks.append("manual-override")

        local_plan = ok(run(no_store + ["plan", str(bell), "--scope", "local-only", "--objective", "min-cost"]), "local-only")
        assert local_plan["plan"]["scope"] == "local_only"
        assert not local_plan["plan"]["backend"].startswith("provider-")
        expect_error(
            run(no_store + ["plan", str(bell), "--scope", "qpu-only"]),
            "qpu-only-simulation",
            {"invalid_input"},
        )
        expect_error(
            run(no_store + ["plan", str(bell), "--mode", "hardware", "--scope", "qpu-only"]),
            "qpu-only-hardware",
            {"backend_unavailable"},
        )
        expect_error(
            run(no_store + ["plan", str(bell), "--mode", "hardware", "--backend", "local-statevector"]),
            "hardware-simulator-override",
            {"backend_unavailable"},
        )
        checks.append("scope-and-no-fallback")

        split_plan = ok(
            run(no_store + ["plan", str(bell), "--shots", "100", "--seed", "5", "--allocation", "split", "--split-shots", "40,50,10"]),
            "split-plan",
        )
        assert split_plan["requested_shots"] == 100
        assert [child["shots"] for child in split_plan["children"]] == [40, 50, 10]
        seeds = [child["seed"] for child in split_plan["children"]]
        assert len(seeds) == len(set(seeds))
        split_run = ok(
            run(no_store + ["run", str(bell), "--shots", "100", "--seed", "5", "--allocation", "split", "--split-shots", "40,50,10"]),
            "split-run",
        )
        pooled = split_run["pooled"]
        assert pooled["requested_shots"] == 100 and pooled["observed_shots"] == 100
        assert sums(pooled["counts"]["counts"]) == 100
        assert len(split_run["qea_children"]) == 3
        expect_error(
            run(no_store + ["run", str(bell), "--shots", "100", "--allocation", "split", "--split-shots", "40,50"]),
            "split-count-mismatch",
            {"invalid_input"},
        )
        checks.append("explicit-split")

        result = ok(
            run(["--json", "--store", str(store), "run", str(bell), "--shots", "256", "--seed", "11"]),
            "job-run",
        )
        counts, shots = counts_support(result)
        assert shots == 256 and set(counts) <= {"00", "11"}
        job_id = result["job_id"]
        record = ok(run(["--json", "--store", str(store), "jobs", "get", job_id]), "job-get")
        assert record["state"] == "succeeded" and record["result"]
        jobs = ok(run(["--json", "--store", str(store), "jobs", "list", "--limit", "5"]), "job-list")
        assert any(item["id"] == job_id for item in jobs)
        qea = ok(run(["--json", "--store", str(store), "qea", job_id, "--tenant", "tenant-a"]), "job-qea")
        assert qea["qea"]["evidence"] == "actual_local"
        assert qea["qea"]["provenance"]["contains_circuit_data"] is False
        assert qea["qea"]["provenance"]["contains_secrets"] is False
        assert qea["reconciliation"]["actual_matches_ledger"] is True
        expect_error(
            run(["--json", "--store", str(store), "jobs", "cancel", job_id]),
            "cancel-terminal-race",
            {"invalid_input", "cancelled", "unsupported"},
        )
        checks.append("durable-lifecycle-qea")

        for provider_id in ("ibm-quantum", "aws-braket"):
            provider = ok(
                run(
                    [
                        "--json",
                        "provider",
                        "run-offline",
                        str(bell),
                        "--provider",
                        provider_id,
                        "--config",
                        "examples/providers.offline.json",
                        "--shots",
                        "100",
                    ]
                ),
                f"provider-offline-{provider_id}",
            )
            offline = provider["offline_result"]
            assert provider["provider"] == provider_id
            assert offline["hardware_simulation"] is False
            assert offline["execution"] == "offline_fixture_simulation_not_hardware"
            assert offline["counts"]["shots"] == 100
            assert offline["cost"]["billable"] is False
            checks.append(f"provider-offline-common-path-{provider_id}")

        port = free_port()
        process = subprocess.Popen(
            [str(binary()), "--store", str(temp / "server.sqlite"), "serve", "--listen", f"127.0.0.1:{port}", "--workers", "1"],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        try:
            wait_ready(port, process)
            status, http_version = http(port, "GET", "/v1/version")
            assert status == 200 and http_version["data"] == version
            status, http_features = http(port, "GET", "/v1/features")
            assert status == 200
            for key in ("schema", "api_version", "ir_version", "methods", "policy", "external_execution"):
                assert http_features["data"][key] == features[key], key
            assert [item["id"] for item in http_features["data"]["backends"]] == [
                item["id"] for item in features["backends"]
            ]
            checks.append("http-version-features-parity")

            request = {
                "qasm": BELL,
                "shots": 100,
                "seed": 5,
                "objective": "custom",
                "cost_weight": 0.2,
                "time_weight": 0.3,
                "quality_weight": 0.5,
            }
            status, http_plan = http(port, "POST", "/v1/plan", request)
            assert status == 200, http_plan
            cli_plan = ok(
                run(no_store + ["plan", str(bell), "--shots", "100", "--seed", "5", "--objective", "custom", "--cost-weight", "0.2", "--time-weight", "0.3", "--quality-weight", "0.5"]),
                "cli-parity-plan",
            )
            for key in ("explanation", "objective", "allocation", "scope"):
                assert http_plan["data"][key] == cli_plan[key], (key, http_plan["data"].get(key), cli_plan.get(key))
            stable_plan_keys = (
                "schema_version",
                "input_hash",
                "compiled_hash",
                "request_fingerprint",
                "backend",
                "method",
                "mode",
                "result_kind",
                "seed",
                "compilation_steps",
                "resource",
                "reservation",
                "decision_reason",
                "strategy",
                "runtime_version",
                "router_version",
                "policy_schema_version",
                "policy_hash",
                "objective",
                "allocation",
                "scope",
                "manual_selection",
                "normalized_weights",
                "baseline_backend",
                "baseline_reason",
                "frontier",
                "decision_trace",
            )
            for key in stable_plan_keys:
                assert http_plan["data"]["plan"][key] == cli_plan["plan"][key], (
                    key,
                    http_plan["data"]["plan"].get(key),
                    cli_plan["plan"].get(key),
                )
            checks.append("same-semantic-request-plan")

            status, accepted = http(port, "POST", "/v1/jobs", {"qasm": BELL, "shots": 128, "seed": 9})
            assert status == 202, accepted
            job_id = accepted["data"]["job_id"]
            deadline = time.time() + 30
            while time.time() < deadline:
                status, job_doc = http(port, "GET", f"/v1/jobs/{job_id}")
                assert status == 200, job_doc
                if job_doc["data"]["state"] == "succeeded":
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("HTTP job did not complete")
            status, job_result = http(port, "GET", f"/v1/jobs/{job_id}/result")
            assert status == 200, job_result
            status, job_qea = http(port, "GET", f"/v1/jobs/{job_id}/qea")
            assert status == 200 and job_qea["data"]["job_id"] == job_id
            checks.append("http-lifecycle-qea")

            status, split_doc = http(
                port,
                "POST",
                "/v1/split/run",
                {"qasm": BELL, "shots": 100, "seed": 5, "allocation": "split", "split_shots": [40, 60]},
            )
            assert status == 200 and split_doc["data"]["pooled"]["observed_shots"] == 100
            checks.append("http-explicit-split")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()

        native = ok(run(no_store + ["run", str(ghz4), "--shots", "64", "--seed", "7", "--backend", "local-statevector"]), "native")
        native_counts, native_shots = counts_support(native)
        assert native_shots == 64 and set(native_counts) <= {"0000", "1111"}
        aer = ok(run(no_store + ["run", str(ghz4), "--shots", "64", "--seed", "7", "--backend", "local-aer-statevector"]), "aer")
        aer_counts, aer_shots = counts_support(aer)
        assert aer_shots == 64 and set(aer_counts) <= {"0000", "1111"}
        stab = ok(run(no_store + ["run", str(ghz4), "--shots", "64", "--seed", "7", "--backend", "local-stabilizer"]), "stabilizer")
        stab_counts, stab_shots = counts_support(stab)
        assert stab_shots == 64 and set(stab_counts) <= {"0000", "1111"}
        native_state = ok(run(no_store + ["run", str(ghz4_unitary), "--statevector", "--seed", "7", "--backend", "local-statevector"]), "native-state")
        aer_state = ok(run(no_store + ["run", str(ghz4_unitary), "--statevector", "--seed", "7", "--backend", "local-aer-statevector"]), "aer-state")
        l2 = phase_aligned_l2(
            native_state["outcome"]["result"]["state_vector"]["amplitudes"],
            aer_state["outcome"]["result"]["state_vector"]["amplitudes"],
        )
        metrics["native_aer_statevector_l2"] = l2
        assert l2 <= 1e-9, l2
        checks.append("multi-engine-parity")

        available = {entry["id"]: entry["available"] for entry in features["backends"]}
        assert available.get("local-gpu-statevector") is True, "actual local GPU is required for this host run"
        gpu = ok(run(no_store + ["run", str(ghz4), "--shots", "32", "--seed", "13", "--backend", "local-gpu-statevector"]), "gpu")
        gpu_counts, gpu_shots = counts_support(gpu)
        assert gpu_shots == 32 and set(gpu_counts) <= {"0000", "1111"}
        provenance = gpu["outcome"]["provenance"]
        assert provenance["selected_backend"] == "local-gpu-statevector"
        assert "NVIDIA" in " ".join(provenance["notes"]), provenance["notes"]
        checks.append("actual-gpu-execution")

        bell_unitary = temp / "bell_unitary.qasm"
        bell_unitary.write_text(BELL_UNITARY, encoding="utf-8")
        exact = ok(
            run(no_store + ["run", str(bell_unitary), "--statevector", "--seed", "7", "--backend", "local-statevector"]),
            "classical-reference",
        )
        amplitudes = exact["outcome"]["result"]["state_vector"]["amplitudes"]
        assert len(amplitudes) == 4, amplitudes
        probabilities = [pair[0] ** 2 + pair[1] ** 2 for pair in amplitudes]
        assert abs(sum(probabilities) - 1.0) <= 1e-12, probabilities
        assert abs(probabilities[0] - 0.5) <= 1e-12, probabilities
        assert abs(probabilities[3] - 0.5) <= 1e-12, probabilities
        assert abs(probabilities[1]) <= 1e-12 and abs(probabilities[2]) <= 1e-12, probabilities
        assert abs(amplitudes[0][0] - amplitudes[3][0]) <= 1e-12, amplitudes
        metrics["bell_statevector_probabilities"] = probabilities
        checks.append("exact-tiny-classical-reference")

        qiskit_output = qiskit_input_check(temp)
        metrics["qiskit_input"] = qiskit_output
        checks.append("qiskit-input")

        metrics["toy_examples"] = toy_examples_check()
        checks.append("toy-vqe-qaoa-examples")

        matrix = validate_feature_matrix()
        checks.append("feature-matrix-classification")

    report = {
        "ok": True,
        "suite": "hr26-product",
        "checks": checks,
        "check_count": len(checks),
        "metrics": metrics,
        "feature_matrix": matrix,
        "provider_network_used": False,
        "live_provider_calls": False,
        "credentials_read": False,
        "published": False,
        "duration_seconds": round(time.perf_counter() - started, 2),
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(sanitize(report), indent=2), encoding="utf-8")
    print(json.dumps({"ok": True, "checks": checks, "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
    return 0


def sums(counts):
    return sum(counts.values())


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
