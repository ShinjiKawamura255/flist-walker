#!/usr/bin/env python3
"""Pre-publication evidence check. Never print matched values or archive member names."""
from __future__ import annotations

import argparse
import hashlib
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
import zlib

MAX_EXPANDED_BYTES = 1024 * 1024 * 1024
MAX_DEPTH = 5
EVIDENCE_PREFIXES = ("docs/history/", "docs/releases/", "docs/gui-test-results/")
# Scan documentation as well as evidence. Product code, third-party license
# files and test fixtures remain subject to the separate publication review.
DOCUMENT_NAMES = {"AGENTS.md", "README.md", "README-ja.md", "CHANGELOG.md", ".github/pull_request_template.md", ".github/release-template.md"}
# Each reviewed exception is bound to exact bytes, exact path, and specific
# non-credential rule(s). The trusted-policy rollout protects this table.
EXACT_SAFE_EXCEPTIONS: dict[tuple[str, str], frozenset[str]] = {}
EXCEPTION_RULES = frozenset({"user-home", "email-address", "private-ipv4", "machine-name"})
SAFE_HOME_USERS = {"local-user", "runner", "runneradmin", "agent", "tester", "alice", "bob", "user", "<user>", "example", "synthetic", "*"}
HOME = re.compile(rb'(?:(?:/Users/|/home/)|(?i:[a-z]:[\\/]+Users[\\/]+))([^\\/\s"\x27<>|:`]+)')
EMAIL = re.compile(rb'(?i)\b[A-Z0-9._%+-]{1,64}@[A-Z0-9.-]{1,190}\.[A-Z]{2,24}\b')
LAN = re.compile(rb'(?<![\d.])(?:10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2})(?![\d.])')
SECRET = re.compile(rb'(?:-----BEGIN (?:[A-Z]+ )*PRIVATE KEY-----|\b(?:gh[pousr]_[a-zA-Z0-9]{30,}|github_pat_[a-zA-Z0-9_]{30,}|sk-(?:proj-|svcacct-)?[a-zA-Z0-9_-]{30,}|AKIA[A-Z0-9]{16}|AIza[0-9A-Za-z_-]{35}|xox[baprs]-[A-Za-z0-9-]{20,}))')
CREDENTIAL_ASSIGNMENT = re.compile(rb'(?i)\b(?:api[_-]?key|access[_-]?token|client[_-]?secret|password|auth[_-]?token|secret[_-]?key)["\x27]?\s*[:=]\s*["\x27][A-Za-z0-9_+/=.-]{16,}["\x27]')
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
    if any(s in data for s in (b"192.168.", b"10.", b"172.")):
        for match in LAN.finditer(data):
            if all(int(octet) <= 255 for octet in match.group().split(b".")):
                findings.add("private-ipv4")
                break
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
        findings = set()
        # Gzip supports concatenated members, each with its own variable-length
        # filename/comment/extra header. Never assume a fixed-size prefix.
        remaining = data
        payload = bytearray()
        while remaining:
            if len(remaining) < 10 or remaining[:2] != b"\x1f\x8b":
                raise EvidenceError("invalid-gzip-member")
            flags = remaining[3]
            offset = 10
            if flags & 4:
                if len(remaining) < offset + 2:
                    raise EvidenceError("truncated-gzip-extra")
                size = int.from_bytes(remaining[offset:offset + 2], "little")
                offset += 2 + size
            for flag in (8, 16):
                if flags & flag:
                    end = remaining.find(b"\0", offset)
                    if end < 0:
                        raise EvidenceError("truncated-gzip-header")
                    offset = end + 1
            if flags & 2:
                offset += 2
            if offset > len(remaining):
                raise EvidenceError("truncated-gzip-header")
            findings |= scan_bytes(remaining[:offset], denied)
            decoder = zlib.decompressobj(wbits=31)
            expanded = decoder.decompress(remaining, budget.remaining + 1)
            budget.remaining -= len(expanded)
            if budget.remaining < 0:
                raise EvidenceError("expanded-size-limit")
            if not decoder.eof:
                raise EvidenceError("incomplete-gzip-member")
            payload.extend(expanded)
            remaining = decoder.unused_data.lstrip(b"\0")
        return findings | inspect(bytes(payload), denied, budget, depth + 1)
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
                if member.gname not in ("", "root", "runner", "local-user", "agent", "evidence", "wheel", "staff", "users"):
                    findings.add("archive-group")
                if member.isfile():
                    source = t.extractfile(member)
                    if source is None:
                        raise EvidenceError("unreadable-member")
                    with source:
                        findings |= inspect(budget.read(source, member.size), denied, budget, depth + 1)
        return findings
    # Reject invalid text and opaque binary regardless of where a NUL occurs.
    # BOM-marked UTF-16 is accepted as Windows text, not as arbitrary binary.
    findings = scan_bytes(data, denied)
    try:
        decoded = data.decode("utf-16" if data.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8")
        if data.startswith((b"\xff\xfe", b"\xfe\xff")):
            findings |= scan_bytes(decoded.encode("utf-8"), denied)
        if re.search(r"[\x00-\x07\x0b\x0e-\x1a\x1c-\x1f]", decoded):
            findings.add("opaque-binary-needs-manual-review")
    except UnicodeError:
        findings.add("opaque-binary-needs-manual-review")
    return findings



def git(root: Path, *args: str) -> bytes:
    return subprocess.check_output(["git", "-C", str(root), *args], stderr=subprocess.DEVNULL)


def path_list(data: bytes) -> list[str]:
    return [os.fsdecode(p) for p in data.split(b"\0") if p]


def publication_paths(paths: list[str]) -> list[str]:
    return sorted({p for p in paths if p.startswith(("docs/", ".github/ISSUE_TEMPLATE/")) or p in DOCUMENT_NAMES})


def permitted_findings(path: str, data: bytes, findings: set[str]) -> set[str]:
    allowed = EXACT_SAFE_EXCEPTIONS.get((path, hashlib.sha256(data).hexdigest()), frozenset())
    return findings - (allowed & EXCEPTION_RULES)


def git_paths(root: Path, base: str | None) -> list[str]:
    if base is None:
        return sorted(set(path_list(git(root, "ls-files", "-z"))))
    return sorted(set(path_list(git(root, "diff", "--name-only", "-z", f"{base}...HEAD")) +
                      path_list(git(root, "diff", "--name-only", "-z")) +
                      path_list(git(root, "diff", "--cached", "--name-only", "-z")) +
                      path_list(git(root, "ls-files", "--others", "--exclude-standard", "-z"))))


def inspect_blob(root: Path, oid: str, denied: tuple[bytes, ...], cache: dict[str, tuple[str, set[str]]]) -> tuple[str, set[str]]:
    if oid not in cache:
        if int(git(root, "cat-file", "-s", oid)) > MAX_EXPANDED_BYTES:
            cache[oid] = ("", {"file-size-limit"})
        else:
            data = git(root, "cat-file", "blob", oid)
            cache[oid] = (hashlib.sha256(data).hexdigest(), inspect(data, denied, Budget()))
    return cache[oid]


def inspect_git_entry(root: Path, path: str, revision: str | None, denied: tuple[bytes, ...],
                      cache: dict[str, tuple[str, set[str]]]) -> set[str] | None:
    literal = ":(literal)" + path
    if revision is None:
        records = path_list(git(root, "ls-files", "--stage", "-z", "--", literal))
        if not records:
            return None
        if len(records) != 1:
            raise EvidenceError("unmerged-index")
        mode, oid, stage = records[0].split("\t", 1)[0].split()
        if stage != "0":
            raise EvidenceError("unmerged-index")
    else:
        records = path_list(git(root, "ls-tree", "-z", revision, "--", literal))
        if not records:
            return None
        if len(records) != 1:
            raise EvidenceError("ambiguous-tree-entry")
        mode, kind, oid = records[0].split("\t", 1)[0].split()
        if kind != "blob":
            return {"unsafe-git-entry"}
    if mode not in ("100644", "100755"):
        return {"unsafe-git-entry"}
    digest, findings = inspect_blob(root, oid, denied, cache)
    return findings - (EXACT_SAFE_EXCEPTIONS.get((path, digest), frozenset()) & EXCEPTION_RULES)


def public_commit_email(value: str) -> bool:
    address = value.strip().lower()
    return address == "noreply@github.com" or address.endswith("@users.noreply.github.com")


def commit_identity_violations(root: Path, base: str, head: str = "HEAD", denied: tuple[bytes, ...] = ()) -> list[dict[str, object]]:
    output = subprocess.check_output(["git", "-C", str(root), "log", "--format=%H%x09%ae%x09%ce", f"{base}..{head}"], text=True, stderr=subprocess.DEVNULL)
    result = []
    for line in output.splitlines():
        sha, author, committer = line.split("\t")
        msg_findings = scan_bytes(git(root, "show", "-s", "--format=%B", sha), denied)
        if msg_findings:
            result.append({"path": f"commit:{sha[:12]}", "findings": sorted(msg_findings | {"commit-message"})})
        if not (public_commit_email(author) and public_commit_email(committer)):
            result.append({"path": f"commit:{sha[:12]}", "findings": ["non-noreply-commit-identity"]})
    return result


def peel_publication_ref(root: Path, value: str, denied: tuple[bytes, ...]) -> tuple[str, list[dict[str, object]]]:
    """Examine every annotated tag before peeling it to its commit."""
    oid = git(root, "rev-parse", "--verify", value).decode().strip()
    result: list[dict[str, object]] = []
    for _ in range(MAX_DEPTH + 1):
        kind = git(root, "cat-file", "-t", oid).decode().strip()
        if kind == "commit":
            return oid, result
        if kind != "tag" or int(git(root, "cat-file", "-s", oid)) > MAX_EXPANDED_BYTES:
            raise EvidenceError("unsupported-ref-object")
        data = git(root, "cat-file", "tag", oid)
        header, separator, _ = data.partition(b"\n\n")
        if not separator:
            raise EvidenceError("invalid-tag-object")
        tagger = re.findall(rb"(?m)^tagger [^\n]*<([^<>\n]+)> [0-9]+ [+-][0-9]{4}$", header)
        target = re.findall(rb"(?m)^object ([0-9a-f]{40})$", header)
        kinds = re.findall(rb"(?m)^type (commit|tag)$", header)
        findings = scan_bytes(data, denied)
        if len(tagger) != 1 or not public_commit_email(tagger[0].decode("utf-8", "replace")):
            findings.add("non-noreply-tag-identity")
        if findings:
            result.append({"path": f"tag:{oid[:12]}", "findings": sorted(findings | {"tag-metadata"})})
        if len(target) != 1 or len(kinds) != 1:
            raise EvidenceError("invalid-tag-target")
        oid = target[0].decode("ascii")
        if git(root, "cat-file", "-t", oid).strip() != kinds[0]:
            raise EvidenceError("tag-target-type-mismatch")
    raise EvidenceError("tag-nesting-limit")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("."))
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--base", help="Compare with a Git base, including staged and worktree changes")
    target.add_argument("--all-evidence", action="store_true")
    target.add_argument("--paths", nargs="+", help="Explicit paths to review before publication")
    parser.add_argument("--head", default="HEAD", help="Exact Git head to check (requires --commits-only)")
    parser.add_argument("--commits-only", action="store_true", help="Check only Git objects, not index/worktree (CI and pre-push)")
    parser.add_argument("--ref-name", action="append", default=[], help="Local/remote ref names to inspect (commits-only)")
    parser.add_argument("--redact-paths", action="store_true", help="Do not emit any path names (CI)")
    parser.add_argument("--check-commits", action="store_true", help="Check author/committer email of only commits introduced since --base")
    parser.add_argument("--deny-file", type=Path, help="Private newline-delimited literal identifiers; never commit this file")
    args = parser.parse_args()
    root = args.root.resolve()
    denied = [socket.gethostname().encode()]
    if args.deny_file:
        denied.extend(row.strip() for row in args.deny_file.read_bytes().splitlines() if row.strip())
    if args.commits_only and not (args.base and args.check_commits):
        parser.error("--commits-only requires --base and --check-commits")
    if (args.head != "HEAD" or args.ref_name) and not args.commits_only:
        parser.error("--head requires --commits-only")
    tag_violations: list[dict[str, object]] = []
    denied = tuple(denied)
    if args.commits_only:
        # Require real connected commits, never treat an unknown/zero base as
        # an empty range. In CI the checkout is full, not shallow.
        base = git(root, "rev-parse", "--verify", args.base + "^{commit}").decode().strip()
        head, tag_violations = peel_publication_ref(root, args.head, denied)
        git(root, "merge-base", base, head)
        args.base, args.head = base, head
    paths = [] if args.commits_only else (args.paths or publication_paths(git_paths(root, args.base)))
    if args.check_commits and not args.base:
        parser.error("--check-commits requires --base")
    result = tag_violations + (commit_identity_violations(root, args.base, args.head, denied) if args.check_commits else [])
    for name in args.ref_name:
        findings = scan_bytes(os.fsencode(name), denied)
        if findings:
            result.append({"path": "<redacted-ref>", "findings": sorted(findings | {"private-ref-name"})})
    errors = (OSError, ValueError, EOFError, RuntimeError, subprocess.CalledProcessError,
              tarfile.TarError, zipfile.BadZipFile, zlib.error)
    cache: dict[str, tuple[str, set[str]]] = {}
    checked_git = 0

    def record(path: str, source: str, findings: set[str]) -> None:
        path_findings = scan_bytes(os.fsencode(path), denied)
        if path_findings:
            findings = findings | {"private-path-name"} | path_findings
        if findings:
            result.append({"path": "<redacted-path>" if path_findings or args.redact_paths else path,
                           "source": source, "findings": sorted(findings)})

    # A safe worktree cannot mask a private index blob or an earlier published
    # commit. Scan every changed evidence entry in every introduced commit.
    # Deleted entries are already absent at that revision and are not published anew.
    if args.base:
        commits = git(root, "rev-list", "--reverse", f"{args.base}..{args.head}").decode().splitlines()
        if args.commits_only:
            shallow_file = Path(os.fsdecode(git(root, "rev-parse", "--git-path", "shallow")).strip())
            if not shallow_file.is_absolute():
                shallow_file = root / shallow_file
            if shallow_file.is_file() and set(shallow_file.read_text().splitlines()) & set(commits):
                raise EvidenceError("incomplete-commit-history")
        for sha in commits:
            changed = publication_paths(path_list(git(root, "diff-tree", "--root", "-r", "-m",
                                                   "--no-commit-id", "--name-only", "-z", sha)))
            for path in changed:
                try:
                    findings = inspect_git_entry(root, path, sha, denied, cache)
                except errors:
                    findings = {"unreadable-or-oversize-evidence"}
                if findings is not None:
                    checked_git += 1
                    record(path, f"commit:{sha[:12]}", findings)
        for path in ([] if args.commits_only else publication_paths(path_list(git(root, "diff", "--cached", "--name-only", "-z")))):
            try:
                findings = inspect_git_entry(root, path, None, denied, cache)
            except errors:
                findings = {"unreadable-or-oversize-evidence"}
            if findings is not None:
                checked_git += 1
                record(path, "index", findings)

    for path in paths:
        f = root / path
        if f.is_symlink() or not f.resolve().is_relative_to(root):
            record(path, "worktree", {"unsafe-path"})
            continue
        if not f.is_file():
            if args.paths:
                record(path, "worktree", {"missing-evidence"})
            continue
        try:
            if f.stat().st_size > MAX_EXPANDED_BYTES:
                raise EvidenceError("file-size-limit")
            data = f.read_bytes()
            findings = permitted_findings(path, data, inspect(data, denied, Budget()))
        except errors:
            findings = {"unreadable-or-oversize-evidence"}
        record(path, "worktree", findings)

    print(json.dumps({"checked": len(paths), "checked_git_entries": checked_git, "violations": result}, indent=2))
    return int(bool(result))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError):
        # Git failures can contain private values in their diagnostic context.
        print(json.dumps({"error": "publication-check-unavailable"}))
        sys.exit(1)
