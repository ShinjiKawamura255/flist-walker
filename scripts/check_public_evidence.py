#!/usr/bin/env python3
"""Pre-publication evidence check. Never print matched values or archive member names."""
from __future__ import annotations

import argparse
import gzip
import io
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tarfile
import zipfile

MAX_EXPANDED_BYTES = 1024 * 1024 * 1024
MAX_DEPTH = 5
EVIDENCE_PREFIXES = ("docs/history/", "docs/releases/", "docs/gui-test-results/")
SAFE_HOME_USERS = {"local-user", "runner", "runneradmin", "agent", "tester", "alice", "bob", "user", "<user>", "example", "synthetic", "*"}
HOME = re.compile(rb'(?:(?:/Users/|/home/)|(?i:[a-z]:[\\/]+Users[\\/]+))([^\\/\s"\x27<>|:]+)')
EMAIL = re.compile(rb'(?i)\b[A-Z0-9._%+-]{1,64}@[A-Z0-9.-]{1,190}\.[A-Z]{2,24}\b')
LAN = re.compile(rb'(?<![\d.])(?:10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2})(?![\d.])')
SECRET = re.compile(rb'(?:-----BEGIN (?:[A-Z]+ )*PRIVATE KEY-----|\b(?:gh[pousr]_[a-zA-Z0-9]{30,}|github_pat_[a-zA-Z0-9_]{30,}|sk-(?:proj-|svcacct-)?[a-zA-Z0-9_-]{30,}|AKIA[A-Z0-9]{16}|AIza[0-9A-Za-z_-]{35}|xox[baprs]-[A-Za-z0-9-]{20,}))')
CREDENTIAL_ASSIGNMENT = re.compile(rb'(?i)\b(?:api[_-]?key|access[_-]?token|client[_-]?secret|password|auth[_-]?token|secret[_-]?key)\s*[:=]\s*["\x27][A-Za-z0-9_+/=.-]{16,}["\x27]')
CREDENTIAL_URL = re.compile(rb'(?i)https?://[^\s/:@"]{1,100}:[^\s/@"]{4,100}@')
HOST_FIELD = re.compile(rb'(?i)"(?:host|hostname|computername|computer_name|machine_name)"\s*:\s*"([^"]+)"')
SAFE_HOST = re.compile(rb'(?i)^(?:localhost|macos-lab|windows-lab|linux-lab|local-host|redacted|unknown|.*-latest|runner|runner-[a-z0-9-]+|fv-az[0-9-]+|macos|windows|linux)$')


class EvidenceError(ValueError):
    """An evidence file could not be inspected within the documented bounds."""


class Budget:
    def __init__(self, capacity: int = MAX_EXPANDED_BYTES):
        self.remaining = capacity

    def read(self, stream, size: int | None = None) -> bytes:
        if size is not None and size > self.remaining:
            raise EvidenceError("expanded-size-limit")
        value = stream.read(self.remaining + 1)
        self.remaining -= len(value)
        if self.remaining < 0:
            raise EvidenceError("expanded-size-limit")
        return value


def scan_bytes(data: bytes, denied: tuple[bytes, ...] = ()) -> set[str]:
    findings = set()
    lower = data.lower()
    if any(needle.lower() in lower for needle in denied if needle):
        findings.add("local-identifier")
    if b"/users/" in lower or b"/home/" in lower or b"users\\" in lower:
        for match in HOME.finditer(data):
            user = match[1].decode("utf-8", "replace").lower()
            if user not in SAFE_HOME_USERS:
                findings.add("user-home")
                break
    if b"@" in data:
        for match in EMAIL.finditer(data):
            address = match.group().lower()
            domain = address.rsplit(b"@", 1)[1]
            if address in (b"git@github.com", b"noreply@github.com") or domain in (b"2x.png", b"3x.png"):
                continue
            if domain not in (b"example.com", b"example.org", b"example.net", b"example.invalid", b"example.test", b"users.noreply.github.com", b"noreply.github.com"):
                findings.add("email-address")
                break
    if any(s in data for s in (b"192.168.", b"10.", b"172.")) and LAN.search(data):
        findings.add("private-ipv4")
    if any(s in lower for s in (b"private key-----", b"ghp_", b"gho_", b"ghu_", b"ghs_", b"ghr_", b"github_pat_", b"sk-", b"akia", b"aiza", b"xox")) and SECRET.search(data):
        findings.add("credential-pattern")
    if any(s in lower for s in (b"key", b"token", b"secret", b"password")) and CREDENTIAL_ASSIGNMENT.search(data):
        findings.add("credential-assignment")
    if (b"http://" in lower or b"https://" in lower) and CREDENTIAL_URL.search(data):
        findings.add("credential-url")
    if any(field in lower for field in (b'"host"', b'"hostname"', b'"computername"', b'"computer_name"', b'"machine_name"')):
        for match in HOST_FIELD.finditer(data):
            if not SAFE_HOST.fullmatch(match[1]):
                findings.add("machine-name")
                break
    return findings


