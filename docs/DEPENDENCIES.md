# Dependency and License Inventory

Pinned by `Cargo.lock` (committed) and `pyproject.toml` (maturin range).

## Direct runtime dependencies

| Crate | Version family | Purpose | License (upstream metadata) |
|---|---|---|---|
| `serde`, `serde_derive` | 1.0 | versioned payloads | MIT OR Apache-2.0 |
| `serde_json` | 1.0 | JSON contracts and evidence | MIT OR Apache-2.0 |
| `sha2` | 0.10 | SHA-256 program/plan/log hashes | MIT OR Apache-2.0 |
| `clap` | 4.5 | CLI parsing | MIT OR Apache-2.0 |
| `rusqlite` | 0.32 | durable local job ledger | MIT |
| `libsqlite3-sys` | 0.30 | bundled SQLite C library | MIT (SQLite public domain) |
| `pyo3` | 0.23 | optional Python extension | MIT OR Apache-2.0 |
| `maturin` (dev) | 1.16 tested | wheel build | MIT OR Apache-2.0 |

Transitive crates are listed by `cargo metadata` in the generated SBOM. No
upstream simulator source was copied.

## Advisory status

The dependency advisory database was not fetched in the final offline-oriented
local run. This is a disclosed limitation: no claim of a clean vulnerability scan
is made. Re-run with network access and a pinned advisory tool before any public
release.

## Native components

SQLite is compiled from the bundled `libsqlite3-sys` source. Python uses the
system interpreter's stable ABI at the tested version (wheel is version-specific
for CPython 3.13 on this host, not abi3).
