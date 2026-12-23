# Heyit 0.1.1 compatibility

These are local release candidates. The public 0.1.0 wheel covers Windows x64 CPython 3.13 only.

| Platform | Standard CPython | Evidence |
| --- | --- | --- |
| Windows x86-64 | 3.9, 3.10, 3.11, 3.12, 3.13 | Native Windows tests |
| Linux x86-64, glibc 2.28+ | 3.9, 3.10, 3.11, 3.12, 3.13 | manylinux container, auditwheel and runtime tests |
| Linux ARM64, glibc 2.28+ | 3.9, 3.10, 3.11, 3.12, 3.13 | [Native wheel checks at ee7dafa](https://github.com/alibertay/Heyit/actions/runs/51442284633) |
| macOS Apple Silicon and Intel | 3.9–3.13 targeted | Intel 3.10 and 3.13 passed in the initial CI run. The remaining combinations require verification. |
| Windows ARM64 and musllinux | None claimed | Deferred until native runtime and dependency coverage exist |
| CPython 3.14 | Unsupported | PyO3 0.23.5 rejected the standard interpreter in a Linux build |
| Free-threaded Python | Unsupported | Requires a separate extension and thread-safety audit |

No built-only targets are claimed. The local Linux tests ran inside Docker on an x86-64 Windows host. They cover a glibc baseline, not every distribution. Full macOS coverage remains pending. The Windows host had build tools installed. The binary install tests restricted PATH to Python and Windows system directories. Python 3.9 from the standalone interpreter distribution required a base interpreter path without spaces for its venv launcher. The test environment and example database paths included spaces and Unicode.

## Local artifacts

| File | Bytes | Result |
| --- | ---: | --- |
| `heyit-0.1.1-cp310-cp310-manylinux_2_28_x86_64.whl` | 3,180,338 | Installed and tested |
| `heyit-0.1.1-cp310-cp310-win_amd64.whl` | 3,142,925 | Installed and tested |
| `heyit-0.1.1-cp311-cp311-manylinux_2_28_x86_64.whl` | 3,180,264 | Installed and tested |
| `heyit-0.1.1-cp311-cp311-win_amd64.whl` | 3,143,171 | Installed and tested |
| `heyit-0.1.1-cp312-cp312-manylinux_2_28_x86_64.whl` | 3,179,095 | Installed and tested |
| `heyit-0.1.1-cp312-cp312-win_amd64.whl` | 3,141,449 | Installed and tested |
| `heyit-0.1.1-cp313-cp313-manylinux_2_28_x86_64.whl` | 3,178,552 | Installed and tested |
| `heyit-0.1.1-cp313-cp313-win_amd64.whl` | 3,140,724 | Installed and tested |
| `heyit-0.1.1-cp39-cp39-manylinux_2_28_x86_64.whl` | 3,180,501 | Installed and tested |
| `heyit-0.1.1-cp39-cp39-win_amd64.whl` | 3,143,095 | Installed and tested |
| `heyit-0.1.1.tar.gz` | 514,857 | Extracted, built and tested |

Use [SHA256SUMS](SHA256SUMS) with the files from `rc-dist/`. Each wheel was tested for imports, examples, removal, reinstallation and joint execution. The source archive was extracted for native builds. The generated binaries were installed separately. No CUDA linkage is required.

### Native dependencies

Each Linux wheel passed `auditwheel show` for manylinux_2_28_x86_64. The versioned symbols come from the system C, math, threading, dynamic loader or GCC runtime libraries. Windows `dumpbin /dependents` showed the corresponding Python DLL, Windows APIs, universal CRT and Visual C++ runtime. No host-specific target CPU flag was set. Heyit guards optimized x86 paths through feature checks and retains the scalar path. The assembly kernel is x86-64 only. The Intel Mac import and execution checks exercised the Apple symbol binding.

Experimental cp39-abi3 Linux builds ran the joint example on 3.9 and 3.13. This limited test does not establish full NumPy, provider or platform parity. The local candidates use version-specific bindings. No optional extras are declared. Qiskit, GPU and provider tools stay outside the base install.
