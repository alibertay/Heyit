"""QRT — local quantum runtime Python SDK.

The native extension shares the Rust core used by the CLI. A runtime defaults to
local simulation with zero external spend; unavailable hardware/provider features
fail closed with typed errors.
"""

from ._qrt import (
    Circuit,
    EstimateResult,
    Policy,
    Pauli,
    Provenance,
    QrtBackendUnavailable,
    QrtBudget,
    QrtCancelled,
    QrtError,
    QrtInternal,
    QrtInvalidInput,
    QrtSecurity,
    QrtStorage,
    QrtTimeout,
    QrtUnknownSubmission,
    QrtUnsupported,
    Runtime,
    SampleResult,
    IR_VERSION,
    RUNTIME_VERSION,
)

__all__ = [
    "Circuit",
    "EstimateResult",
    "Policy",
    "Pauli",
    "Provenance",
    "QrtBackendUnavailable",
    "QrtBudget",
    "QrtCancelled",
    "QrtError",
    "QrtInternal",
    "QrtInvalidInput",
    "QrtSecurity",
    "QrtStorage",
    "QrtTimeout",
    "QrtUnknownSubmission",
    "QrtUnsupported",
    "Runtime",
    "SampleResult",
    "IR_VERSION",
    "RUNTIME_VERSION",
]

__version__ = RUNTIME_VERSION
