# Heyit

[![PyPI](https://img.shields.io/pypi/v/heyit)](https://pypi.org/project/heyit/)
[![Candidate CPython](https://img.shields.io/badge/candidate_CPython-3.9–3.13-blue)](PLATFORM_SUPPORT.md)
[![Candidate checks](https://github.com/alibertay/Heyit/actions/workflows/python-release.yml/badge.svg)](https://github.com/alibertay/Heyit/actions/workflows/python-release.yml)
[![Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

Run a circuit on a local CPU, inspect the execution plan and export amplitudes for later analysis. Heyit shares the Rust runtime across Python, the QRT command line and a local service. The default simulation needs no cloud credentials.

## Install

~~~sh
python -m pip install --only-binary=:all: heyit
~~~

| Distribution | Prebuilt targets |
| --- | --- |
| PyPI 0.1.0 | Windows x86-64, CPython 3.13 |
| Local 0.1.1 candidate | See [tested files and platforms](PLATFORM_SUPPORT.md) |
| [Native CI](https://github.com/alibertay/Heyit/actions/runs/51442284633) | Linux ARM64 passed on CPython 3.9–3.13. macOS validation is incomplete. |

Binary installation requires a matching wheel. Source builds need Rust, Cargo and a native compiler. The legacy import name qrt remains supported.

## Quick start

~~~python
from heyit import Circuit, Runtime

bell = Circuit(2).h(0).cx(0, 1)
counts = Runtime.local().sample(bell.measure_all(), shots=256, seed=42).counts
assert set(counts) == {"00", "11"}
print(counts)
~~~

The Bell circuit produces only matching bits. The seed controls the sample sequence. In the candidate, call `bell.statevector()` before measurement to retrieve an owned list of Python complex numbers. Bit *k* of an amplitude index represents qubit *k*.

[Quickstart](examples/quickstart.py) · [Bell state](examples/bell_state.py) · [Ghz state](examples/ghz_state.py) · [Backend selection](examples/backend_selection.py) · [Local simulation](examples/local_simulation.py) · [Parameter sweep](examples/parameter_sweep.py) · [Execution plan](examples/execution_plan.py)

## Architecture and limits

The circuit IR validates gates and parameters. The planner applies policy before the engine dispatches to an eligible backend. The CPU simulator checks available instruction sets at runtime. Classical sampling and exact amplitudes have different memory costs. State export accepts only bound unitary circuits up to 20 qubits. GPU and provider workers require separate configuration.

[Runtime guide](RUNTIME_GUIDE.md) · [Python API](docs/SDK.md)

## Performance

On the development Windows x64 machine with CPython 3.13, exporting a two-qubit Bell vector took about 0.85 microseconds per call (median of seven batches of 1,000 calls, excluding circuit creation). This tiny example measures binding overhead as well as simulation. It does not predict larger workloads.

## Development

Use Rust 1.85 and CPython 3.13 for the reference build. Run `cargo test --workspace --locked` at the root. Follow [build and verification instructions](PUBLISHING.md) for an isolated wheel install. See [contributing](CONTRIBUTING.md), [support](SUPPORT.md) and the [documentation index](docs/INDEX.md).

## Related projects

[YalqunDB](https://github.com/alibertay/YalqunDB) provides optional storage and analysis for exported states. The [joint example](examples/heyit_yalqun.py) needs both 0.1.1 candidates. Run `python examples/heyit_yalqun.py` to check Bell and GHZ states, relative phase, qubit ordering and persistent conditional values against NumPy. Neither base package depends on the other.

## License

[Apache-2.0](LICENSE)

## Dedication

Dedicated to Abdurehim Heyit.

Didim zancir turar, didi boynumda.
Didim ölüm bardur, didi yolumda.
Didim bilazükçu? Didi qolumda.
Didim qorqarmusan? U didi yaq-yaq.
