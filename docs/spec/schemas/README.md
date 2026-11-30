# QRT JSON schemas

These JSON Schema (draft 2020-12) documents are the versioned public contract
snapshots for the CLI envelope, HTTP envelope, typed error, version, feature
discovery, plan responses and the multi-user auth config (SHA-256 digests only). `tests/e2e/test_api_parity.py` validates live CLI
and HTTP output against the same structural rules, and the Python SDK checks the
same required fields in `tests/sdk/sdk_checks.py`.

Schema version policy:

- `qrt-cli/1` and `qrt-server/1` envelopes are additive within major `1`.
- `qrt-features/1`, `qrt-version/1` and `qrt-error` are immutable snapshots;
  breaking changes require a new schema id plus migration notes.
- Unknown fields are rejected by request parsers; response consumers should
  ignore unknown additive fields unless a schema says `additionalProperties:
  false`.
