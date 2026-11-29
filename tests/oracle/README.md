# Independent Oracle

`oracle.py` is an independently implemented NumPy state-vector simulator. It does
not import the Rust kernel. It generates a deterministic corpus of special and
random circuits, asks the CLI's internal batch driver for state vectors, and
compares amplitudes after phase alignment.

Run:

```bash
python tests/oracle/oracle.py --count 100 --seed 20261128 --cli target/debug/qrt
python tests/oracle/oracle.py --count 1000 --seed 20261128 --cli target/debug/qrt
```

Thresholds are published in the JSON report: phase-aligned L2 <= 1e-9 and max
component <= 1e-9 for these small f64 circuits. QFT fixtures are compared against
an independently constructed DFT matrix, not only against the Rust kernel.

Qiskit is optional and not installed in this environment. The report records it
as `blocked`; a missing optional dependency is never reported as a pass. The
NumPy oracle is the mandatory independent differential check.
