# Semantic Specification

## Bit and amplitude order

- Amplitude index `i` is a little-endian bit vector: qubit `k` is bit `k`.
  `X` on q0 of a two-qubit zero state yields index 1; `X` on q1 yields 2.
- A two-qubit operation on `(a,b)` uses local index
  `bit(a)*2 + bit(b)`: 0=|00>, 1=|01> target b, 2=|10> control a, 3=|11>.
- Classical display is `c[n-1]...c[0]`; clbit `k` is the character at
  `len-1-k`. This is `BIT_ORDER = "char_at_len_minus_1_minus_k_is_clbit_k"`.
- All circuits start in `|0...0>` and clbits start zero. Each shot resets both.

## Gates

Angles are radians. Matrices are in the `{|0>,|1>}` basis with the listed global
phase conventions; test comparisons may ignore global phase only where it cannot
affect controlled operations.

| Gate | Arity | Matrix |
|---|---|---|
| `id` | 1 | I |
| `x` | 1 | [[0,1],[1,0]] |
| `y` | 1 | [[0,-i],[i,0]] |
| `z` | 1 | [[1,0],[0,-1]] |
| `h` | 1 | 1/sqrt(2) [[1,1],[1,-1]] |
| `s` | 1 | diag(1,i) |
| `sdg` | 1 | diag(1,-i) |
| `t` | 1 | diag(1, exp(i*pi/4)) |
| `tdg` | 1 | diag(1, exp(-i*pi/4)) |
| `rx(theta)` | 1 | [[cos(t/2), -i sin(t/2)],[-i sin(t/2), cos(t/2)]] |
| `ry(theta)` | 1 | [[cos(t/2), -sin(t/2)],[sin(t/2), cos(t/2)]] |
| `rz(theta)` | 1 | diag(exp(-it/2), exp(it/2)) |
| `cx` | 2 | control a, target b: maps (x,y)->(x, x xor y) |
| `cz` | 2 | diag(1,1,1,-1) in (a,b) local order |
| `swap` | 2 | exchanges a,b |

Measurement is projective Z with collapse and renormalization. A terminal
measurement-only block may be sampled from one evolved state; mid-circuit
measurement, reset or feed-forward uses trajectory-per-shot semantics. A reset
is the exact channel effect of measuring and conditionally flipping to |0> and
does not need an RNG draw. Conditions reference one clbit initialized to zero.
Barriers contribute no state change but break compiler peepholes.

Sampling requires explicit terminal measurement or an explicit `measure_all`
helper; it is never added silently. Expectation requests require a unitary-only
preparation circuit and never receive terminal measurements implicitly.

## Typed IR

`Circuit` has version 1, qubit/clbit counts, declared parameters with optional
finite defaults, and ordered instructions with optional source spans. Operations:
typed gates with validated arity/indices/params, measurement to a clbit, reset,
barrier, and a one-bit conditional around a gate/measure/reset.

Validation rejects unsupported versions, non-finite constants/angles,
out-of-range indices, repeated gate operands, bad measurement destinations,
duplicate barriers, undeclared parameter references, nested/conditional barriers,
unknown JSON fields, and exceeded limits. Expression depth, source bytes,
instructions, qubits, clbits and shots are bounded; allocations use checked shifts
and multiplication.

Canonical encoding sorts parameter names, normalizes negative zero, and hashes
only schema version, dimensions, parameter definitions and operation semantics.
Display names and source spans do not affect the semantic hash. Unknown major
versions are rejected.

## QASM subset

Supported: `OPENQASM 3.0;`, `include "stdgates.inc";`, `qubit[N] q;`,
`bit[N] c;`, `input float|angle name;` with an optional constant `= expr`
extension, gate calls with expression parameters, scalar/literal indices,
whole-register broadcast, `measure q -> c;`, `c = measure q;`, `c[i] = measure
q[j];`, `reset`, `barrier`, and `if (c[i] ==/!= 0/1) ...`.

Unsupported with a source diagnostic: custom gate definitions, loops, dynamic
indices, `U`/unknown gates, arbitrary includes, register-wide conditions, mixed
scalar/register two-qubit operands, nested conditionals and conditional barriers.
The exporter emits canonical `q`/`c` registers and re-parses to the same semantic
hash.

## Compiler and routing

- Identity gates and zero-angle rotations are removed. Adjacent inverse pairs
  (`X/Y/Z/H/CX/CZ/SWAP` twice, S/Sdg, T/Tdg, rotations with exactly opposite
  angles, same targets) cancel. Passes never cross measurement, reset, barrier or
  conditional boundaries and never commute gates without proof.
- Full connectivity needs no routing.
- Line routing inserts SWAPs and tracks a virtual layout; measurement results stay
  attached to original clbits. A logical SWAP is a layout exchange. Directional
  line targets emit H-conjugated CX only in the allowed control<target direction.
  The compiler's routing is tested by comparing pre/post terminal distributions.

## Simulator limits

State-vector memory is preflighted with a conservative model before allocation.
The stabilizer path tracks only stabilizer generators, updates them under
Clifford conjugation, and uses GF(2) elimination for deterministic measurement
signs; it rejects T/Tdg/arbitrary rotations. Non-Clifford approximation is never
silent.

## v2 controlled phase, QFT and expanded QASM

- cp(lambda) has matrix diag(1,1,1,exp(i*lambda)) in the (control,target) local basis; it is not classified as Clifford even for special angles.
- qrt_core::qft_circuit(n) uses H, CP(pi/2^(j-k)) and final bit-reversal swaps; inverse_qft_circuit(n) reverses those operations. Verified against F[y,x]=exp(2*pi*i*x*y/2^n)/sqrt(2^n) for n=1..8 up to global phase (max matrix error ~1.2e-13).
- Static loops must have literal or active-loop-integer bounds, positive step and stay under instruction caps. Custom gate expansion is bounded and only unitary gates/barriers are allowed in bodies.

