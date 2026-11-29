# Security Policy

QRT is a local-first runtime. Report security issues privately to the project
owner rather than opening a public exploit report. Include a minimal reproducer,
affected version/commit, platform, and whether the issue involves credentials,
external spending, arbitrary code, or a sandbox boundary.

Supported release line: the current 0.1.x local runtime. No hosted service,
provider billing or multi-tenant deployment is supported.

## Defaults

- Simulation only, zero external provider spend.
- HTTP binds loopback only. Non-loopback binding is refused; remote/TLS mode is
  deferred.
- No credential discovery, printing or transmission. Provider adapters are not
  enabled by the agent and no live credentials are used.
- File/input limits are enforced before parsing/allocation: QASM source size,
  qubit/clbit counts, instruction counts, shots, expression depth and state
  memory.
- Job IDs are validated before path/database use; store access uses parameterized
  SQLite statements.
- Doctor reports contain capability facts, not environment dumps or secrets.
- The Python SDK maps errors to typed exceptions; native execution releases the
  GIL.
- Workflow host tasks are a closed Rust enum, not arbitrary Python/shell code over
  HTTP.

## Known limitations

- Loopback HTTP is single-user and unauthenticated by default. It is not isolation
  against other local OS users. A `QRT_SERVER_TOKEN` can be configured for local
  defence in depth, but there is no TLS or multi-user authorization in v1.
- Remote worker deployment is disabled; do not expose the listener to a network.
- No vulnerability advisory database was reachable during the local build. The
  release report must not claim a clean security scan; see
  `docs/reports/CERTIFICATION.md`.
- Local simulation fees are zero, but electricity and equipment costs are not
  claimed to be zero.
- Research code paths that are not promoted remain disabled by default.
