# CPU checkpoint formats 1 and 2

A checkpoint consists of strict UTF-8 JSON metadata (up to 49152 bytes) and exactly 16 × 2^qubits bytes of little-endian interleaved f64 real and imaginary values. Bit k of the amplitude index is wire k. Python may use numpy.frombuffer(state, dtype="<c16") without a second list conversion. Import rejects nonfinite, incorrectly sized or unnormalized vectors (norm-squared tolerance 1e-9).

Metadata binds format, runtime, backend, precision, ordering, register sizes, instruction position, canonical SHA-256 of the bound prefix including numerical gate parameters, initial identity (zero or the supplied initial bytes' digest), immutable ideal configuration and amplitude SHA-256. Source spans and display names do not affect identity. Validation assumes a trusted metadata origin. A digest detects damage and is not an authentication signature.

stop is exclusive and counts instructions including barriers. Provide the same custom initial buffer on each call if used. A new output never mutates a previous buffer. restored counts skipped instructions. executed increments after each successful native apply_op. Prefix verification still reads the IR. In unseeded format 1 no measurement, reset, noise, condition, nonzero classical register or stochastic trajectory can occur in the restored prefix. RNG and history are therefore inapplicable. 0.1.2 format 1 remains readable when all other fields match. Other calls with a different version, incompatible prefix, earlier stop, invalid payload or exceeded allocation limit fail. Python defaults to a 64 MiB admission budget. Set max_bytes from 65536 through 4294967296. The estimate covers two dense buffers plus 65536 bytes. Reserve additional headroom for supplied input, IR, history, JSON and Python references. The limit does not bound host object allocations.

See examples/checkpoint_branch.py for the exact continuation protocol. Full replay is a new call without a saved state.

## Explicit trajectory continuation

Pass seed=42 on every call to opt into format 2. Optionally supply noise=(0, "phase_flip", 0.03). The configuration digest binds seed, algorithm, four RNG words, classical bits, ordered measurement tuples (operation, destination bit, outcome) and noise. History stops at 1024 recorded outcomes. Reset consumes randomness internally. A resumed stochastic path represents a single realization. Changing seed, channel or probability requires a fresh path. Format 1 has no implicit seed. The CPU trajectory contract excludes ensemble, accelerator, provider and hardware state.

The Python result also contains estimated_bytes and timing_ns for validate, load, execute, export, header and python_copy. A restore reads the entire prefix identity but applies only the suffix. The import and export loops validate norms while transferring data. Allocation is included in the associated phases.
