# Build and Verification

## Toolchain

Pinned channel: stable Rust (tested 1.85.0) with rustfmt/clippy; Python >= 3.9
for the optional SDK (tested 3.13.1). See `rust-toolchain.toml` and
`docs/COMPATIBILITY.md`.

## CPU build

```bash
cargo build -p qrt-cli
cargo build --release -p qrt-cli
cargo test --workspace
cargo clippy --workspace --exclude qrt-python --all-targets -- -D warnings
cargo check -p qrt-python
```

CPU-only and scalar fallback:

```bash
cargo build -p qrt-cli --no-default-features
cargo test -p qrt-sim --no-default-features
```

No CUDA, provider SDK, Python or network is required after dependencies are
cached. `Cargo.lock` is committed.

## Python wheel

```bash
python -m pip install "maturin>=1.7,<2"
python -m maturin build --release --out dist
python -m pip install dist/qrt_runtime-*.whl
python tests/sdk/test_sdk.py
```

The default workspace build of `qrt-python` does not enable PyO3; maturin supplies
the `python` feature.

## Harness

```bash
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py next
python harness/run.py check --task H01
python harness/run.py verify --profile quick
python harness/run.py verify --profile full
python harness/run.py verify --profile release
python harness/run.py report
python harness/run.py resume
```

Extra profiles: `oracle`, `security`, `e2e`, `distributed`, `provider-contract`,
`gpu`, `bench`, `python`, `packaging`. Profiles and timeouts are in
`harness/config.json`.

Evidence is written under `artifacts/runs/<run-id>/`; the ledger is
`harness/tasks.json`; the human status is `docs/STATUS.md`. The harness never
marks a skip as a pass and never claims hardware verification for mocks.

## Release packaging

```bash
python scripts/package_release.py
```

Produces `artifacts/release/` with the CPU binary, wheel, checksums, SBOM and
license material, and performs a local clean-room smoke test. It does not publish.

## Reproducibility

Record UTC, OS/arch, rustc/cargo/Python versions, seed set, command, timeout,
exit code, duration, tree/commit hash and log hash. Use release builds for
reported benchmark numbers; debug tests are correctness evidence only. GPU and
provider timings are separate and were not available.
