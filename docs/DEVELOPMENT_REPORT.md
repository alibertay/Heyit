# 0.1.2 local candidate

Build from this workspace with maturin build --release --locked -i python3.13 and cargo +1.95.0 package --workspace --locked --allow-dirty --offline --no-verify. Unpublished internal dependencies prevent separate registry-backed packaging. The seven archives are local artifacts. Cargo flagged a yanked locked dependency, so review the lock before publication.

On Windows CPython 3.13.18, install the wheel with NumPy, pytest and Qiskit 2.6.3. Run python -I -m pytest tests/sdk/test_continuation.py (4 passed) and python -I tests/sdk/sdk_checks.py (14 checks passed). The initial custom-gate formal name t collided with a builtin. The parser fix passed the Rust qasm2_studio regression and the rebuilt SDK tests.

Run python -I examples/checkpoint_branch.py. On Windows, 20 ten-wire trials produced medians of 766800 ns for 900 gates with checkpoint creation, 312350 ns for validation and 100 gates, 839700 ns for all 1000. Excludes disk and process startup. Each branched result matched complete evolution byte for byte. No QPU execution.

The Windows workspace regression run passed 504 Rust tests. Strict Clippy passed. CPython 3.13 wheels built on Windows and Ubuntu WSL.

## Binary inventory

Local files, SHA-256. Rebuilds may differ.

~~~text
dff58c0278925f55c000f043f31ceb6757331e8da3959eeea10123c7506af014  rc-dist/ecosystem/heyit-0.1.2-cp313-cp313-manylinux_2_39_x86_64.whl
8852b635583154b2ae71de7149c4f2918262c1f88dc542e8a3222e7a4a4d83a8  rc-dist/ecosystem/heyit-0.1.2-cp313-cp313-win_amd64.whl
b78fe1e45493b225008725f7e6fc3c83f6b98df231e0be0f186dd0405e4ae20e  target/package/heyit-0.1.2.crate
4593d8308c045fbd1ea540bf63e554641a56a18c674e620066f78eca2076a8cc  target/package/qrt-cli-0.1.2.crate
f67881701101d0d440cc3c88006396b31fe990202422421771c6f3f1c5faaed8  target/package/qrt-core-0.1.2.crate
bff2d4732ae85cd7a03c2d3dc4f575e92b35cd50c0cb5097fb1b9305cc92e15c  target/package/qrt-distributed-0.1.2.crate
e76f1090d452c7e3a3dca8a702cb1be25fbc06dbcb052fb29acefcfcac3d8c95  target/package/qrt-engine-0.1.2.crate
fc8d4c88fd350b2a2c5eeea3fca3cd8c50c1d883f495e2e8d28a803583105d69  target/package/qrt-python-0.1.2.crate
1bde1e47393100660573b66ae760c137b9b3170ffea436f34b271cfe8a4d4d12  target/package/qrt-sim-0.1.2.crate
~~~
