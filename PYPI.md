# Heyit

Build circuits, plan execution and sample locally on CPU. The Python API uses the same Rust simulator as the QRT CLI. No provider account, CUDA or Qiskit installation is needed for this example.

## Install

~~~sh
python -m pip install heyit
~~~

The first release provides a Windows x86-64 CPython 3.13 wheel. Check the release files for additional targets. Use `--only-binary=:all:` to require a prebuilt wheel. Source installations require Rust, Cargo and a platform C toolchain. The current binding targets standard CPython 3.9–3.13. Python 3.14 and free-threaded builds are excluded. The native wheel targets are Windows x64, Linux x64 and ARM64 with glibc 2.28+, and macOS Intel and Apple Silicon. See the [platform evidence](https://github.com/alibertay/Heyit/blob/main/PLATFORM_SUPPORT.md) before choosing a build.

## Try it

~~~python
from heyit import Circuit, Runtime

bell = Circuit(2).h(0).cx(0, 1)
counts = Runtime.local().sample(bell.measure_all(), shots=256, seed=42).counts
assert set(counts) == {"00", "11"}
print(counts)
~~~

Use Circuit.statevector() before measurement for an owned complex vector of up to 20 qubits. Existing qrt imports remain available.

The planner selects an eligible backend under the requested policy. The local CPU simulator stores complex amplitudes, so full state memory grows exponentially. A two-qubit export on the Windows reference machine took about 0.85 microseconds per call across seven batches of 1,000 calls. These measurements depend on the workload.

## Reuse a state across projects

With both 0.1.1 packages installed, run the [joint example](https://github.com/alibertay/Heyit/blob/main/examples/heyit_yalqun.py) with Python. It stores Bell and GHZ amplitudes and queries them again after reopening the database. [YalqunDB](https://github.com/alibertay/YalqunDB) is optional. To contribute, include a test and follow the [development guide](https://github.com/alibertay/Heyit/blob/main/CONTRIBUTING.md).

This experimental 0.x API may evolve. Test against your own workload before relying on it.

[Documentation](https://github.com/alibertay/Heyit#readme) · [Examples](https://github.com/alibertay/Heyit/tree/main/examples) · [Source](https://github.com/alibertay/Heyit) · [Issues](https://github.com/alibertay/Heyit/issues)

License information — Apache-2.0

Dedicated to Abdurehim Heyit.
