# ADR 0005 — Explicit OpenQASM 3 subset and rejection policy

Status: accepted, extensible through new ADRs.

## Context

Full OpenQASM 3 and QIR are large standards. Silently approximating unsupported
constructs would invalidate provenance and correctness. Dynamic indices, loops and
custom gate definitions also expand the trusted-input surface.

## Decision

Implement a bounded recursive-descent parser for the documented subset in
`docs/COMPATIBILITY.md`. Every unsupported construct fails with a line/column
diagnostic; no include file is read except the recognized `stdgates.inc` literal,
which is treated as a declaration-only marker. Expressions are ASTs evaluated
with finite checks, not code.

The exporter emits canonical `q`/`c` registers and supports a constant default
extension for `input` declarations; roundtrip tests compare semantic hashes.

## Alternatives

- Integrate a full third-party parser: licensing/semantics review and a large
  dependency were not justified for the required subset; could be revisited.
- Ignore unsupported statements: prohibited.
- Support arbitrary includes: path traversal and reproducibility risk.

## Reversal condition

Adopt a vetted parser or broaden the grammar only with a documented support
matrix, roundtrip/differential tests, bounded resource behavior and explicit
failure semantics.
