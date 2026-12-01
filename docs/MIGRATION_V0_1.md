# Migration from QRT v0.1.0

The v2 tree keeps the v0.1.0 local contracts and adds new commands, schemas and
an opt-in multi-user HTTP mode. Existing local workflows continue to work; no
QASM rewrite or database rebuild is required.

## Compatibility guarantees

| Surface | v0.1.0 | v2 |
|---|---|---|
| IR schema | `IR_VERSION = 1` | unchanged `IR_VERSION = 1`; unknown fields still rejected |
| Result schema | 1 | unchanged |
| Lifecycle/plan/capability schemas | 1 | unchanged or additive fields |
| Durable SQLite store | schema 1 | schema 1; existing `.qrt/jobs.sqlite` opens directly |
| CLI JSON envelope | `qrt-cli/1` | same envelope; new `data` commands are additive |
| Python package | `qrt-runtime` wheel | same import path `qrt`; new methods are additive |
| QASM | v0.1 subset | superset: `cp`, general QFT helpers, bounded loops, custom gates |
| HTTP loopback service | single-user | same default; multi-user TLS is opt-in |

Historical result/QASM fixtures are still loaded by `tests/tooling/f05_compat.py`
and `cargo test --workspace`.

## What changed for users

- New `qrt version` and `qrt features` commands, `GET /v1/version` and
  `GET /v1/features`, and `Runtime.version()` / `Runtime.features()` in Python.
- `--policy PATH` on `plan`/`run`/`estimate` and `Policy.from_file()` in Python.
  Policy schema `2` adds `balanced`, `max-performance`, `min-cost`,
  `max-accuracy` and `custom` objectives plus allocation/scope axes. Legacy
  `min_time`/`min_cost` documents remain accepted; CLI flags accept hyphen and
  underscore forms.
- Python planning (`Runtime.plan`) and durable jobs (`submit`, `wait_job`, `job`,
  `jobs`, `cancel`) are available; jobs require `Runtime.with_store(path)`.
- Offline provider discovery/plan/run is available without credentials. Live
  submission remains dry-run unless explicitly armed by an owner authorization.
- Non-loopback HTTP is still refused by default. It now requires TLS, an auth
  config and `--allow-remote`; without all three the process exits with a typed
  security error. Loopback single-user mode is unchanged (optionally
  `QRT_SERVER_TOKEN`).
- HTTP now emits typed envelopes with `qrt-server/1` and can run in multi-user
  TLS mode with tenant ownership, quotas, token rotation and replay protection.
  See [`HTTP_SERVICE.md`](HTTP_SERVICE.md).

## Upgrade steps

1. Build or install the v2 binary/wheel as in [`QUICKSTART.md`](QUICKSTART.md).
2. Keep the existing store path (`.qrt/jobs.sqlite` or `--store`); no migration
   command is needed. The store validates schema version 1 and fails closed on an
   unknown version.
3. Re-run `qrt doctor` and `qrt features`; compare the provider/GPU status to your
   actual local installation.
4. If you use the HTTP service, remain on loopback unless you have provisioned
   TLS keys and an auth config from
   `python scripts/security/make_auth_token.py`.
5. Re-run your own QASM/result fixtures. Unsupported QASM/QIR constructs still
   return typed `unsupported`/`invalid_input` errors rather than being ignored.

## Removed or deprecated behavior

None of the v0.1.0 local CLI commands or Python types were removed. The old
single-user server remains the default. Features that were only described in
v0.1.0 documentation as future work (TLS, live providers, GPU certification) are
still not silently enabled; they now have explicit typed paths and separate
evidence.