def inspect(data: bytes, denied: tuple[bytes, ...], budget: Budget, depth: int = 0) -> set[str]:
    if depth > MAX_DEPTH:
        raise EvidenceError("nested-archive-limit")
    if data.startswith(b"\x1f\x8b"):
        # Header can itself contain the original filename.
        findings = scan_bytes(data[:128], denied)
        with gzip.GzipFile(fileobj=io.BytesIO(data)) as source:
            return findings | inspect(budget.read(source), denied, budget, depth + 1)
    if data.startswith((b"PK\x03\x04", b"PK\x05\x06")):
        findings = set()
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            findings |= scan_bytes(z.comment, denied)
            for info in z.infolist():
                findings |= scan_bytes(info.filename.encode() + b"\n" + info.comment + info.extra, denied)
                if info.is_dir():
                    continue
                with z.open(info) as source:
                    findings |= inspect(budget.read(source, info.file_size), denied, budget, depth + 1)
        return findings
    if len(data) >= 512 and data[257:262] == b"ustar":
        findings = set()
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as t:
            for member in t:
                fields = [member.name, member.linkname, member.uname, member.gname, json.dumps(member.pax_headers)]
                findings |= scan_bytes("\n".join(fields).encode(), denied)
                if member.uname not in ("", "root", "runner", "local-user", "agent", "evidence"):
                    findings.add("archive-owner")
                if member.isfile():
                    source = t.extractfile(member)
                    if source is None:
                        raise EvidenceError("unreadable-member")
                    with source:
                        findings |= inspect(budget.read(source, member.size), denied, budget, depth + 1)
        return findings
    # UTF-16 is used by some Windows logs; scan decoded text as well as raw bytes.
    findings = scan_bytes(data, denied)
    if data.startswith((b"\xff\xfe", b"\xfe\xff")):
        findings |= scan_bytes(data.decode("utf-16").encode("utf-8"), denied)
    if b"\0" in data[:8192]:
        findings.add("opaque-binary-needs-manual-review")
    return findings


def git_paths(root: Path, base: str | None) -> list[str]:
    def run(*args: str) -> list[str]:
        out = subprocess.check_output(["git", "-C", str(root), *args])
        return [os.fsdecode(p) for p in out.split(b"\0") if p]
    if base is None:
        return sorted(set(run("ls-files", "-z")))
    return sorted(set(run("diff", "--name-only", "-z", f"{base}...HEAD") +
                      run("diff", "--name-only", "-z") + run("diff", "--cached", "--name-only", "-z") +
                      run("ls-files", "--others", "--exclude-standard", "-z")))


def public_commit_email(value: str) -> bool:
    address = value.strip().lower()
    return address == "noreply@github.com" or address.endswith("@users.noreply.github.com")


def commit_identity_violations(root: Path, base: str) -> list[dict[str, object]]:
    output = subprocess.check_output(["git", "-C", str(root), "log", "--format=%H%x09%ae%x09%ce", f"{base}..HEAD"], text=True)
    result = []
    for line in output.splitlines():
        sha, author, committer = line.split("\t")
        if not (public_commit_email(author) and public_commit_email(committer)):
            result.append({"path": f"commit:{sha[:12]}", "findings": ["non-noreply-commit-identity"]})
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("."))
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--base", help="Compare with a Git base, including staged and worktree changes")
    target.add_argument("--all-evidence", action="store_true")
    target.add_argument("--paths", nargs="+", help="Explicit paths to review before publication")
    parser.add_argument("--check-commits", action="store_true", help="Check author/committer email of only commits introduced since --base")
    parser.add_argument("--deny-file", type=Path, help="Private newline-delimited literal identifiers; never commit this file")
    args = parser.parse_args()
    root = args.root.resolve()
    denied = [socket.gethostname().encode()]
    if args.deny_file:
        denied.extend(row.strip() for row in args.deny_file.read_bytes().splitlines() if row.strip())
    paths = args.paths or [p for p in git_paths(root, args.base) if p.startswith(EVIDENCE_PREFIXES)]
    if args.check_commits and not args.base:
        parser.error("--check-commits requires --base")
    result = commit_identity_violations(root, args.base) if args.check_commits else []
    for path in paths:
        f = root / path
        if f.is_symlink() or not f.resolve().is_relative_to(root):
            result.append({"path": path, "findings": ["unsafe-path"]})
            continue
        if not f.is_file():
            if args.paths:
                result.append({"path": path, "findings": ["missing-evidence"]})
            continue
        try:
            if f.stat().st_size > MAX_EXPANDED_BYTES:
                raise EvidenceError("file-size-limit")
            findings = inspect(f.read_bytes(), tuple(denied), Budget())
        except (OSError, ValueError, EOFError, RuntimeError, tarfile.TarError, zipfile.BadZipFile):
            findings = {"unreadable-or-oversize-evidence"}
        if findings:
            # Avoid echoing identifiers from unexpected path names. The ordinal
            # can be matched to the locally verified path list, not CI log data.
            result.append({"path": path if not scan_bytes(path.encode(), tuple(denied)) else "<redacted-path>", "findings": sorted(findings)})
    print(json.dumps({"checked": len(paths), "violations": result}, indent=2))
    return int(bool(result))


if __name__ == "__main__":
    sys.exit(main())
