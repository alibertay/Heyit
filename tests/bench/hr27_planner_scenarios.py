#!/usr/bin/env python3
"""HR27 seeded planner-scenario suite (>= 1,000 cases).

Categories:
- feasible: seeded local planning across circuits, objectives and backends
- exact-oracle: hand-checked/manual backend and policy invariants (exact)
- infeasible: typed hard-filter/refusal cases
- stale-drift: synthetic/replay provider quote and queue fixtures (offline only)
- fault: malformed request/config/input cases

No live provider call, credential, paid job or network execution is made.
Evidence is written to artifacts/reports/hr27_planner_scenarios.json; raw
per-case rows stay under artifacts/runs (not curated).
"""
from __future__ import annotations

import json
import os
import random
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "artifacts" / "reports"
RAW_DIR = ROOT / "artifacts" / "runs" / "hr27_scenarios"
EVIDENCE = REPORTS / "hr27_planner_scenarios.json"
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
if not BINARY.exists():
    BINARY = ROOT / "target" / "release" / ("qrt.exe" if os.name == "nt" else "qrt")
SEED = 20261128
OBJECTIVES = ("balanced", "max-performance", "min-cost", "max-accuracy", "custom")
TOTAL_EXPECTED = 1000
CATEGORY_TOTALS = {
    "feasible": 700,
    "exact-oracle": 150,
    "infeasible": 80,
    "stale-drift": 40,
    "fault": 30,
}


def qasm(kind: str, qubits: int, angle: float = 0.37) -> str:
    lines = ["OPENQASM 3.0;", 'include "stdgates.inc";', f"qubit[{qubits}] q;", f"bit[{qubits}] c;"]
    if kind == "bell":
        for index in range(qubits - 1):
            lines.append(f"h q[{index}];")
            lines.append(f"cx q[{index}], q[{index + 1}];")
    elif kind == "ghz":
        lines.append("h q[0];")
        for index in range(1, qubits):
            lines.append(f"cx q[{index - 1}], q[{index}];")
    elif kind == "rotation":
        for index in range(qubits):
            lines.append(f"rx({angle + index * 0.01:.6f}) q[{index}];")
        for index in range(qubits):
            lines.append(f"h q[{index}];")
    else:
        raise ValueError(kind)
    lines.append("c = measure q;")
    return "\n".join(lines) + "\n"


def run(args, timeout=120, env=None):
    environment = os.environ.copy()
    environment.setdefault("QRT_TOOLS_PYTHON", str(ROOT / ".venv-tools" / ("Scripts/python.exe" if os.name == "nt" else "bin/python")))
    if env:
        environment.update(env)
    try:
        completed = subprocess.run(
            [str(BINARY), *args],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            env=environment,
        )
    except subprocess.TimeoutExpired:
        return {"timeout": True, "returncode": None, "stdout": "", "stderr": "timeout"}
    return {
        "timeout": False,
        "returncode": completed.returncode,
        "stdout": completed.stdout,
        "stderr": completed.stderr,
    }


def document(result):
    try:
        return json.loads(result["stdout"])
    except Exception:  # noqa: BLE001
        return None


def plan_case(index: int, work: Path, category: str, kind: str, qubits: int, objective: str, backend: str, extra: list[str], seed: int):
    path = work / f"case_{index}.qasm"
    path.write_text(qasm(kind, qubits), encoding="utf-8")
    args = ["--json", "--no-store", "plan", str(path), "--shots", "100", "--seed", str(seed)]
    if objective != "balanced":
        args += ["--objective", objective]
        if objective == "custom":
            args += ["--cost-weight", "0.2", "--time-weight", "0.3", "--quality-weight", "0.5"]
    if backend != "auto":
        args += ["--backend", backend]
    args += extra
    started = time.perf_counter()
    result = run(args)
    elapsed = time.perf_counter() - started
    return {"args": args, "result": result, "elapsed": elapsed, "category": category}


def expect_plan_ok(case, expected_backend=None):
    result = case["result"]
    doc = document(result)
    assert not result["timeout"], "timeout"
    assert result["returncode"] == 0 and doc and doc.get("ok") is True, (
        f"exit={result['returncode']} stderr={result['stderr'][-400:]}"
    )
    data = doc["data"]
    plan = data["plan"]
    if expected_backend:
        assert plan["backend"] == expected_backend, (plan["backend"], expected_backend)
    assert plan["reservation"]["shots"] == 100, plan["reservation"]
    assert plan["result_kind"] == "counts"
    assert plan["scope"] in {"any", "local_only", "qpu_only"}
    return plan


