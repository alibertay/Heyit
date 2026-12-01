# Heyit Quickstart

Heyit - Smart Quantum Runtime - is a provider-neutral, local-first runtime. It
unifies local CPU/GPU/simulator execution with explicitly authorized cloud and
hardware providers, with Smart Quantum Routing as the primary differentiator. The default path is local CPU simulation
with a zero provider-spend cap; it does not contact a provider, read credentials
or require an account.

## 1. Build

```bash
cargo build --release -p qrt-cli
```

The binary is `target/release/qrt` (`target\release\qrt.exe` on Windows). The
examples below use `qrt` on `PATH`; replace it with the built path if needed.

## 2. Check the environment

<!-- qrt-check: run -->
```bash
qrt version
qrt doctor
qrt features
```

`version` is the stable API/IR version contract. `doctor` reports the sanitized
local environment. `features` is the canonical discovery document shared by the
CLI, HTTP service and Python SDK.

## 3. Run a Bell circuit

<!-- qrt-check: run -->
```bash
qrt analyze examples/bell.qasm
qrt plan examples/bell.qasm --shots 1000 --seed 42
qrt run examples/bell.qasm --shots 1000 --seed 42
```

Expected outcomes are only `00` and `11` (both approximately half). `plan` is
read-only. Runs use a durable job store under `.qrt/jobs.sqlite` unless
`--no-store` or `QRT_STORE` is set.

## 4. Typed JSON and errors

<!-- qrt-check: run -->
```bash
qrt --json version
qrt --json analyze examples/bell.qasm
```

Successful CLI JSON uses `{"ok":true,"schema":"qrt-cli/1","data":...}` and
errors use `{"ok":false,"schema":"qrt-cli/1","error":{...}}` with the documented
exit code (`2` invalid input, `3` unsupported, `4` budget, `8` backend
unavailable, `11` security, and so on).

## 5. Estimate an observable

<!-- qrt-check: run -->
```bash
qrt estimate examples/bell_preparation.qasm --observable ZZ
qrt estimate examples/bell_preparation.qasm --observable ZZ --abs-error 0.05 --confidence 0.95 --max-shots 2000 --seed 7
```

## 6. Python SDK

Install the wheel in an isolated environment:

```bash
python -m pip install "maturin>=1.7,<2"
python -m maturin build --release --out dist
python -m pip install --force-reinstall dist/qrt_runtime-*.whl
```

Then use the same core from Python:

```python
from qrt import Circuit, Policy, Runtime

runtime = Runtime.local()
bell = Circuit(2).h(0).cx(0, 1).measure_all()
result = runtime.sample(bell, shots=1000, seed=42, policy=Policy())
print(result.counts, result.provenance.plan_hash)
print(runtime.features()["external_execution"])
```

Typed exceptions are subclasses of `QrtError`. Native execution releases the GIL
and no Python lock is held by the Rust core.

## 7. Local HTTP service

```bash
qrt serve --listen 127.0.0.1:8080
```

The default is a bounded loopback single-user service. Multi-user TLS, tenant
isolation, quotas and replay protection are documented in
[`HTTP_SERVICE.md`](HTTP_SERVICE.md); non-loopback binding fails closed unless
TLS, auth configuration and `--allow-remote` are all supplied.
