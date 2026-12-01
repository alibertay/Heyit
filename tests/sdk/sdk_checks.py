"""Assertions executed inside an isolated venv with the installed QRT wheel."""
from __future__ import annotations

import concurrent.futures
import json
import sys
import tempfile
from pathlib import Path

from qrt import (
    Circuit,
    EstimateResult,
    Policy,
    Pauli,
    QrtInvalidInput,
    QrtStorage,
    Runtime,
    SampleResult,
)
from qrt_providers import protocol as provider_protocol


def expect_raises(exception, fn):
    try:
        fn()
    except exception:
        return
    raise AssertionError(f"expected {exception.__name__}")


def main() -> int:
    assert provider_protocol.PROTOCOL_VERSION == 1
    rt = Runtime.local()
    bell = Circuit(2).h(0).cx(0, 1)
    sampled = rt.sample(
        bell.measure_all(),
        shots=10_000,
        seed=42,
        policy=Policy(mode="simulation", max_provider_cost_usd="0"),
    )
    assert isinstance(sampled, SampleResult)
    counts = sampled.counts
    assert sum(counts.values()) == 10_000, counts
    assert set(counts) <= {"00", "11"}, counts
    assert sampled.backend == "local-statevector"
    assert sampled.provenance.seed == 42
    assert sampled.provenance.input_hash
    assert sampled.provenance.plan_hash

    exact = rt.expect(bell, Pauli("ZZ"), seed=7)
    assert isinstance(exact, EstimateResult)
    assert exact.exact and abs(exact.value - 1.0) < 1e-12
    assert exact.stop_reason == "exact"

    adaptive = rt.expect(
        bell,
        Pauli("XX"),
        abs_error=0.05,
        confidence=0.9,
        max_shots=8192,
        seed=9,
    )
    assert not adaptive.exact
    assert adaptive.interval is not None
    lower, upper = adaptive.interval
    assert lower <= adaptive.value <= upper
    assert adaptive.stop_reason in {"target_reached", "max_shots_reached"}
    assert adaptive.provenance.backend == "local-statevector"

    fixed = rt.expect(bell, "ZZ", shots=512, confidence=0.9, seed=3)
    assert not fixed.exact
    assert fixed.stop_reason == "fixed_n"
    assert fixed.interval is not None

    expect_raises(QrtInvalidInput, lambda: rt.sample(Circuit(2).h(0), shots=10))
    expect_raises(QrtInvalidInput, lambda: Policy(mode="teleportation"))
    expect_raises(QrtInvalidInput, lambda: Pauli("Q"))
    expect_raises(QrtInvalidInput, lambda: Circuit(1).measure(0, 1))

    parameterized = Circuit.from_qasm(
        'OPENQASM 3.0; include "stdgates.inc";\n'
        "input float theta;\nqubit[1] q; bit[1] c;\n"
        "ry(theta) q[0]; c[0] = measure q[0];\n"
    )
    bound_sample = rt.sample(parameterized, shots=100, seed=5, parameters={"theta": 0.7})
    assert sum(bound_sample.counts.values()) == 100

    # N08: advanced noise backend through the same Rust core is explicit/opt-in.
    tools = Path(__file__).resolve().parent.parent.parent / ".venv-tools"
    if tools.exists():
        noisy = rt.sample(
            bell.measure_all(),
            shots=100,
            seed=4,
            policy=Policy(backend="local-aer-noise", allow_approximation=True),
            backend_options={"noise_model": "depolarizing", "p": "0.2"},
        )
        assert noisy.backend == "local-aer-noise"
        assert noisy.provenance.mode == "noisy_simulation"
        assert sum(noisy.counts.values()) == 100

    analysis = rt.analyze(bell)
    assert analysis["qubits"] == 2
    assert analysis["clifford"] is True
    backends = rt.backends()
    assert any(entry["id"] == "local-statevector" for entry in backends)

    version = rt.version()
    assert version["api_version"] == "1.0.0"
    assert version["cli_envelope_schema"] == "qrt-cli/1"
    assert version["http_envelope_schema"] == "qrt-server/1"
    features = rt.features()
    assert features["schema"] == "qrt-features/1"
    assert features["external_execution"]["enabled_by_default"] is False
    assert set(features) >= {
        "inputs",
        "methods",
        "backends",
        "providers",
        "jobs",
        "policy",
        "external_execution",
    }
    planned = rt.plan(bell.measure_all(), shots=128, seed=11)
    assert planned["plan_hash"]
    assert planned["explanation"]
    assert planned["plan"]["backend"].startswith("local-")
    policy_doc = features["policy"]
    assert policy_doc["schema_version"] == 2
    for objective in ("balanced", "max-performance", "min-cost", "max-accuracy", "custom"):
        assert objective in policy_doc["objectives"]
    for scope in ("local-only", "qpu-only"):
        assert scope in policy_doc["scopes"]
    assert "split" in policy_doc["allocations"]
    assert any(item["id"] == "local-aer-statevector" for item in features["optional_capabilities"])
    split_plan = rt.plan_split(bell.measure_all(), shots=100, split_shots=[40, 60], seed=11)
    assert split_plan["requested_shots"] == 100
    split_result = rt.run_split(bell.measure_all(), shots=100, split_shots=[40, 60], seed=11)
    assert split_result["pooled"]["observed_shots"] == 100
    assert len(split_result["qea_children"]) == 2

    policy_file = Path(tempfile.mkdtemp(prefix="qrt-sdk-policy-")) / "policy.json"
    policy_file.write_text(
        json.dumps(
            {
                "mode": "simulation",
                "backend_allowlist": [],
                "max_wall_seconds": 30,
                "max_memory_bytes": 1048576,
                "max_shots": 1000,
                "max_provider_cost_microusd": 0,
                "allow_approximation": False,
                "objective": "min-time",
            }
        ),
        encoding="utf-8",
    )
    loaded_policy = Policy.from_file(str(policy_file))
    assert loaded_policy.max_shots == 1000
    assert loaded_policy.objective == "min-time"
    assert loaded_policy.backend == "auto"

    def parallel_sample(seed_value: int) -> int:
        result = rt.sample(bell.measure_all(), shots=200, seed=seed_value)
        assert set(result.counts) <= {"00", "11"}
        return sum(result.counts.values())

    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        totals = list(pool.map(parallel_sample, [1, 2, 3, 4]))
    assert totals == [200, 200, 200, 200], totals

    expect_raises(QrtStorage, lambda: Runtime.local().submit(bell.measure_all()))
    store_path = Path(tempfile.mkdtemp(prefix="qrt-sdk-jobs-")) / "jobs.sqlite"
    durable = Runtime.with_store(str(store_path))
    job_id = durable.submit(bell, shots=64, seed=21, measure_all=True)
    assert isinstance(job_id, str) and job_id
    record = durable.wait_job(job_id, timeout_seconds=30)
    assert record["state"] == "succeeded", record
    assert record["result"]["result"]["counts"]["counts"]
    fetched = durable.job(job_id)
    assert fetched["id"] == job_id
    qea = durable.qea(job_id)
    assert qea["job_id"] == job_id
    assert qea["evidence"] == "actual_local"
    assert qea["provenance"]["contains_circuit_data"] is False
    assert qea["provenance"]["contains_secrets"] is False
    assert qea["record_id"] == qea["record_hash"]
    listed = durable.jobs(limit=10)
    assert any(item["id"] == job_id for item in listed)
    cancel_id = durable.submit(bell, shots=10, seed=22, measure_all=True)
    state = durable.cancel(cancel_id)
    assert state in {
        "cancellation_requested",
        "cancelled",
        "succeeded",
        "failed",
    }, state
    durable.close()

    root = Path(__file__).resolve().parent.parent.parent
    fixture = root / "tests" / "providers" / "fixtures" / "ibm_target_5q.json"
    if fixture.exists():
        with tempfile.TemporaryDirectory(prefix="qrt-sdk-provider-") as temp:
            config = Path(temp) / "providers.json"
            config.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "providers": [
                            {
                                "id": "ibm-quantum",
                                "enabled": True,
                                "offline_fixture": str(fixture),
                            }
                        ],
                    }
                ),
                encoding="utf-8",
            )
            provider_status = rt.provider_doctor("ibm-quantum", str(config))
            assert provider_status["state"] == "OFFLINE_CONTRACT_VERIFIED", provider_status
            assert provider_status["credential_present"] is False
            provider_qasm = (
                'OPENQASM 3.0; include "stdgates.inc";\n'
                "qubit[2] q; bit[2] c;\nh q[0]; cx q[0], q[1];\n"
                "c[0] = measure q[0]; c[1] = measure q[1];\n"
            )
            provider_plan = rt.provider_plan(
                provider_qasm,
                "ibm-quantum",
                str(fixture),
                str(config),
                shots=10,
                seed=1,
            )
            assert provider_plan["execution"] == "dry_run_no_auth_no_network"
            provider_offline = rt.provider_run_offline(
                provider_qasm,
                "ibm-quantum",
                str(fixture),
                str(config),
                shots=10,
                seed=1,
            )
            assert (
                provider_offline["offline_result"]["execution"]
                == "offline_fixture_simulation_not_hardware"
            )
            assert provider_offline["outcome"]["provenance"]["mode"] == "ideal_simulation"
    rt.close()
    print(
        json.dumps(
            {
                "ok": True,
                "checks": [
                    "sample",
                    "exact_expectation",
                    "adaptive_expectation",
                    "fixed_expectation",
                    "typed_errors",
                    "parameter_binding",
                    "analyze",
                    "backends",
                    "features-version-plan",
                    "policy-file",
                    "parallel-no-gil-deadlock",
                    "durable-jobs-submit-wait-cancel",
                    "provider-sdk-offline",
                    "provider-package-import",
                ],
                "python": sys.version.split()[0],
            }
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