def expect_error(case, kinds):
    result = case["result"]
    doc = document(result)
    assert not result["timeout"], "timeout"
    assert result["returncode"] != 0 and doc and doc.get("ok") is False, (
        f"expected typed error exit={result['returncode']} stdout={result['stdout'][:300]} stderr={result['stderr'][-300:]}"
    )
    kind = doc["error"].get("kind")
    assert kind in kinds, (kind, doc["error"])
    return doc["error"]


def provider_case(index: int, work: Path, fixture_name: str, max_cost: str, expected_status: str):
    fixture = json.loads((ROOT / "tests" / "providers" / "fixtures" / fixture_name).read_text(encoding="utf-8"))
    now = int(time.time())
    statuses = {
        "fresh-known": {"fixed_microusd": 1000, "per_shot_microusd": 10, "source": "synthetic_replay_price", "quoted_unix": now},
        "stale": {"fixed_microusd": 1000, "per_shot_microusd": 10, "source": "synthetic_replay_price", "quoted_unix": 1700000000},
        "unknown": {"fixed_microusd": None, "per_shot_microusd": None, "source": "synthetic_replay_unknown_price", "quoted_unix": None},
        "exceeded": {"fixed_microusd": 1000, "per_shot_microusd": 10, "source": "synthetic_replay_price", "quoted_unix": now},
        "future": {"fixed_microusd": 1000, "per_shot_microusd": 10, "source": "synthetic_replay_price", "quoted_unix": now + 86400},
    }
    fixture["cost"] = statuses[expected_status]
    fixture["queue"] = {"known": True, "estimate_seconds": 42.0, "source": "synthetic_replay_queue"}
    fixture_path = work / f"provider_{index}.json"
    fixture_path.write_text(json.dumps(fixture), encoding="utf-8")
    config = json.loads((ROOT / "examples" / "providers.offline.json").read_text(encoding="utf-8"))
    config["providers"][0]["offline_fixture"] = fixture_path.name
    config_path = work / f"config_{index}.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    args = [
        "--json",
        "provider",
        "plan",
        "examples/bell.qasm",
        "--provider",
        "ibm-quantum",
        "--config",
        str(config_path),
        "--shots",
        "100",
        "--max-cost",
        max_cost,
    ]
    started = time.perf_counter()
    result = run(args, timeout=180)
    elapsed = time.perf_counter() - started
    doc = document(result)
    want = {"fresh-known": "KNOWN", "stale": "STALE", "unknown": "UNKNOWN", "exceeded": "EXCEEDED", "future": "KNOWN"}[expected_status]
    return {
        "args": args,
        "result": result,
        "elapsed": elapsed,
        "category": "stale-drift",
        "doc": doc,
        "want": want,
    }


