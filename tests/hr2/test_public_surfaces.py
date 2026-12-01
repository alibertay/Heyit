#!/usr/bin/env python3
"""Bounded seven-mode parity checks across CLI, HTTP and the Python SDK.

This is engineering evidence, not a final release certification. It uses only
local engines and no credentials, network providers or paid jobs.
"""
from __future__ import annotations

import argparse
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
BELL = ROOT / "examples" / "bell.qasm"
OUT = ROOT / "artifacts" / "reports" / "hr2_public_surfaces.json"

MODES = {
    "single": {"allocation": "single"},
    "split": {
        "allocation": "split",
        "min_distinct_targets": 2,
        "max_distinct_targets": 2,
    },
    "noise_aware_split": {
        "allocation": "noise_aware_split",
        "min_distinct_targets": 2,
        "max_distinct_targets": 2,
        "mixture_weights": {
            "local-aer-noise": 0.5,
            "local-statevector": 0.5,
        },
        "allow_approximation": True,
        "backend_options": {"noise_model": "depolarizing"},
    },
    "redundant_validation": {
        "allocation": "redundant_validation",
        "min_distinct_targets": 2,
        "max_distinct_targets": 2,
        "redundancy_tolerance": 0.25,
    },
    "adaptive": {
        "allocation": "adaptive",
        "adaptive_epsilon": 0.5,
        "adaptive_confidence": 0.9,
        "adaptive_max_shots": 200,
        "adaptive_max_batches": 4,
    },
    "hybrid": {"allocation": "hybrid"},
    "failover": {
        "allocation": "failover",
        "min_distinct_targets": 2,
        "max_distinct_targets": 2,
    },
}

EXPECTED = {
    "single": {"counts", "single"},
    "split": {"equivalent_counts"},
    "noise_aware_split": {"explicit_mixture"},
    "redundant_validation": {"redundant_validation"},
    "adaptive": {"adaptive"},
    "hybrid": {"hybrid"},
    "failover": {"failover"},
}


def cli_args(mode: str, shots: int) -> list[str]:
    spec = MODES[mode]
    args = [
        str(EXE),
        "run",
        str(BELL),
        "--shots",
        str(shots),
        "--allocation",
        spec["allocation"],
        "--json",
    ]
    if spec.get("min_distinct_targets"):
        args += ["--min-distinct-targets", str(spec["min_distinct_targets"])]
    if spec.get("max_distinct_targets"):
        args += ["--max-distinct-targets", str(spec["max_distinct_targets"])]
    if spec.get("mixture_weights"):
        args += [
            "--mixture-weights",
            ",".join(f"{key}={value}" for key, value in spec["mixture_weights"].items()),
        ]
    if spec.get("allow_approximation"):
        args += ["--allow-approximation"]
    if spec.get("backend_options"):
        for key, value in spec["backend_options"].items():
            args += ["--backend-option", f"{key}={value}"]
    if spec.get("redundancy_tolerance"):
        args += ["--redundancy-tolerance", str(spec["redundancy_tolerance"])]
    if spec.get("adaptive_epsilon"):
        args += [
            "--adaptive-epsilon",
            str(spec["adaptive_epsilon"]),
            "--adaptive-confidence",
            str(spec["adaptive_confidence"]),
            "--adaptive-max-shots",
            str(spec["adaptive_max_shots"]),
            "--adaptive-max-batches",
            str(spec["adaptive_max_batches"]),
        ]
    return args


