#!/usr/bin/env python3
"""Generate local development TLS/mTLS material for QRT distributed nodes.

Writes CA, coordinator, worker-N, client, expired and rogue certificates into
the requested directory. Never commit the generated private keys. Production
deployments should use an operator-controlled PKI and the same pinned-
fingerprint trust file schema.
"""
from __future__ import annotations

import argparse
import json
import platform
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True, help="certificate output directory")
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    profile = "release" if args.release else "debug"
    subprocess.run(["cargo", "build", "-p", "qrt-distributed"], cwd=str(REPO), check=True)
    suffix = ".exe" if platform.system() == "Windows" else ""
    binary = REPO / "target" / profile / ("qrtd" + suffix)
    completed = subprocess.run(
        [str(binary), "certgen", "--out", args.out, "--workers", str(args.workers)],
        cwd=str(REPO),
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        print(completed.stdout, file=sys.stderr)
        print(completed.stderr, file=sys.stderr)
        return completed.returncode
    summary = json.loads(completed.stdout)
    print(json.dumps({"ok": True, "output": summary["directory"], "server_fingerprint": summary["server_fingerprint"], "workers": len(summary["workers"])}, indent=2))
    print("WARNING: development keys only; do not commit or reuse in production.", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
