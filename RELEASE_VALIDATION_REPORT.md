# Heyit release validation · 0.1.1

**Unpublished candidate.** The recommended patch preserves prior imports and adds a bounded, owned statevector export. The 0.1.0 index files are unchanged. Code was pushed to main. No tag, deployment, account change or package publication took place. See [hosted checks at ee7dafa](https://github.com/alibertay/Heyit/actions/runs/51442284633) and [follow-up evidence](RELEASE_PROGRESS.md).

## Decision by distribution

| Target | Decision | Reason |
| --- | --- | --- |
| Heyit PyPI | Hold for hosted validation | Windows and Linux x86-64 passed. Require complete Mac coverage, artifact validation and protected approval. |
| YalqunDB PyPI | Hold for license decision and hosted validation | Same native coverage gap. No explicit repository license was found or added. |
| Heyit crates.io | Blocked | No crate named heyit. The qrt-core dry run passed, but qrt-engine packaging rejected unversioned path dependencies. Plan a facade and dependency publication order before offering cargo add heyit. |
| YalqunDB crates.io | Blocked | cargo package verified the local crate. The existing publish=false setting blocks the dry run. Resolve licensing and establish the minimum Rust version before changing that guard. |

The crates.io sparse index returned HTTP 404 for both desired names. The registry API returned 403. Availability is unconfirmed and neither name is reserved. Rust 1.85 was tested. Heyit declares this version. YalqunDB has no verified lower bound. The existing feature model keeps Python bindings separate from ordinary Rust use.

## Results

- Windows Rust baseline and candidate each passed 501 tests with `cargo test --workspace --locked`. Formatting and Clippy passed. No host-specific CPU optimizations were requested.
- The installed SDK passed all 14 reported checks including planning, typed errors, cancellation, parameter binding and offline provider fixtures with the existing local tooling. A clean CPU environment ran all seven new examples. Qiskit input also ran with 2.6.3. CLI output was `qrt 0.1.1`. The extension still reports five PyO3 conversion deprecation warnings. No live credentials were needed.
- The old Windows 3.13 packages upgraded to the candidates. The five Windows and five Linux interpreter environments ran installed-wheel examples and passed dependency, removal, reinstallation and joint checks. Rust and compiler directories were excluded from the Windows installer PATH. Binary-only pip was used throughout the wheel checks.
- The integration compared NumPy complex128 amplitudes and all four Z probabilities, checked an asymmetric qubit-order probe, overwrote the input buffer after insertion, updated a second record and reopened both rows. The conditional expectation was 15 before and after reopening.
- Source installations were exercised with isolated pip builds and fresh extracted archives. Final wheels were built from the extracted archives. Windows release builds used 16 codegen units, LTO disabled and Rust path remapping. Linux builds used the manylinux 2.28 x86-64 container. Checksums describe these exact local files. CI rebuilds may differ.
- All 11 files passed strict Twine checks, archive inspection and metadata consistency checks. Both introductory code snippets executed successfully. The README and package description rendered with readme-renderer. Actionlint accepted the three release-related workflows. Initial local checks preceded the GitHub runs.
- CPython 3.14 failed the PyO3 version check on Linux. The metadata now excludes it. The stable ABI trial remains experimental. [Platform matrix and sizes](PLATFORM_SUPPORT.md) · [Checksums](SHA256SUMS)

## Hygiene and limitations

The initial history had 19 commits. A pattern scan identified personal or absolute paths in 74 historical file names, including harness state and benchmark reports. Token-shaped matches were confined to three provider and security test files and appeared to be fixtures. Keep these reports under review before widening distribution. The existing CLI and Python releases use different distribution and import names. Stale wheel globs were corrected in build scripts, tests and guides. The Apple assembly declaration now explicitly links the symbol emitted by the shared assembly.

The scan examined Git objects reachable from local refs for common token formats, key markers, personal paths, database and executable signatures. It cannot rule out all secrets. No live credential exposure was confirmed. The original Windows 0.1.0 extension contains a local user profile path. The new Windows extensions were checked for that profile string after rebuilding. No private values are reproduced here. Existing history and release files were preserved. Tracked notes and historical machine-generated evidence were retained. They are excluded from the Python artifacts.

The initial hosted matrix passed the Linux x86-64 and ARM64 wheel checks. Trusted publication has not run. The current directory holds 10 wheels and one source archive per project. Publication requires all 25 wheels and the archive for each project. Windows ARM64, musllinux, free-threaded Python, native Mac runtime behavior and live provider execution remain outside the verified claims.

## Owner actions and exact procedure

1. Review the diff, retained historical notes and release scope. Confirm the Apache-2.0 notices.
2. Follow [PUBLISHING.md](PUBLISHING.md) to configure both protected environments and issuer mappings. Keep any account-wide legacy token out of CI.
3. Review main and authorize the version tag separately. Run the native matrix, resolve failures and review all artifacts. Dispatch TestPyPI first. Require a separate production decision and verify the final hashes and imports.
4. Keep Rust publication independent. Neither crate target is ready.

## Files changed or added in the initial candidate

- `.github/ISSUE_TEMPLATE/bug.md`
- `.github/ISSUE_TEMPLATE/feature.md`
- `.github/pull_request_template.md`
- `.github/workflows/python-release.yml`
- `.github/workflows/release.yml`
- `.github/workflows/security.yml`
- `.gitignore`
- `CHANGELOG.md`
- `Cargo.lock`
- `Cargo.toml`
- `PLATFORM_SUPPORT.md`
- `PUBLISHING.md`
- `PYPI.md`
- `README.md`
- `RELEASE_CHECKLIST.md`
- `RELEASE_PROGRESS.md`
- `RELEASE_VALIDATION_REPORT.md`
- `RUNTIME_GUIDE.md`
- `SHA256SUMS`
- `SUPPORT.md`
- `crates/qrt-python/src/python.rs`
- `crates/qrt-sim/src/asm_kernel.rs`
- `docs/BUILD.md`
- `docs/EXAMPLES.md`
- `docs/HANDOFF.md`
- `docs/INDEX.md`
- `docs/MIGRATION_V0_1.md`
- `docs/QUICKSTART.md`
- `docs/SDK.md`
- `examples/backend_selection.py`
- `examples/bell_state.py`
- `examples/execution_plan.py`
- `examples/ghz_state.py`
- `examples/heyit_yalqun.py`
- `examples/local_simulation.py`
- `examples/parameter_sweep.py`
- `examples/qiskit_input.py`
- `examples/quickstart.py`
- `pyproject.toml`
- `python/heyit/__init__.py`
- `python/heyit/py.typed`
- `python/qrt/__init__.pyi`
- `scripts/package_providers.py`
- `scripts/package_release.py`
- `scripts/public_examples.txt`
- `scripts/release/build_release.py`
- `scripts/security/generate_sbom.py`
- `scripts/test_wheel.py`
- `scripts/verify_release.py`
- `tests/hr2/hr2_clean_room.py`
- `tests/sdk/test_sdk.py`

The ignored `rc-dist/` directory holds the local files. Local auditwheel, DLL and test summaries are under `artifacts/release/validation-0.1.1/`. [Task status](RELEASE_CHECKLIST.md) · [Progress](RELEASE_PROGRESS.md)