def run_cli(mode: str, shots: int) -> dict:
    completed = subprocess.run(
        cli_args(mode, shots),
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=180,
    )
    if completed.returncode != 0:
        return {
            "ok": False,
            "exit_code": completed.returncode,
            "stderr": completed.stderr[-1500:],
        }
    payload = json.loads(completed.stdout)
    data = payload["data"]
    kind = data.get("outcome", {}).get("kind")
    if mode == "single" and data.get("outcome", {}).get("result", {}).get("kind") == "counts":
        kind = "counts"
    distinct_targets = len(data.get("qea", {}).get("distinct_targets", []))
    nodes = len(data.get("results", []))
    mode_ok = kind in EXPECTED[mode]
    if mode in {"split", "noise_aware_split", "redundant_validation"}:
        mode_ok = mode_ok and distinct_targets >= 2 and nodes >= 2
    if mode == "failover":
        report = data.get("outcome", {}).get("report", {})
        mode_ok = mode_ok and report.get("alternatives_reserved", 0) > 0
    if mode == "adaptive":
        report = data.get("outcome", {}).get("report", {})
        mode_ok = mode_ok and report.get("pilot_shots", 0) > 0 and report.get("production_shots", 0) > 0
    if mode == "hybrid":
        report = data.get("outcome", {}).get("report", {})
        mode_ok = mode_ok and report.get("checkpoint_committed") is True
    return {
        "ok": mode_ok,
        "exit_code": completed.returncode,
        "outcome_kind": kind,
        "partial": data.get("partial"),
        "nodes": nodes,
        "distinct_targets": distinct_targets,
        "graph_hash": data.get("graph_hash"),
    }


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def http_json(url: str, body: dict | None = None, timeout: float = 120.0) -> dict:
    data = None
    headers = {}
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url, data=data, headers=headers, method="POST" if body is not None else "GET")
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def http_body(mode: str, shots: int) -> dict:
    spec = MODES[mode]
    graph = {}
    for key in (
        "min_distinct_targets",
        "max_distinct_targets",
        "mixture_weights",
        "redundancy_tolerance",
        "adaptive_epsilon",
        "adaptive_confidence",
        "adaptive_max_shots",
        "adaptive_max_batches",
    ):
        if key in spec:
            graph[key] = spec[key]
    body = {
        "qasm": BELL.read_text(encoding="utf-8"),
        "shots": shots,
        "seed": 20261201,
        "allocation": spec["allocation"],
        "graph": graph,
    }
    if spec.get("allow_approximation"):
        body["allow_approximation"] = True
    if spec.get("backend_options"):
        body["backend_options"] = spec["backend_options"]
    return body


