# Building Heyit

Use CPython 3.13 and Rust 1.85 with a native compiler. Run the commands below in a fresh checkout from the repository root. The output directory should contain only this build.

~~~sh
python -m pip install maturin==1.16.0 twine
python scripts/verify_release.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
maturin build --release --sdist --out rc-dist -i python
python -m twine check --strict "rc-dist/*"
python scripts/verify_release.py --dist rc-dist
python scripts/test_wheel.py rc-dist
~~~

To exercise an upgrade, append the previous compatible wheel path to the test_wheel.py command. For a public build use a clean runner with no personal profile paths. The local Windows artifacts were compiled from a neutral directory with Rust path remapping.

Use a separate environment for source installation. Run `python -m pip install --no-cache-dir rc-dist/heyit-0.1.1.tar.gz` and `python scripts/verify_release.py --installed`. For a joint check, install both candidate wheels and run the same command with `--joint`. No credentials or live hardware are needed.

## Owner setup

1. Review the candidate and repository license. Keep Apache-2.0 notices intact.
2. Create separate GitHub environments named `testpypi` and `pypi`. Require owner review, restrict deployment to reviewed version tags and disable bypass where available. Do not run publication until the environment gates have been verified.
3. Configure a [trusted publisher](https://docs.pypi.org/trusted-publishers/adding-a-publisher/) separately on each index. Use owner `alibertay`, repository `Heyit`, workflow `release.yml` and the corresponding environment name. On TestPyPI use a pending publisher if the project is new. No long-lived token is needed.
4. Follow SemVer. Keep workspace, binding and Python metadata, Cargo.lock and the changelog aligned. The recommended next tag is `v0.1.1`. Keep the compiler protocol and file format versions independent.

## Publication after explicit approval

1. Review the full diff, merge the approved commit and require green CI. Check the version against the existing index. Never overwrite 0.1.0.
2. With owner authorization, create and push the matching annotated tag on the reviewed commit. Run **Owner-approved publication** on that tag with `testpypi`. The workflow builds all native wheels and a fresh sdist. Check the 26 files and SHA256SUMS in the validated artifact before approving the deployment.
3. In an empty environment, run `python -m pip install --no-deps --only-binary=:all: --index-url https://test.pypi.org/simple/ heyit==0.1.1`, then `python -m pip check` and `python scripts/verify_release.py --installed`.
4. After a separate production decision, rerun the workflow on the same tag with `pypi`. It rebuilds the artifacts. Review the new manifest and approve the protected job. Only that job receives OIDC write permission. Inspect the index attestations and verify downloads against the production checksums.
5. Test `python -m pip install --only-binary=:all: heyit==0.1.1` in a clean environment. After both projects are available run `python -m pip install --only-binary=:all: heyit yalqun` and the joint example. With approval create a GitHub release on the same tag using the changelog and manifest.

If a check fails, leave publication blocked. For already published errors issue a corrected patch release. No crates.io publication is configured.

## Trusted publisher fields

| Field | TestPyPI | PyPI |
| --- | --- | --- |
| Project | heyit | heyit |
| Owner | alibertay | alibertay |
| Repository | Heyit | Heyit |
| Workflow filename | release.yml | release.yml |
| Environment | testpypi | pypi |

In GitHub Settings > Environments, create each environment and configure required reviewers and tag restrictions. In each index select Manage project > Publishing > Add a trusted publisher > GitHub. Use Account settings > Publishing for a pending publisher if no project exists there. Reviewers must verify the repository, tag, manifest and CI status before approval. A successful OIDC exchange and attestation on one index does not verify the other.

## Rust verification

For local development use `cargo add --path /path/to/Heyit/crates/heyit`. Run `cargo doc --no-deps -p heyit`, `cargo package --locked -p heyit` and `cargo publish --locked --dry-run -p heyit` in a clean tree. The index lookup returned 404 for heyit. This does not reserve the name.

The heyit facade exposes core, engine and sim. Its doctest executes a Bell circuit. The dependency order is qrt-core, qrt-sim, qrt-engine, heyit. Their exact versions are pinned. Packaging and dry run cannot resolve the unpublished qrt-core dependency yet. Python, CLI and distributed components are separate.

See [dependency review](THIRD_PARTY.md). Do not use registry installation instructions until the crates exist.
