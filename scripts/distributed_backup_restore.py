#!/usr/bin/env python3
"""Backup, verify and restore a coordinator database with qrtd.

The coordinator must be stopped before restore. Backups use SQLite VACUUM INTO
and are independently verified with PRAGMA quick_check before use.
"""
from __future__ import annotations

import argparse
import platform
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def binary(release: bool) -> Path:
    profile = "release" if release else "debug"
    suffix = ".exe" if platform.system() == "Windows" else ""
    return REPO / "target" / profile / ("qrtd" + suffix)


def run(args) -> int:
    completed = subprocess.run(args, cwd=str(REPO))
    return completed.returncode


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--state-dir", required=True)
    parser.add_argument("--out", help="backup file path")
    parser.add_argument("--restore-to", help="restore into this state directory")
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--force", action="store_true")
    args = parser.parse_args()
    if not args.out and not args.restore_to:
        parser.error("provide --out and/or --restore-to")
    exe = binary(args.release)
    if not exe.is_file():
        print(f"missing {exe}; build with: cargo build -p qrt-distributed", file=sys.stderr)
        return 2
    if args.out:
        code = run([str(exe), "backup", "--state-dir", args.state_dir, "--out", args.out])
        if code != 0:
            return code
        code = run([str(exe), "verify-backup", "--from", args.out])
        if code != 0:
            return code
    if args.restore_to:
        if not args.out:
            parser.error("--restore-to requires --out")
        command = [
            str(exe),
            "restore",
            "--state-dir",
            args.restore_to,
            "--from",
            args.out,
        ]
        if args.force:
            command.append("--force")
        return run(command)
    return 0


if __name__ == "__main__":
    sys.exit(main())
