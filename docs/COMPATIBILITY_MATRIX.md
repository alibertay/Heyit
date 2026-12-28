# Compatibility with Studio 0.4

| Area | 0.1.2 contract | Limits |
|---|---|---|
| CPU | checkpoint v1, complex128, little endian, immutable input | Exact bound unitary only, no trajectory or hardware resumption |
| QASM | explicit from_qasm2 and existing QASM 3 path | Static subset, flattened registers. Use a source editor to preserve declarations. |
| Compilation | optimize, lower, index mapping | No promise of global optimum or pulse scheduling |
| Noise | heyit.noise, optional NumPy | Terminal single-wire models, no provider calibration |
| Routing | existing policy, plan and provider APIs | Offline validation only. No new provider certification |
| Persistence | opaque header, typed state bytes | Cross-version restore requires explicit migration |

The package stays independent of the database and desktop.

## Studio 0.5 and SDK 0.1.3

Format 1 from 0.1.2 is explicitly supported for exact CPU continuation. Format 2 requires the same trajectory settings, runtime, initial state, seed and prefix. Seeded conditional, measurement and reset operations plus Pauli errors are supported by the SDK. Studio executes exact CPU checkpoints only. See CHECKPOINT_FORMAT.md. QASM subsets, routing authorization and hardware exclusions above still apply. Checked compilation covers up to six logical wires.
