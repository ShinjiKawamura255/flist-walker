#!/usr/bin/env python3
"""Run the native checks for a trusted owner PR in its clean macOS checkout."""

from __future__ import annotations

import argparse
import os
import platform
import re
import subprocess
import sys
from pathlib import Path

from check_ci_policy import PINNED_RUST

ROOT = Path(__file__).resolve().parents[1]
TARGET = "aarch64-apple-darwin"


def read(*command: str) -> str:
    return subprocess.check_output(command, cwd=ROOT / "rust", text=True).strip()


def require_clean_head(head: str) -> None:
    if not re.fullmatch("[0-9a-f]{40}", head) or read("git", "rev-parse", "HEAD") != head:
        raise ValueError("expected the full PR head SHA in this checkout")
    if read("git", "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("working tree is not clean")


def verify(head: str) -> None:
    if sys.platform != "darwin":
        raise ValueError("macOS required")
    require_clean_head(head)
    info = read("rustc", "-vV").splitlines()
    if f"host: {TARGET}" not in info or f"release: {PINNED_RUST}" not in info:
        raise ValueError(f"expected Rust {PINNED_RUST} on {TARGET}")

    env = dict(os.environ, CARGO_INCREMENTAL="0", CARGO_BUILD_TARGET=TARGET)
    for command in (
        ["cargo", "test", "--locked"],
        ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
        ["cargo", "build", "--release", "--locked"],
    ):
        print("+", *command, flush=True)
        subprocess.run(command, cwd=ROOT / "rust", env=env, check=True)
    require_clean_head(head)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--head", required=True, help="full expected PR head commit SHA")
    args = parser.parse_args()
    try:
        verify(args.head)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"macOS verification incomplete: {error}", file=sys.stderr)
        return 1
    print(f"PASS head={args.head} macOS={platform.mac_ver()[0]} target={TARGET} rust={PINNED_RUST} test clippy release")
    return 0


if __name__ == "__main__":
    sys.exit(main())
