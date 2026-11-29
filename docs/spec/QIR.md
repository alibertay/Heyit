# QIR Ingestion (Supported Subset)

QRT imports a deliberately small, static QIR Base-style subset using the pinned
PyQIR parser (`pyqir` 0.12.8 here), which verifies `.ll` and `.bc` modules. QIR is
never executed, JIT-compiled, or allowed to call host code.

## Supported

- One entry point with a single basic block and `ret void`.
- Static qubit/result pointers encoded as `ptr null` or
  `ptr inttoptr (i64 N to ptr)`.
- `__quantum__qis__h/x/y/z/s/s__adj/t/t__adj__body` single-qubit gates.
- `__quantum__qis__rx/ry/rz__body` with a finite double literal.
- `__quantum__qis__cnot/cx/cz/swap__body` two-qubit gates.
- `__quantum__qis__mz__body` measurement into a result pointer.
- `__quantum__rt__initialize` (ignored) and `__quantum__rt__result_record_output`
  labels in order. If no record-output calls exist, results are emitted in index
  order.
- Required qubit/result counts from the entry-point attributes; out-of-range
  indices are rejected.

## Explicitly rejected

- Dynamic qubit/result allocation/release, arrays, strings, read_result calls.
- CCX/CCZ/CY/RXX/RYY/RZZ/MRESETZ/reset intrinsics in this importer (not yet lowered).
- Branches, loops, switches, phi/select, alloca/load/store, indirect/maytail
  calls, multiple entry points, unknown LLVM or QIR calls.
- Non-static pointers, negative/out-of-range indices, non-finite angles,
  malformed/bitcode verification failures.

## CLI

```bash
qrt analyze program.ll --qir --json
qrt run program.bc --qir --shots 1000 --seed 42 --json
qrt plan program.ll --qir --shots 1000
```

The bridge is optional. It requires the pinned tools Python (set
`QRT_QIR_PYTHON`/`QRT_TOOLS_PYTHON`) and `python/qrt_qir/qir_import.py` (or
`QRT_QIR_IMPORTER`). Missing tooling returns a typed unsupported error. There is
no full QIR claim and no arbitrary includes/host code.
