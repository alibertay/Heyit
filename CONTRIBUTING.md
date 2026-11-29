# Contributing

Thanks for improving QRT. Please keep changes evidence-based and local-first.

1. Read `docs/ROADMAP.md`, `docs/ARCHITECTURE.md`, `AGENTS.md` and
   `harness/tasks.json`.
2. Run `python harness/run.py doctor`, `validate-ledger`, `next`.
3. Make a focused change with tests and docs. Preserve unrelated owner changes.
4. Run `python harness/run.py verify --profile quick` and the relevant task
   `check`. Full/release profiles are documented in `harness/config.json`.
5. Update the task ledger only through harness checks or documented block/defer
   commands. Never mark a DONE task without passing evidence.
6. Do not add paid calls, live provider writes, credentials, arbitrary code
   execution over HTTP, or remote deployment to satisfy a checkbox.
7. Keep the CPU-only build independent of CUDA, Python and provider SDKs.
8. New backlog items need stable IDs, dependencies, scope, acceptance criteria
   and automated checks.

Formatting: `cargo fmt --all`. Lint: `cargo clippy --workspace --exclude
qrt-python --all-targets -- -D warnings`. Tests: `cargo test --workspace`.

License: Apache-2.0. By contributing you agree to license your contribution under
that license. Retain third-party attribution and record new dependencies in
`docs/DEPENDENCIES.md` and the generated SBOM.
