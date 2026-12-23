# Heyit

Build circuits, plan execution and sample locally on CPU. The Python API uses the same Rust simulator as the QRT CLI. No provider account, CUDA or Qiskit installation is needed for this example.

## Install

~~~sh
python -m pip install heyit
~~~

The first release provides a Windows x86-64 CPython 3.13 wheel. Check the release files for additional targets. Use `--only-binary=:all:` to require a prebuilt wheel. Source installations require Rust, Cargo and a platform C toolchain. The current binding targets standard CPython 3.9–3.13. Python 3.14 and free-threaded builds are unverified.

## Try it

~~~python
from heyit import Circuit, Runtime

bell = Circuit(2).h(0).cx(0, 1)
counts = Runtime.local().sample(bell.measure_all(), shots=256, seed=42).counts
assert set(counts) == {"00", "11"}
print(counts)
~~~

Use Circuit.statevector() before measurement for an owned complex vector of up to 20 qubits. Existing qrt imports remain available.

This experimental 0.x API may evolve. Test against your own workload before relying on it.

[Documentation](https://github.com/alibertay/Heyit#readme) · [Examples](https://github.com/alibertay/Heyit/tree/main/examples) · [Source](https://github.com/alibertay/Heyit) · [Issues](https://github.com/alibertay/Heyit/issues)

License information — Apache-2.0

Dedicated to Abdurehim Heyit.
