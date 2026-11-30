# Local Release Engineering

QRT ships a **local release candidate** built from the working tree. The agent
does not publish, tag, upload or announce any artifact. A human owner must review
the checksum manifest and decide whether and where to distribute it.

## Build

```powershell
.\.venv-tools\Scripts\python.exe scripts\release\build_release.py
.\.venv-tools\Scripts\python.exe tests\release\verify_release.py
```

The builder uses only local files and local toolchains. It never reads provider
credentials or contacts a provider, cloud or paid service. Output is written
under `artifacts/release/` (gitignored).

## Artifacts

| Path | Purpose |
|---|---|
| `qrt.exe` | CPU-only release CLI |
| `qrtd.exe` | Coordinator/worker/supervisor binary |
| `qrt_runtime-0.1.0-cp313-cp313-win_amd64.whl` | PyO3 wheel (includes the `qrt_providers` Python bridge source) |
| `quantum-runtime-0.1.0-source.tar.gz` | Source archive (offline-rebuildable CPU CLI) |
| `qrt_gpu_bridge.zip` | Optional GPU/advanced/QIR Python bridge extra |
| `providers/qrt_providers_bridge.zip` | Optional IBM/Braket offline provider bridge extra |
| `launch-coordinator.ps1`, `launch-worker.ps1`, `launch-server.ps1` | PowerShell launchers |
| `launch-coordinator.cmd`, `launch-worker.cmd`, `launch-server.cmd` | Command Prompt launchers |
| `sbom.cdx.json`, `sbom.json` | CycloneDX and compact SBOMs |
| `LICENSE`, `NOTICE`, `SECURITY.md`, `README.md` | Distribution metadata |
| `RELEASE.md`, `DEPLOYMENT.md`, `LIMITATIONS.md` | Operator documentation |
| `SHA256SUMS`, `RELEASE_MANIFEST.json`, `RELEASE_NOTES.md` | Integrity and provenance |

The wheel has no Python runtime dependencies beyond CPython; the CPU CLI has no
CUDA, CuPy, Qiskit, provider SDK or credential requirement.

## Clean-room checks

The builder copies artifacts into fresh temporary directories and verifies:

- release binary version and Bell sampling, with working directory outside the
  repository and no repository path in `PATH`;
- `qrtd` and generated PowerShell/CMD launchers respond to `--help`;
- a missing provider configuration fails with a typed error, not success;
- a forced GPU request with no GPU bridge/Python fails closed with a typed error;
- the wheel installs in a fresh venv (`--no-index --no-deps`), `pip check` passes,
  the SDK samples Bell, type stubs are present, imports resolve under the venv,
  and the wheel contains no absolute development path;
- the source archive extracts to a fresh directory and builds the CPU CLI offline
  with `--locked --offline`;
- the provider bridge zip runs a credential-free doctor request with both the
  plain system interpreter and the pinned tools interpreter; no network is used;
- the GPU extra runs an actual local CuPy/CUDA Bell request when CUDA is present
  and reports the actual device label.

`tests/release/verify_release.py` independently recomputes every checksum,
validates the manifest hashes and tree hashes, and repeats the clean-room smokes.

## Checksum verification

```powershell
Get-Content artifacts\release\SHA256SUMS
Get-FileHash artifacts\release\qrt.exe -Algorithm SHA256
```

On Unix-like shells use `sha256sum -c SHA256SUMS` from the release directory.

## Optional extras and failure policy

The CPU build is the default and must remain usable without optional SDKs. If a
GPU, advanced-simulation, provider or live capability is requested and absent,
QRT returns a typed unavailable/configuration error. It never substitutes an
ideal CPU simulation for a requested hardware/GPU/provider backend and never
creates a cloud resource or charge.

IBM Quantum and AWS Braket extras are **offline conformance packages** only.
Live QPU certification remains owner-run and is not part of this release. See
`docs/PROVIDERS_ONBOARDING.md`.

## Known limitations

- Verified on Windows 11 x86_64 only; Linux/macOS packages were not executed.
- GPU verification is a real local RTX 4060/CuPy run; f32, multi-GPU, mid-kernel
  cancellation and VRAM-ceiling OOM are not verified.
- Provider work is offline fixture/SDK conformance; no hardware queue, price or
  fidelity is claimed.
- The source-archive smoke builds the CPU CLI, not every test profile.
- Windows stable Rust 1.85 lacks ASAN/UBSAN/libFuzzer/Miri; E04 documents the
  bounded fuzz/differential substitute and residual dependency advisories.
