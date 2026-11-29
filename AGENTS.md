# QRT Agent and Contributor Rules

- Read `docs/ROADMAP.md`, `docs/STATUS.md` and `harness/tasks.json` before work.
- Never overwrite owner files or weaken tests, thresholds, semantics or security
  policy to obtain a green result.
- Use the harness, not conversational memory, as progress truth:
  `python harness/run.py doctor`, `validate-ledger`, `next`, `check --task ID`.
- DONE requires recorded code/docs, automated checks, exit codes, log hashes and
  evidence under `artifacts/runs/`.
- No external paid jobs, cloud writes, credential use, privilege escalation or
  destructive operations. Local simulation is the default.
- Optional GPU/provider paths must fail closed with typed errors. Do not create
  fake hardware results or fake credentials.
- Do not commit secrets, virtual environments, build output, runtime databases or
  large logs. Curated summaries and checksums belong in the repository.

Full command list and profiles: `docs/BUILD.md`, `harness/config.json`.
