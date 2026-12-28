# CPU checkpoint format 1

A checkpoint consists of strict UTF-8 JSON metadata (up to 4096 bytes) and exactly 16 × 2^qubits bytes of little-endian interleaved f64 real and imaginary values. Bit k of the amplitude index is wire k. Python may use numpy.frombuffer(state, dtype="<c16") without a second list conversion. Import rejects nonfinite, incorrectly sized or unnormalized vectors (norm-squared tolerance 1e-9).

Metadata binds format, runtime, backend, precision, ordering, register sizes, instruction position, canonical SHA-256 of the bound prefix including numerical gate parameters, initial identity (zero or the supplied initial bytes' digest), immutable ideal configuration and amplitude SHA-256. Source spans and display names do not affect identity. Validation assumes a trusted metadata origin. A digest detects damage and is not an authentication signature.

stop is exclusive and counts instructions including barriers. Provide the same custom initial buffer on each call if used. A new output never mutates a previous buffer. restored counts skipped instructions. executed increments after each successful native apply_op. Prefix verification still reads the IR. No measurement, reset, noise, condition, nonzero classical register or stochastic trajectory can occur in the restored prefix. RNG and history are therefore inapplicable. Calls with a different version, incompatible prefix, earlier stop, invalid payload or exceeded allocation limit fail. The maximum Python estimate is 64 MiB including simulator scratch and fixed overhead. The limit does not bound host object allocations.

See examples/checkpoint_branch.py for the exact continuation protocol. Full replay is a new call without a saved state.
