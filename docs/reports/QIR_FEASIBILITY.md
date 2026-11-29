# QIR Ingestion Feasibility

Status: research only, **DEFERRED_EXPERIMENTAL**; no QIR claim.

## Findings

- Full QIR includes LLVM IR, runtime calls, dynamic classical control and external
  function semantics far beyond QRT's v1 typed IR.
- A vetted QIR parser/toolchain would add a large dependency and a security surface;
  arbitrary LLVM modules must not be executed or JIT-compiled.
- A narrow import experiment could accept only static circuits with a declared
  qubit/result ABI, a closed intrinsic subset (`h`, `cx`, etc.), no loops,
  pointers, measurements into unsupported types or runtime calls, and explicit
  rejection diagnostics otherwise.

## Decision

No QIR importer is implemented in v1. The supported OpenQASM subset is the stable
front end. A future experiment must pin tooling/revisions, document the exact
subset, preserve a semantic hash, and fail closed on anything outside it. There is
no full QIR compatibility claim.

## Reversal condition

Implement a feature-flagged importer only when a concrete pinned QIR fixture set
can be validated without arbitrary code execution and with roundtrip/cross-check
tests against the typed IR.
