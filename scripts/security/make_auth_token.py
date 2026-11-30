#!/usr/bin/env python3
"""Create an opaque QRT HTTP bearer token and its SHA-256 auth-config digest.

The token is printed once to stdout for the operator to store in a secret manager.
Only the digest belongs in a QRT auth config file. No network access is made.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import secrets


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--id", required=True, help="token id, e.g. alice-2026-11")
    parser.add_argument("--tenant", required=True)
    parser.add_argument("--role", default="user", choices=["user", "admin", "worker"])
    parser.add_argument("--not-after-unix", type=int, default=None)
    args = parser.parse_args()
    token = secrets.token_urlsafe(48)
    document = {
        "id": args.id,
        "tenant": args.tenant,
        "role": args.role,
        "token_sha256": hashlib.sha256(token.encode()).hexdigest(),
    }
    if args.not_after_unix is not None:
        document["not_after_unix"] = args.not_after_unix
    print(
        json.dumps(
            {
                "token": token,
                "token_config": document,
                "warning": "store the token in a secret manager; put only token_config in auth.json",
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
