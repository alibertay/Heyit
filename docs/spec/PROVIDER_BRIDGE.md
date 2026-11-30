# Provider Bridge Protocol (Offline Contract)

This historical contract is superseded by `docs/spec/PROVIDERS.md`, which
documents the implemented versioned bridge (`python/qrt_providers`,
`protocol_version = 1`), IBM/Braket adapters, lifecycle/cost/fault handling,
configuration, CLI/SDK/HTTP integration and owner-run live gates.

No live adapter call was made in the implementation run. Q19/Q20 remain
`NOT_RUN_NO_AUTHORIZATION`. All provider tests are offline and credential-free;
the bridge carries only environment-variable credential references.
