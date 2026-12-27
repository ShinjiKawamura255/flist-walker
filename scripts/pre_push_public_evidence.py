#!/usr/bin/env python3
"""Git pre-push entry point: inspect every proposed ref's introduced commits."""
from __future__ import annotations

import os
from pathlib import Path
import re
import subprocess
import sys

OID = re.compile(r"[0-9a-f]{40}")
ZERO = "0" * 40


def main() -> int:
    if len(sys.argv) != 3 or sys.argv[1] != "origin":
        print("Public evidence pre-push: expected origin remote.", file=sys.stderr)
        return 1
    try:
        rows = [line.split() for line in sys.stdin if line.strip()]
        if any(len(row) != 4 or not OID.fullmatch(row[1]) or not OID.fullmatch(row[3]) for row in rows):
            raise ValueError("invalid-ref-list")
        heads = sorted({row[1] for row in rows if row[1] != ZERO})
        if not heads:
            return 0
        base = subprocess.check_output(
            ["git", "rev-parse", "--verify", "refs/remotes/origin/master^{commit}"],
            stderr=subprocess.DEVNULL, text=True
        ).strip()
        if not OID.fullmatch(base):
            raise ValueError("invalid-base")
        checker = Path(__file__).resolve().with_name("check_public_evidence.py")
        for head in heads:
            command = [sys.executable, "-I", str(checker), "--base", base, "--head", head,
                       "--commits-only", "--check-commits"]
            # The optional private denylist never leaves the local machine.
            for row in rows:
                if row[1] == head:
                    command.extend(("--ref-name", row[0], "--ref-name", row[2]))
            deny = os.environ.get("FLISTWALKER_PUBLIC_EVIDENCE_DENY_FILE")
            if deny:
                command.extend(("--deny-file", deny))
            if subprocess.run(command, check=False).returncode:
                return 1
        return 0
    except (OSError, ValueError, subprocess.CalledProcessError):
        print("Public evidence pre-push: verification unavailable; fetch origin/master and retry.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
