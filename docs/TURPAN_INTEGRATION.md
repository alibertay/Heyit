# Turpan integration

The 0.1.3 candidate retains the local runtime policy and persistent Circuit builder. No desktop service, paid work, cloud provider or application format is required. Call Circuit.checkpoint for exact, bound ideal prefixes. Send the raw state and metadata separately. Keep the original source with each experiment for provenance. Follow [checkpoint_format](CHECKPOINT_FORMAT.md), [compiler](OPTIMIZATION_API.md) and [terminal channels](NOISE_SUPPORT.md).

Use Circuit.from_qasm2 and to_qasm2 for native OpenQASM 2. The existing from_qasm and to_qasm use the 3.0 subset. Indexed registers, register measurements, barriers, reset and bounded custom gates reuse the parser and IR. Declarations flatten in order. qelib1.inc is recognized by name without file access. CX and cu1 map to cx and cp. Export lowers swaps to three CX instructions. Unbound parameters, classical whole-register conditions, library extensions, arbitrary includes, U/u3 and full-language semantics are outside the 2.0 contract. Never silently translate a failed import.

On a CPython 3.13 host, run maturin build --release --locked -i python -o rc-dist/ecosystem. Install the exact local wheel in an isolated venv with pytest, NumPy and Qiskit. Run python -I tests/sdk/sdk_checks.py, python -I -m pytest tests/sdk/test_continuation.py and python -I examples/checkpoint_branch.py. Rust consumers use heyit::sim::checkpoint, heyit::core::qasm and heyit::engine::compiler. Test the workspace with cargo test --workspace --locked.

## Cost policy

heyit.inspection.choose_execution(depth, prefix, full_ns=..., restore_ns=..., mode="auto", margin=0.1) estimates saved time using prefix fraction times measured compute time less measured restore cost. Auto requires 10% headroom on the avoided work. Modes full and resume override that prediction. Compatibility checks still apply at execution. Use separate estimates for different storage devices and gate mixes.
