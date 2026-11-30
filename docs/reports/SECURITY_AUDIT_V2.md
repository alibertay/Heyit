# QRT v2 Security Audit (E04)

Date: 2026-11-30 (UTC)
Tree: working tree after E01-E04 (uncommitted; exact commands/evidence in
`artifacts/reports/e04_security_audit.json`).
Host: Windows 11 x86_64, Rust 1.85.0, Python 3.13.1.
Review type: **self-review pass by the implementing agent, not a distinct
third-party reviewer.** No independent-reviewer claim is made.

## Scope

- Unsafe Rust, SIMD and FFI inventory/review.
- QASM/QIR parser rejection behavior and bounded fuzzing.
- HTTP request parser, TLS, auth, tenant isolation, replay and quotas.
- Durable SQLite queue/job store usage and job-id injection.
- Provider configuration parsing and offline-only defaults.
- Log redaction and repository secret scanning.
- Dependency advisories (live OSV query + local snapshot), SBOM and licenses.
- Existing security/fault suite and new API parity regressions.

## Commands executed

```text
python tests/security/audit_v2.py
  -> tests/security/fuzz_v2.py
  -> scripts/security/generate_sbom.py
  -> scripts/security/osv_check.py --timeout 30
  -> tests/security/security_suite.py
  -> tests/security/test_http_multiuser.py
  -> tests/e2e/test_api_parity.py
  -> .venv-tools/python tests/providers/provider_offline_tests.py
  -> .venv-tools/python tests/providers/provider_egress_trap.py
```

All component commands exited `0`. Evidence: `artifacts/reports/e04_fuzz.json`,
`artifacts/reports/e04_sbom.json`, `artifacts/reports/e04_dependency_advisories.json`,
`artifacts/reports/e04_security_audit.json`, `artifacts/reports/sbom.cdx.json`.

## Findings

| ID | Severity | Status | Finding and disposition |
|---|---|---|---|
| E04-ADV-SQLITE | medium | accepted limitation | Bundled `libsqlite3-sys 0.30.1`/SQLite advisory CVE-2026-119375 (CVSS4 local vector, passive UI). QRT executes only fixed internal SQL with bound parameters and never accepts user SQL. Upgrade requires a rusqlite/storage change owned outside E01-E04 and is tracked for release packaging. |
| E04-ADV-TIME-MODERATE | medium | accepted limitation | `time 0.3.39` stack-exhaustion advisory (CVE-2026-25727); fixed release requires Rust 1.88 while the pinned toolchain is 1.85. `time` is used by development PKI date construction, not untrusted time parsing in the CLI/HTTP request path. |
| E04-ADV-PEMFILE-UNMAINTAINED | low | accepted limitation | `rustls-pemfile 1.0.4` is unmaintained (RUSTSEC-2025-0134) but has no vulnerability in this operator-supplied PEM usage. |
| E04-PLATFORM-SANITIZERS | info | limitation | Windows stable Rust 1.85 has no libFuzzer/cargo-fuzz, ASAN/UBSAN or Miri. Bounded deterministic fuzzing, differential parity, clippy and manual unsafe review are used; this is weaker than sanitizer fuzzing. |
| E04-PY-LICENSES | info | limitation | 70 Python tool pins have no license metadata in `requirements-tools.lock`; the SBOM records unknown rather than guessing. |

No high or critical finding is open. `rustls` and `tokio` pins were upgraded to
`0.23.46`/`1.54.1` to clear the previously detected moderate/unsound advisories;
the OSV re-run no longer reports them.

## Unsafe review

Only reviewed files contain active `unsafe`:

- `crates/qrt-sim/src/statevector.rs`: AVX2/SSE2 kernels use runtime feature
  detection, checked strides/masks and scalar differential tests.
- `crates/qrt-sim/src/asm_kernel.rs`: single leaf x86-64 assembly call documents
  pointer/stride/matrix layout; scalar parity is tested across strides.
- `crates/qrt-sim/src/complex.rs`: test-only layout assertion over `C64`.

E01/E02 add no FFI or unsafe code. The TLS/auth path uses Rustls, SHA-256 and
constant-time digest comparison, not hand-written cryptography.

## Fuzz and adversarial coverage

Bounded deterministic corpus (seed `20261128`):

- 120 mutated QASM documents: no panic, all outcomes typed; 3 mutations remained
  valid and were accepted.
- 80 hostile JSON HTTP bodies plus duplicate header, chunked encoding, folded
  header, oversized request line/header, negative content length, job-id SQL/path
  injection and server-survival checks: no 5xx or panic.
- 30 mutated QIR inputs through the pinned PyQIR bridge: all rejected/typed, no
  panic.
- 20 hostile provider configs: typed errors, no panic.
- Multi-user suite: unauthorized, cross-tenant, rotation, replay, quota,
  fail-closed non-loopback, TLS downgrade and log-redaction paths all pass.

## Conclusion

The E04 audit found no open high/critical issue in the implemented E01-E04 paths.
Medium/low dependency limitations above are explicit and must remain in release
notes. The release state is not promoted by this report; see
`docs/STATUS_V2.md` and `docs/HANDOFF_V2.md`.
