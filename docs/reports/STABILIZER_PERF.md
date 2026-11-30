# Stabilizer Tableau and Sampling Performance (N04)

Status: **measured and passing** on 2026-11-29, including 100/500/1000-qubit
tractable cases, Stim parity, non-Clifford rejection and the retained
pre-optimization baseline.

Raw evidence: `artifacts/reports/stabilizer_perf.json`
(baseline retained in `stabilizer_baseline_before_n04` inside the same file).

Reproduce:

```powershell
.\.venv-tools\Scripts\python.exe tests\bench\stabilizer_perf.py
cargo test -p qrt-sim
cargo test -p qrt-sim --no-default-features
cargo clippy -p qrt-sim --all-targets -- -D warnings
```

## Implementation changes retained

Profiling of GHZ sampling showed two costs dominating: repeated boolean-row
updates per gate and full per-shot circuit replay before terminal measurement.

1. **Packed tableau storage.** The old `Vec<bool>` rows were replaced by packed
   `u64` Pauli rows plus phase bits. Gate conjugation and row sums are now
   word-parallel over `ceil(n/64)` words.
2. **Aaronson-Gottesman measurement.** The tableau now carries both
   destabilizers and stabilizers. A random measurement clears the X column,
   replaces the pivot stabilizer with `Z_a`, and preserves the old stabilizer as
   its paired destabilizer. A deterministic measurement multiplies the
   stabilizer rows selected by the destabilizer X column and reads the resulting
   scalar sign, avoiding per-measurement Gaussian elimination over the group.
3. **Terminal fast path.** For terminal-measurement-only Clifford circuits, the
   unitary tableau is prepared once and cloned per shot before measurements. The
   old per-shot replay is retained for mid-circuit measurement/reset/conditional
   circuits. `terminal_fast_path_matches_trajectory_replay_exactly` verifies
   identical seeded counts against the old replay path for Bell, GHZ and a random
   Clifford circuit over multiple seeds, so the optimization is proven
   semantics-preserving rather than approximate.
4. Phase/sign updates for H, S, Sdg, X, Y, Z, CX, Cz and Swap are unchanged in
   meaning and are covered by deterministic sign tests plus Stim comparison.
   No speculative optimization was retained: the measurement/storage changes are
   the ones justified by the measured 40-150x gains below.

## Before/after latency (GHZ, 20 shots, release build)

The "before" numbers were measured in this session with the old tableau using the
same `stabilizer_bench` workload and GHZ/shot protocol, before the rewrite. Final
values have 3 timed repetitions including warmup effects; medians are shown.

| Qubits | Before median | After median | Speedup | After peak RSS |
|---:|---:|---:|---:|---:|
| 100 | 63.50 ms | **0.97 ms** | 65.7x | 4.3 MB |
| 500 | 5660.57 ms | **49.71 ms** | 113.9x | 4.3 MB |
| 1000 | 45189.98 ms | **304.47 ms** | 148.4x | 5.1 MB |

The 1000-qubit example output includes all 1000 terminal measurements per shot.
The CLI's default IR cap remains 256 qubits by policy; the example passes an
explicit wider `Limits` object to exercise the tractable stabilizer cases without
changing CLI defaults.

Stim 1.16.0 in the same environment samples these GHZ circuits in roughly
0.08 ms / 0.30 ms / 1.14 ms (in-process, 20 shots). QRT remains slower than Stim;
no speedup over Stim is claimed. The N04 acceptance criterion is measured
improvement while preserving semantics, not competitor victory.

## Stim and analytic parity

Parity uses Stim's exact tableau state vector (`stim.Tableau.to_state_vector`),
not a noisy comparison between two samplers. For each random Clifford circuit,
QRT stabilizer sampling used 50,000 shots and a Pearson chi-square
goodness-of-fit test against the exact Stim distribution (a declared
significance floor of `p > 1e-6`). Ten circuits at 4-8 qubits all pass:

| Qubits | Circuit | TVD vs exact | Chi-square p-value |
|---:|---:|---:|---:|
| 4 | 0 | 0.0037 | 0.837 |
| 4 | 1 | 0.0014 | 0.537 |
| 5 | 0 | 0.0015 | 0.508 |
| 5 | 1 | 0.0000 | 1.000 |
| 6 | 0 | 0.0000 | 1.000 |
| 6 | 1 | 0.0000 | 1.000 |
| 7 | 0 | 0.0024 | 0.645 |
| 7 | 1 | 0.0044 | 0.048 |
| 8 | 0 | 0.0045 | 0.268 |
| 8 | 1 | 0.0000 | 1.000 |

Nontrivial Clifford sign cases are deterministic and agree exactly with Stim and
analytic expectations (64/64 shots each): `X S -> 1`, `X Sdg -> 1`, `Y -> 1`,
`X Y -> 0`, `H Z H -> 1`, `H S S H -> 1`.

GHZ checks at 100/500/1000 qubits produce exactly two outcomes (all-zero and
all-one) in both QRT and Stim. Non-Clifford input fails closed: the CLI rejects
`t` with a typed `QRT-E-BACKEND-UNAVAILABLE` ("gate t is not supported by backend
local-stabilizer", exit 8), and the Rust backend returns `Unsupported`.

## Test commands and results

| Command | Result |
|---|---|
| `cargo test -p qrt-sim` | 63 passed |
| `cargo test -p qrt-sim --no-default-features` | 63 passed |
| `cargo clippy -p qrt-sim --all-targets -- -D warnings` | clean |
| `cargo test -p qrt-engine compiler::tests` | 10 passed (fusion/lowering regression check) |
| `python tests/bench/stabilizer_perf.py` | pass (all parity/sign/large/rejection checks) |

## Gaps

- Stabilizer sampling is still serial across shots. The measured terminal fast
  path avoids the dominant replay cost; shot-level parallelism was not added
  because no measured need remained for these cases.
- The baseline was captured in-session with the old code before editing, not by
  rebuilding an archived binary; raw pre-rewrite timings and protocol are retained
  in the evidence JSON.
- 1000-qubit CLI runs are intentionally blocked by the default 256-qubit IR cap;
  the Rust example is the supported tractable path for these cases.
