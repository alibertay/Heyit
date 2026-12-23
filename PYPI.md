# Heyit

Build quantum circuits and run local simulations with the Rust-backed Heyit runtime. Existing applications can continue to import qrt.

~~~sh
python -m pip install heyit
~~~

~~~python
from heyit import Circuit

circuit = Circuit(2)
print(circuit.num_qubits)
~~~

Source builds require Rust, Cargo and a native compiler toolchain.
See the [project documentation](https://github.com/alibertay/Heyit) for more examples.
