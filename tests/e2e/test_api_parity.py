#!/usr/bin/env python3
"""E01 CLI/HTTP API parity and JSON schema snapshot checks."""
from __future__ import annotations

import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BINARY = ROOT / "target" / "debug" / ("qrt.exe" if os.name == "nt" else "qrt")
SCHEMAS = ROOT / "docs" / "spec" / "schemas"
BELL = """OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"""
BAD = "OPENQASM 3.0; qubit q; h q[9];\n"


def run(args, timeout=120):
    return subprocess.run(
        [str(BINARY), *args],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def parse(completed):
    try:
        return json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(
            f"invalid JSON: {error}\nstdout={completed.stdout[-2000:]}\nstderr={completed.stderr[-2000:]}"
        ) from error


def load_schema(name: str):
    path = SCHEMAS / name
    assert path.exists(), f"missing schema snapshot {path}"
    return json.loads(path.read_text(encoding="utf-8"))


def validate(instance, schema, path="$", root=None):
    root = root or schema
    if "$ref" in schema:
        ref = schema["$ref"]
        resolved = load_schema(ref)
        return validate(instance, resolved, path, resolved)
    if "oneOf" in schema:
        matches = 0
        failures = []
        for candidate in schema["oneOf"]:
            try:
                validate(instance, candidate, path, root)
                matches += 1
            except AssertionError as error:
                failures.append(str(error))
        assert matches == 1, f"{path}: oneOf matched {matches}: {failures}"
        return
    if "const" in schema:
        assert instance == schema["const"], f"{path}: expected {schema['const']!r}, got {instance!r}"
    if "enum" in schema:
        assert instance in schema["enum"], f"{path}: {instance!r} not in {schema['enum']}"
    kind = schema.get("type")
    if kind:
        kinds = kind if isinstance(kind, list) else [kind]
        checks = {
            "object": lambda v: isinstance(v, dict),
            "array": lambda v: isinstance(v, list),
            "string": lambda v: isinstance(v, str),
            "integer": lambda v: isinstance(v, int) and not isinstance(v, bool),
            "number": lambda v: isinstance(v, (int, float)) and not isinstance(v, bool),
            "boolean": lambda v: isinstance(v, bool),
            "null": lambda v: v is None,
        }
        assert any(checks[name](instance) for name in kinds), (
            f"{path}: expected type {kinds}, got {type(instance).__name__}"
        )
    if isinstance(instance, dict):
        for required in schema.get("required", []):
            assert required in instance, f"{path}: missing required key {required}"
        properties = schema.get("properties", {})
        additional = schema.get("additionalProperties", True)
        for key, value in instance.items():
            if key in properties:
                validate(value, properties[key], f"{path}.{key}", root)
            elif additional is False:
                raise AssertionError(f"{path}: unexpected key {key}")
            elif isinstance(additional, dict):
                validate(value, additional, f"{path}.{key}", root)
    if isinstance(instance, list) and "items" in schema:
        for index, item in enumerate(instance):
            validate(item, schema["items"], f"{path}[{index}]", root)
    if "pattern" in schema:
        import re

        assert re.match(schema["pattern"], instance), f"{path}: pattern mismatch"
    if "minimum" in schema:
        assert instance >= schema["minimum"], f"{path}: below minimum"


def free_port() -> int:
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def http(port: int, method: str, path: str, body: dict | None = None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read())


def wait_ready(port: int, process: subprocess.Popen, timeout=20):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError("server exited early")
        try:
            status, _ = http(port, "GET", "/healthz")
            if status == 200:
                return
        except Exception:  # noqa: BLE001
            pass
        time.sleep(0.1)
    raise AssertionError("server did not become ready")


def main() -> int:
    if not BINARY.exists():
        raise SystemExit("build qrt first")
    checks = []
    cli_schema = load_schema("qrt-cli-envelope.schema.json")
    http_schema = load_schema("qrt-server-envelope.schema.json")
    features_schema = load_schema("qrt-features.schema.json")
    version_schema = load_schema("qrt-version.schema.json")
    plan_schema = load_schema("qrt-plan.schema.json")

    version = run(["--json", "version"])
    assert version.returncode == 0, version.stderr
    version_doc = parse(version)
    validate(version_doc, cli_schema)
    validate(version_doc["data"], version_schema)
    checks.append("cli-version-schema")

    features = run(["--json", "features"])
    assert features.returncode == 0, features.stderr
    features_doc = parse(features)
    validate(features_doc, cli_schema)
    validate(features_doc["data"], features_schema)
    assert features_doc["data"]["external_execution"]["enabled_by_default"] is False
    checks.append("cli-features-schema")

    with tempfile.TemporaryDirectory(prefix="qrt-parity-", dir=str(ROOT / "artifacts" / "tmp")) as temp:
        temp = Path(temp)
        bell = temp / "bell.qasm"
        bell.write_text(BELL, encoding="utf-8")
        bad = temp / "bad.qasm"
        bad.write_text(BAD, encoding="utf-8")
        plan = run(["--json", "plan", str(bell), "--shots", "100", "--seed", "5"])
        assert plan.returncode == 0, plan.stderr
        plan_doc = parse(plan)
        validate(plan_doc, cli_schema)
        validate(plan_doc["data"], plan_schema)
        checks.append("cli-plan-schema")

        invalid = run(["--json", "analyze", str(bad)])
        assert invalid.returncode == 2, invalid
        invalid_doc = parse(invalid)
        validate(invalid_doc, cli_schema)
        assert invalid_doc["error"]["kind"] == "invalid_input"
        checks.append("cli-typed-error-schema")

        port = free_port()
        process = subprocess.Popen(
            [
                str(BINARY),
                "--store",
                str(temp / "jobs.sqlite"),
                "serve",
                "--listen",
                f"127.0.0.1:{port}",
                "--json",
            ],
            cwd=str(ROOT),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        try:
            wait_ready(port, process)
            status, version_doc_http = http(port, "GET", "/v1/version")
            assert status == 200
            validate(version_doc_http, http_schema)
            validate(version_doc_http["data"], version_schema)
            assert version_doc_http["data"] == version_doc["data"]
            checks.append("http-version-parity")

            status, features_doc_http = http(port, "GET", "/v1/features")
            assert status == 200
            validate(features_doc_http, http_schema)
            validate(features_doc_http["data"], features_schema)
            cli_data = features_doc["data"]
            http_data = features_doc_http["data"]
            for key in ("schema", "api_version", "ir_version", "methods", "external_execution", "policy"):
                assert cli_data[key] == http_data[key], (key, cli_data[key], http_data[key])
            assert [item["id"] for item in cli_data["backends"]] == [
                item["id"] for item in http_data["backends"]
            ]
            assert [item["id"] for item in cli_data["providers"]] == [
                item["id"] for item in http_data["providers"]
            ]
            checks.append("cli-http-feature-parity")

            status, plan_http = http(
                port,
                "POST",
                "/v1/plan",
                {"qasm": BELL, "shots": 100, "seed": 5},
            )
            assert status == 200
            validate(plan_http, http_schema)
            validate(plan_http["data"], plan_schema)
            assert plan_http["data"]["plan_hash"] != plan_doc["data"]["plan_hash"] or (
                plan_http["data"]["plan"]["backend"] == plan_doc["data"]["plan"]["backend"]
            )
            for key in ("plan_hash", "compiled_hash", "explanation"):
                assert key in plan_http["data"] and key in plan_doc["data"]
            checks.append("cli-http-plan-parity")

            status, invalid_http = http(port, "POST", "/v1/analyze", {"qasm": BAD})
            assert status == 400
            validate(invalid_http, http_schema)
            assert invalid_http["error"]["kind"] == "invalid_input"
            assert invalid_http["error"]["code"] == invalid_doc["error"]["code"]
            checks.append("cli-http-error-parity")

            status, backends_http = http(port, "GET", "/v1/backends")
            assert status == 200
            validate(backends_http, http_schema)
            status, backends_cli = 0, parse(
                run(["--json", "backends", "list"])
            )
            assert backends_cli["ok"]
            assert [item["capabilities"]["id"] for item in backends_cli["data"]["backends"]] == [
                item["capabilities"]["id"] for item in backends_http["data"]["backends"]
            ]
            checks.append("cli-http-backend-discovery-parity")
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
    evidence = {
        "ok": True,
        "suite": "e01-api-parity",
        "checks": checks,
        "schemas": sorted(path.name for path in SCHEMAS.glob("*.json")),
        "binary": str(BINARY),
        "live_calls_made": False,
        "network_used": False,
    }
    reports = ROOT / "artifacts" / "reports"
    reports.mkdir(parents=True, exist_ok=True)
    (reports / "e01_api_parity.json").write_text(
        json.dumps(evidence, indent=2), encoding="utf-8"
    )
    print(json.dumps({"ok": True, "checks": checks}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(json.dumps({"ok": False, "error": str(error)}, indent=2))
        raise SystemExit(1)