def check_provider_case(case):
    result = case["result"]
    doc = case["doc"]
    assert result["returncode"] == 0 and doc and doc.get("ok") is True, result["stderr"][-400:]
    cost = doc["data"]["cost"]
    assert cost["status"] == case["want"], (cost, case["want"])
    assert cost["reservation_microusd"] >= 0
    if cost["status"] != "KNOWN":
        assert cost["reservation_microusd"] == 0, cost
    assert doc["data"]["execution"] == "dry_run_no_auth_no_network"


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build the qrt CLI first")
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    rows = []
    rng = random.Random(SEED)
    with tempfile.TemporaryDirectory(prefix="qrt-hr27-scenarios-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        work = Path(temp)
        index = 0
        latencies = {name: [] for name in CATEGORY_TOTALS}
        failures = []

        def record(case, expected, check):
            nonlocal index
            index += 1
            row = {
                "id": f"scenario-{index:04d}",
                "category": case["category"],
                "expected": expected,
                "elapsed_ms": round(case["elapsed"] * 1000.0, 3),
                "exit_code": case["result"]["returncode"],
            }
            try:
                check()
                row["status"] = "pass"
                latencies[case["category"]].append(case["elapsed"] * 1000.0)
            except AssertionError as error:
                row["status"] = "fail"
                row["error"] = str(error)[:800]
                failures.append(row)
            rows.append(row)

        # feasible 700
        kinds = ["bell", "ghz", "rotation"]
        backends = ["auto", "auto", "auto", "local-statevector", "local-statevector", "local-stabilizer", "local-aer-statevector"]
        for offset in range(CATEGORY_TOTALS["feasible"]):
            kind = kinds[offset % len(kinds)]
            qubits = 1 + (offset % 8)
            objective = OBJECTIVES[offset % len(OBJECTIVES)]
            backend = backends[offset % len(backends)]
            if kind == "rotation" and backend == "local-stabilizer":
                backend = "auto"
            seed = rng.randrange(0, 2**32)
            case = plan_case(index + 1, work, "feasible", kind, qubits, objective, backend, [], seed)
            record(case, f"plan-ok kind={kind} q={qubits} objective={objective} backend={backend}", lambda c=case: expect_plan_ok(c))

        # exact-oracle 150: forced manual backend must equal the requested backend.
        exact_backends = ["local-statevector", "local-stabilizer", "local-aer-statevector"]
        for offset in range(CATEGORY_TOTALS["exact-oracle"]):
            backend = exact_backends[offset % len(exact_backends)]
            kind = "bell" if backend != "local-aer-statevector" else "ghz"
            qubits = 2 + (offset % 4)
            objective = OBJECTIVES[offset % 3]
            seed = rng.randrange(0, 2**32)
            case = plan_case(index + 1, work, "exact-oracle", kind, qubits, objective, backend, [], seed)
            record(
                case,
                f"manual backend exactly {backend}",
                lambda c=case, b=backend: (
                    expect_plan_ok(c, expected_backend=b),
                    _assert_manual(c),
                ),
            )

        # infeasible 80
        infeasible_builders = [
            ("qpu-only-simulation", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "auto", ["--scope", "qpu-only"], i), {"invalid_input"}),
            ("hardware-no-backend", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "auto", ["--mode", "hardware"], i), {"backend_unavailable"}),
            ("hardware-simulator", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "local-statevector", ["--mode", "hardware"], i), {"backend_unavailable"}),
            ("unknown-backend", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "local-does-not-exist", [], i), {"backend_unavailable"}),
            ("shot-cap", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "auto", ["--max-shots", "10"], i), {"budget"}),
            ("memory-cap", lambda i: plan_case(index + 1, work, "infeasible", "rotation", 20, "balanced", "local-statevector", ["--max-memory-mb", "1"], i), {"budget", "backend_unavailable"}),
            ("split-mismatch", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "auto", ["--allocation", "split", "--split-shots", "10,20"], i), {"invalid_input", "unsupported"}),
            ("contradictory-distinct-targets", lambda i: plan_case(index + 1, work, "infeasible", "bell", 2, "balanced", "auto", ["--allocation", "redundant-validation", "--min-distinct-targets", "3", "--max-distinct-targets", "2"], i), {"invalid_input"}),
            ("nonclifford-stabilizer", lambda i: plan_case(index + 1, work, "infeasible", "rotation", 2, "balanced", "local-stabilizer", [], i), {"backend_unavailable", "unsupported"}),
        ]
        for offset in range(CATEGORY_TOTALS["infeasible"]):
            name, builder, kinds_allowed = infeasible_builders[offset % len(infeasible_builders)]
            seed = rng.randrange(0, 2**32)
            case = builder(seed)
            record(case, f"typed-refusal {name}", lambda c=case, k=kinds_allowed: expect_error(c, k))

        # stale/drift 40 (synthetic/replay provider fixtures, explicit labels)
        provider_states = [("fresh-known", "1.0", "fresh-known"), ("stale", "1.0", "stale"), ("unknown", "1.0", "unknown"), ("exceeded", "0", "exceeded"), ("future", "1.0", "future")]
        for offset in range(CATEGORY_TOTALS["stale-drift"]):
            fixture_name = "ibm_target_5q.json" if offset % 2 == 0 else "braket_qpu_device.json"
            provider_id = "ibm-quantum"
            if fixture_name != "ibm_target_5q.json":
                # Use the IBM fixture shape for provider plan; the Braket path is
                # covered by the provider suite. The label records synthetic replay.
                fixture_name = "ibm_target_5q.json"
            state, max_cost, label = provider_states[offset % len(provider_states)]
            case = provider_case(index + 1, work, fixture_name, max_cost, state)
            record(case, f"synthetic-replay quote status {label}", lambda c=case: check_provider_case(c))

        # fault 30
        fault_cases = []
        bad_qasm = work / "bad.qasm"
        bad_qasm.write_text("OPENQASM 3.0; qubit[1] q; h q[9];\n", encoding="utf-8")
        bad_policy = work / "bad-policy.json"
        bad_policy.write_text("{not json", encoding="utf-8")
        custom_missing = work / "custom-missing.json"
        custom_missing.write_text(json.dumps({"schema_version": 2, "objective": "custom"}), encoding="utf-8")
        bad_config = work / "bad-config.json"
        bad_config.write_text("{not json", encoding="utf-8")
        for offset in range(CATEGORY_TOTALS["fault"]):
            variant = offset % 10
            seed = rng.randrange(0, 2**32)
            if variant == 0:
                case = plan_case(index + 1, work, "fault", "bell", 2, "balanced", "auto", ["--param", "missing=1"], seed)
                expected, allowed = "missing-binding", {"invalid_input"}
            elif variant == 1:
                args = ["--json", "--no-store", "plan", str(bad_qasm)]
                started = time.perf_counter()
                result = run(args)
                case = {"category": "fault", "result": result, "elapsed": time.perf_counter() - started}
                expected, allowed = "malformed-qasm", {"invalid_input"}
            elif variant == 2:
                args = ["--json", "--no-store", "plan", "examples/bell.qasm", "--policy", str(bad_policy)]
                started = time.perf_counter()
                result = run(args)
                case = {"category": "fault", "result": result, "elapsed": time.perf_counter() - started}
                expected, allowed = "malformed-policy", {"invalid_input", "storage", "io"}
            elif variant == 3:
                args = ["--json", "--no-store", "plan", "examples/bell.qasm", "--policy", str(custom_missing)]
                started = time.perf_counter()
                result = run(args)
                case = {"category": "fault", "result": result, "elapsed": time.perf_counter() - started}
                expected, allowed = "custom-missing-weights", {"invalid_input"}
            elif variant == 4:
                case = plan_case(index + 1, work, "fault", "bell", 2, "balanced", "auto", ["--mode", "teleport"], seed)
                expected, allowed = "invalid-mode", {"invalid_input"}
            elif variant == 5:
                case = plan_case(index + 1, work, "fault", "bell", 2, "balanced", "auto", ["--allocation", "teleport"], seed)
                expected, allowed = "invalid-allocation", {"invalid_input"}
            elif variant == 6:
                case = plan_case(index + 1, work, "fault", "bell", 2, "balanced", "auto", ["--scope", "galaxy"], seed)
                expected, allowed = "invalid-scope", {"invalid_input"}
            elif variant == 7:
                case = plan_case(index + 1, work, "fault", "bell", 2, "teleport", "auto", [], seed)
                expected, allowed = "invalid-objective", {"invalid_input"}
            elif variant == 8:
                args = ["--json", "provider", "plan", "examples/bell.qasm", "--provider", "ibm-quantum", "--config", str(bad_config)]
                started = time.perf_counter()
                result = run(args)
                case = {"category": "fault", "result": result, "elapsed": time.perf_counter() - started}
                expected, allowed = "malformed-provider-config", {"invalid_input", "backend_unavailable", "io"}
            else:
                args = ["--json", "provider", "plan", "examples/bell.qasm", "--provider", "unknown-provider", "--config", "examples/providers.offline.json"]
                started = time.perf_counter()
                result = run(args)
                case = {"category": "fault", "result": result, "elapsed": time.perf_counter() - started}
                expected, allowed = "unknown-provider", {"invalid_input", "backend_unavailable"}
            record(case, expected, lambda c=case, k=allowed: expect_error(c, k))

    # basic frame checks
    counts = {name: sum(1 for row in rows if row["category"] == name) for name in CATEGORY_TOTALS}
    assert len(rows) == TOTAL_EXPECTED, (len(rows), TOTAL_EXPECTED)
    for name, expected in CATEGORY_TOTALS.items():
        assert counts[name] == expected, (name, counts[name], expected)
    latencies_ms = {
        name: {
            "count": len(values),
            "p50": round(statistics.median(values), 3) if values else None,
            "p95": round(sorted(values)[max(0, int(0.95 * len(values)) - 1)], 3) if values else None,
        }
        for name, values in latencies.items()
    }
    status = "PASS" if not failures else "FAIL"
    evidence = {
        "schema": "qrt-hr27-scenarios/1",
        "status": status,
        "seed": SEED,
        "scenario_count": len(rows),
        "categories": counts,
        "latency_ms": latencies_ms,
        "failures": failures[:50],
        "failure_count": len(failures),
        "provider_trace_label": "synthetic_replay_offline_fixture_not_live",
        "network_used": False,
        "credentials_read": False,
        "live_provider_calls": False,
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    (RAW_DIR / "scenarios.jsonl").write_text(
        "\n".join(json.dumps(row) for row in rows) + "\n", encoding="utf-8"
    )
    REPORTS.mkdir(parents=True, exist_ok=True)
    EVIDENCE.write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print(json.dumps({"ok": status == "PASS", "status": status, "scenarios": len(rows), "failures": len(failures), "categories": counts, "evidence": str(EVIDENCE.relative_to(ROOT))}, indent=2))
    return 0 if status == "PASS" else 1


def _assert_manual(case):
    doc = document(case["result"])
    assert doc["data"]["plan"]["manual_selection"] is True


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
