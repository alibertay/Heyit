# Heyit 0.1.3 verification

The previous 0.1.2 baseline supported unseeded unitary continuation. See CHECKPOINT_FORMAT.md, NOISE_SUPPORT.md, OPTIMIZATION_API.md and TURPAN_INTEGRATION.md for 0.1.3. There is no change to provider authorization.

Windows x64 CPython 3.13.18. cargo test --workspace --locked --no-fail-fast passed 505 tests, including offline fixtures. cargo clippy --workspace --all-targets --locked -- -D warnings passed. Build with maturin build --release --locked -i python3.13. In an isolated environment install the local wheel with pytest, NumPy and Qiskit. Run python -I -m pytest tests/sdk/test_continuation.py tests/sdk/test_trajectory.py (9 passed) and python -I tests/sdk/sdk_checks.py (14 checks passed). The SDK tests exercise 32 seeds, wrong configuration, measurement history, reset, conditional gates, stochastic Pauli errors, budget admission, QASM2 and logical output permutations.

The companion Turpan scripts/checkpoint_cost.py samples sizes up to 24 wires. Raw per-call nanoseconds separate validation, load, execution, serialization, header and Python copy. The 1000-gate restart case applied 100 operations and skipped 900 with changed operation 950. Allocation admission is not peak RSS. Disk latency can exceed saved compute time. No GPU or paid run.

Cargo +1.95.0 package --workspace --locked --allow-dirty --offline --no-verify created local archives. Internal releases are unpublished. Cargo warned that locked serde 1.0.229 is yanked. Review the dependency before any release.

## Binary inventory

Local files, SHA-256. Rebuilds may differ.

~~~text
2f6d77284de612e0ed29a869449e047cc6ae7892b7e1a0e727b859660a640378  rc-dist/ecosystem/heyit-0.1.3-cp313-cp313-manylinux_2_39_x86_64.whl
365944e3499527395b9560142a2104eb6f562cb3bb7ca905161c51776bfb0e32  rc-dist/ecosystem/heyit-0.1.3-cp313-cp313-win_amd64.whl
56dfd8aadc71b714f2361a3e4f54b6905b0c86e3b76c262e8bd92023475a2231  target/package/heyit-0.1.3.crate
2149d22c0d6ead864ef0d7559e97880a6d54b832a0811188af354bebce78dd6b  target/package/qrt-cli-0.1.3.crate
15ae4f1151e5ca9fa247df62d5cabfc2acbc1d3877f93040bbad6ea6e55bcfe1  target/package/qrt-core-0.1.3.crate
687e1b067526de0ea56d832322eb667dbb557ea4378d3d13bd895a669603e6a3  target/package/qrt-distributed-0.1.3.crate
c67f6540110efea4389f51ff7799b92dcf1efb86c8994f04be804c1bac6ef7d6  target/package/qrt-engine-0.1.3.crate
f357587da38eeab07d22a9d7c18038d19c6889b5b9783fb74f241f9f1fa8eff8  target/package/qrt-python-0.1.3.crate
bc21bba4451e6dc4da06e8f9a64dedba3524050d83887c1f4ec14f253a50c230  target/package/qrt-sim-0.1.3.crate
~~~