def run_http(shots: int) -> dict:
    port = free_port()
    with tempfile.TemporaryDirectory(prefix="qrt-hr2-http-") as temp:
        store = Path(temp) / "jobs.sqlite"
        process = subprocess.Popen(
            [
                str(EXE),
                "--store",
                str(store),
                "serve",
                "--listen",
                f"127.0.0.1:{port}",
                "--workers",
                "2",
            ],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        base = f"http://127.0.0.1:{port}"
        try:
            for _ in range(100):
                try:
                    http_json(base + "/healthz", timeout=2)
                    break
                except Exception:
                    if process.poll() is not None:
                        return {
                            "ok": False,
                            "error": "server exited",
                            "stderr": (process.stderr.read() if process.stderr else "")[-1500:],
                        }
                    time.sleep(0.1)
            results = {}
            for mode in MODES:
                entry = {}
                try:
                    plan = http_json(base + "/v1/plan", http_body(mode, shots))
                    entry["plan_ok"] = plan.get("ok") is True
                    submitted = http_json(base + "/v1/jobs", http_body(mode, shots))
                    job_id = submitted["data"]["job_id"]
                    entry["job_id"] = job_id
                    for _ in range(600):
                        final = http_json(base + f"/v1/jobs/{job_id}")
                        state = final["data"]["state"]
                        if state in {
                            "succeeded",
                            "failed",
                            "cancelled",
                            "timed_out",
                            "reconciled",
                        }:
                            break
                        time.sleep(0.05)
                    entry["state"] = state
                    result = http_json(base + f"/v1/jobs/{job_id}/result")
                    data = result.get("data", {})
                    if mode == "single":
                        kind = "counts" if data.get("result", {}).get("kind") == "counts" else None
                    else:
                        kind = data.get("outcome", {}).get("kind")
                    entry["outcome_kind"] = kind
                    distinct = len(data.get("qea", {}).get("distinct_targets", []))
                    nodes = len(data.get("results", []))
                    extra_ok = True
                    if mode in {"split", "noise_aware_split", "redundant_validation"}:
                        extra_ok = distinct >= 2 and nodes >= 2
                    if mode == "failover":
                        report_data = data.get("outcome", {}).get("report", {})
                        extra_ok = report_data.get("alternatives_reserved", 0) > 0
                    if mode == "adaptive":
                        report_data = data.get("outcome", {}).get("report", {})
                        extra_ok = (
                            report_data.get("pilot_shots", 0) > 0
                            and report_data.get("production_shots", 0) > 0
                        )
                    if mode == "hybrid":
                        report_data = data.get("outcome", {}).get("report", {})
                        extra_ok = report_data.get("checkpoint_committed") is True
                    entry["distinct_targets"] = distinct
                    entry["ok"] = (
                        entry["plan_ok"]
                        and entry["state"] in {"succeeded", "failed"}
                        and kind in EXPECTED[mode]
                        and extra_ok
                    )
                    try:
                        qea = http_json(base + f"/v1/jobs/{job_id}/qea")
                        entry["qea_ok"] = qea.get("ok") is True
                    except Exception as error:  # noqa: BLE001
                        entry["qea_ok"] = False
                        entry["qea_error"] = str(error)
                        entry["ok"] = False
                except Exception as error:  # noqa: BLE001
                    entry["ok"] = False
                    entry["error"] = str(error)
                results[mode] = entry
            return {"ok": all(item.get("ok") for item in results.values()), "modes": results}
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()


def run_sdk(shots: int) -> dict:
    try:
        import qrt
    except Exception as error:  # noqa: BLE001
        return {"ok": False, "error": f"qrt import failed: {error}"}
    if not hasattr(qrt.Runtime, "execute"):
        return {"ok": False, "error": "installed qrt Runtime lacks execute; rebuild the wheel"}
    circuit = qrt.Circuit.from_qasm(BELL.read_text(encoding="utf-8"))
    results = {}
    runtime = qrt.Runtime.local()
    for mode, spec in MODES.items():
        entry = {}
        try:
            policy = qrt.Policy(
                allocation=spec["allocation"],
                allow_approximation=bool(spec.get("allow_approximation")),
                max_provider_cost_usd="0",
            )
            graph = {
                key: spec[key]
                for key in (
                    "min_distinct_targets",
                    "max_distinct_targets",
                    "mixture_weights",
                    "redundancy_tolerance",
                    "adaptive_epsilon",
                    "adaptive_confidence",
                    "adaptive_max_shots",
                    "adaptive_max_batches",
                )
                if key in spec
            }
            execution = runtime.execute(
                circuit,
                shots=shots,
                seed=20261201,
                policy=policy,
                backend_options=spec.get("backend_options"),
                graph=graph,
            )
            kind = execution.get("outcome", {}).get("kind")
            distinct = len(execution.get("qea", {}).get("distinct_targets", []))
            nodes = len(execution.get("results", []))
            extra_ok = True
            if mode in {"split", "noise_aware_split", "redundant_validation"}:
                extra_ok = distinct >= 2 and nodes >= 2
            if mode == "failover":
                report_data = execution.get("outcome", {}).get("report", {})
                extra_ok = report_data.get("alternatives_reserved", 0) > 0
            if mode == "adaptive":
                report_data = execution.get("outcome", {}).get("report", {})
                extra_ok = (
                    report_data.get("pilot_shots", 0) > 0
                    and report_data.get("production_shots", 0) > 0
                )
            if mode == "hybrid":
                report_data = execution.get("outcome", {}).get("report", {})
                extra_ok = report_data.get("checkpoint_committed") is True
            entry["outcome_kind"] = kind
            entry["distinct_targets"] = distinct
            entry["ok"] = kind in EXPECTED[mode] and extra_ok
            plan = runtime.plan(
                circuit,
                shots=shots,
                seed=20261201,
                policy=policy,
                backend_options=spec.get("backend_options"),
                graph=graph,
            )
            entry["plan_has_graph"] = "graph" in plan if mode != "single" else "plan" in plan
            entry["ok"] = entry["ok"] and entry["plan_has_graph"]
        except Exception as error:  # noqa: BLE001
            entry["ok"] = False
            entry["error"] = f"{type(error).__name__}: {error}"
        results[mode] = entry
    return {"ok": all(item.get("ok") for item in results.values()), "modes": results}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--surface", choices=["cli", "http", "sdk", "all"], default="all")
    parser.add_argument("--shots", type=int, default=100)
    args = parser.parse_args()
    if not EXE.is_file():
        print(json.dumps({"ok": False, "error": f"missing executable {EXE}"}, indent=2))
        return 1
    report = {
        "schema": "qrt-hr2-public-surfaces/1",
        "shots": args.shots,
        "surfaces": {},
    }
    if args.surface in {"cli", "all"}:
        report["surfaces"]["cli"] = {
            mode: run_cli(mode, args.shots) for mode in MODES
        }
    if args.surface in {"http", "all"}:
        report["surfaces"]["http"] = run_http(args.shots)
    if args.surface in {"sdk", "all"}:
        report["surfaces"]["sdk"] = run_sdk(args.shots)
    surface_results = []
    for name, value in report["surfaces"].items():
        if name == "http":
            surface_results.append(value.get("ok", False))
        elif name == "sdk":
            surface_results.append(value.get("ok", False))
        else:
            surface_results.append(all(item.get("ok", False) for item in value.values()))
    report["ok"] = all(surface_results) if surface_results else False
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(report, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"ok": report["ok"], "artifact": str(OUT.relative_to(ROOT))}, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
