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
