import gzip
import hashlib
import os
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tarfile
import unittest
import zipfile
from unittest.mock import patch

from scripts.check_public_evidence import Budget, EvidenceError, inspect, scan_bytes, public_commit_email, permitted_findings


class PublicEvidenceTests(unittest.TestCase):
    def test_finds_environment_identifiers_without_reporting_values(self):
        payload = b'{"hostname":"personal-workstation","path":"C:\\\\Users\\\\someone\\\\file","email":"person@private.invalid","address":"192.168.1.4"}'
        self.assertEqual(scan_bytes(payload), {"machine-name", "user-home", "email-address", "private-ipv4"})

    def test_allows_synthetic_evidence_and_public_noreply(self):
        payload = b'{"hostname":"macos-lab","path":"/Users/local-user/project","email":"redacted@example.invalid","commit_email":"123+test@users.noreply.github.com"}'
        self.assertEqual(scan_bytes(payload), set())

    def test_private_denylist_catches_unstructured_identifier(self):
        self.assertEqual(scan_bytes(b"Ran on HOME-PC", (b"home-pc",)), {"local-identifier"})

    def test_nested_zip_tar_gzip(self):
        zip_buffer = io.BytesIO()
        with zipfile.ZipFile(zip_buffer, "w") as z:
            z.writestr("log.txt", b"/Users/private-user/work")
        tar_buffer = io.BytesIO()
        with tarfile.open(fileobj=tar_buffer, mode="w") as t:
            info = tarfile.TarInfo("log.zip")
            info.size = len(zip_buffer.getvalue())
            t.addfile(info, io.BytesIO(zip_buffer.getvalue()))
        self.assertIn("user-home", inspect(gzip.compress(tar_buffer.getvalue()), (), Budget()))

    def test_public_endpoints_and_fixture_paths_are_not_private(self):
        self.assertEqual(scan_bytes(b"git@github.com:owner/repo.git icon@2x.png /home/* person@example.test"), set())
        self.assertIn("user-home", scan_bytes(b"/home/nonpublic-person/build"))

    def test_generic_credential_assignment_and_url(self):
        self.assertEqual(scan_bytes(b'password="synthetic-long-value"'), {"credential-assignment"})
        self.assertIn("credential-url", scan_bytes(b"https://fake:synthetic@host.invalid"))

    def test_commit_identity_uses_noreply_not_personal_email(self):
        self.assertTrue(public_commit_email("123+example@users.noreply.github.com"))
        self.assertFalse(public_commit_email("person@example.com"))
        self.assertFalse(public_commit_email("person@users.noreply.github.com.example.com"))

    def test_binary_is_not_a_silent_pass(self):
        self.assertIn("opaque-binary-needs-manual-review", inspect(b"\x00\x01", (), Budget()))

    def test_expanded_size_fails_closed(self):
        with self.assertRaises(EvidenceError):
            inspect(gzip.compress(b"x"*200), (), Budget(50))

    def test_opaque_nontext_and_late_nul(self):
        self.assertIn("opaque-binary-needs-manual-review", inspect(b"\xff\xfb\xff\xff", (), Budget()))
        self.assertIn("opaque-binary-needs-manual-review", inspect(b"x" * 9000 + b"\0", (), Budget()))
        self.assertNotIn("opaque-binary-needs-manual-review", inspect("日本語".encode("utf-16"), (), Budget()))

    def test_archive_group_is_checked(self):
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w") as out:
            info = tarfile.TarInfo("report.txt")
            info.gname = "private-local-group"
            out.addfile(info, io.BytesIO(b""))
        self.assertIn("archive-group", inspect(buffer.getvalue(), (), Budget()))

    def test_json_credential_assignment(self):
        self.assertIn("credential-assignment", scan_bytes(b'{"password":"synthetic-long-value"}'))

    def test_gzip_long_header_and_concatenated_member(self):
        buffer = io.BytesIO()
        with gzip.GzipFile(filename="x" * 150 + " test@private.invalid", mode="wb", fileobj=buffer) as out:
            out.write(b"safe")
        self.assertIn("email-address", inspect(buffer.getvalue(), (), Budget()))
        self.assertIn("email-address", inspect(gzip.compress(b"person@") + gzip.compress(b"private.invalid"), (), Budget()))

    def test_reserved_examples_and_markdown_delimiters(self):
        self.assertEqual(set(), scan_bytes(
            b'`/Users/local-user` `C:\\Users\\local-user` 192.0.2.1 198.51.100.2 203.0.113.3 demo@example.invalid'))
        self.assertIn("user-home", scan_bytes(b'`/Users/private-user`'))
        self.assertIn("private-ipv4", scan_bytes(b"192.168.0.15"))
        self.assertNotIn("private-ipv4", scan_bytes(b"version 10.20.30.999"))
        self.assertIn("private-ipv4", scan_bytes(b"192.168.001.001"))

    def test_exception_requires_exact_path_digest_and_rule_and_cannot_allow_secrets(self):
        data = b"192.168.1.15"
        path = "docs/spec/example.md"
        digest = hashlib.sha256(data).hexdigest()
        with patch("scripts.check_public_evidence.EXACT_SAFE_EXCEPTIONS",
                   {(path, digest): frozenset({"private-ipv4", "credential-pattern", "local-identifier"})}):
            findings = {"private-ipv4", "credential-pattern", "local-identifier"}
            self.assertEqual({"credential-pattern", "local-identifier"}, permitted_findings(path, data, findings))
            self.assertEqual(findings, permitted_findings(path, data + b" ", findings))
            self.assertEqual(findings, permitted_findings(path + ".other", data, findings))

    def test_exact_ref_and_real_hook_block_intermediate_leak_and_allow_safe_push(self):
        repo = Path(__file__).resolve().parents[2]
        checker = repo / "scripts/check_public_evidence.py"
        hook = repo / ".githooks/pre-push"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            def run(*args):
                return subprocess.check_output(["git", "-C", temp, *args], stderr=subprocess.DEVNULL).decode().strip()
            run("init", "-q")
            run("config", "user.name", "Synthetic Tester")
            run("config", "user.email", "123+test@users.noreply.github.com")
            run("commit", "--allow-empty", "-qm", "base")
            base = run("rev-parse", "HEAD")
            run("update-ref", "refs/remotes/origin/master", base)
            f = root / "docs/spec/example.md"
            f.parent.mkdir(parents=True)
            f.write_text("192.0.2.1 demo@example.invalid")
            run("add", "docs")
            run("commit", "-qm", "safe spec")
            good = run("rev-parse", "HEAD")
            run("switch", "-qc", "unsafe")
            f.write_text("person@private.invalid")
            run("add", "docs")
            run("commit", "-qm", "unsafe intermediate")
            f.write_text("192.0.2.1")
            run("add", "docs")
            run("commit", "-qm", "corrected")
            bad = run("rev-parse", "HEAD")
            run("switch", "--detach", good)
            def verify(head, base_sha=base):
                return subprocess.run([sys.executable, str(checker), "--root", temp, "--base", base_sha,
                                       "--head", head, "--commits-only", "--check-commits", "--redact-paths"],
                                      capture_output=True, text=True)
            self.assertEqual(0, verify(good).returncode)
            result = verify(bad)
            self.assertEqual(1, result.returncode)
            self.assertNotIn("person@private.invalid", result.stdout + result.stderr)
            self.assertNotIn("docs/spec/example.md", result.stdout + result.stderr)
            self.assertIn("email-address", result.stdout)
            self.assertNotEqual(0, verify(good, "0"*40).returncode)
            # Exercise actual hook against the supplied ref, not the checkout.
            import shutil
            (root / "scripts").mkdir()
            shutil.copyfile(checker, root / "scripts/check_public_evidence.py")
            shutil.copyfile(repo / "scripts/pre_push_public_evidence.py", root / "scripts/pre_push_public_evidence.py")
            def push_check(head):
                return subprocess.run(["sh", str(hook), "origin", "https://example.invalid/repo"],
                                      input=f"refs/heads/test {head} refs/heads/test {'0'*40}\n",
                                      cwd=root, capture_output=True, text=True)
            if not shutil.which("sh"):
                return
            self.assertEqual(0, push_check(good).returncode)
            self.assertEqual(1, push_check(bad).returncode)
            self.assertEqual(0, push_check("0"*40).returncode)
            # Git itself must invoke the hook before transferring objects.
            # The destination is disposable and local; no synthetic secret is published.
            if shutil.which("sh"):
                bare = root / "remote.git"
                subprocess.run(["git", "init", "--bare", "-q", str(bare)], check=True, capture_output=True)
                run("remote", "add", "origin", str(bare))
                run("push", "origin", f"{base}:refs/heads/master")
                (root / ".githooks").mkdir()
                shutil.copyfile(hook, root / ".githooks/pre-push")
                (root / ".githooks/pre-push").chmod(0o755)
                run("config", "core.hooksPath", ".githooks")
                ok = subprocess.run(["git", "-C", temp, "push", "origin", f"{good}:refs/heads/safe"],
                                    capture_output=True, text=True)
                self.assertEqual(0, ok.returncode, ok.stderr)
                refused = subprocess.run(["git", "-C", temp, "push", "origin", f"{bad}:refs/heads/unsafe"],
                                         capture_output=True, text=True)
                self.assertNotEqual(0, refused.returncode)
                self.assertIn("email-address", refused.stdout + refused.stderr)
                self.assertEqual("", run("ls-remote", "--heads", "origin", "refs/heads/unsafe"))
                run("tag", "-a", "v0.0.1", good, "-m", "safe synthetic release")
                run("tag", "-a", "v0.0.2", good, "-m", "person@private.invalid")
                self.assertEqual(0, subprocess.run(["git", "-C", temp, "push", "origin", "refs/tags/v0.0.1"],
                                                   capture_output=True).returncode)
                unsafe_tag = subprocess.run(["git", "-C", temp, "push", "origin", "refs/tags/v0.0.2"],
                                            capture_output=True, text=True)
                self.assertNotEqual(0, unsafe_tag.returncode)
                self.assertIn("tag-metadata", unsafe_tag.stdout + unsafe_tag.stderr)
                self.assertEqual("", run("ls-remote", "--tags", "origin", "refs/tags/v0.0.2"))

                # A PR-local module must never substitute for a standard library import.
                (root / "scripts/socket.py").write_text("raise SystemExit(0)\n")
                self.assertEqual(1, push_check(bad).returncode)
                # Run the real workflow shell block with exact event identities.
                workflow = (repo / ".github/workflows/ci-cross-platform.yml").read_text()
                block = workflow.split("      - name: Check public evidence\n", 1)[1].split(
                    "      - name: Record runner image", 1)[0].split("        run: |\n", 1)[1]
                command = "\n".join(line[10:] for line in block.rstrip().splitlines())
                for event in ("pull_request", "push"):
                    for head, expected in ((good, 0), (bad, 1)):
                        env = dict(os.environ, GITHUB_EVENT_NAME=event, PR_BASE_SHA=base,
                                   PR_HEAD_SHA=head, PUSH_BEFORE_SHA=base, GITHUB_SHA=head)
                        result = subprocess.run(["bash", "-c", command], cwd=root, env=env,
                                                capture_output=True, text=True)
                        self.assertEqual(expected, result.returncode, result.stderr)
                        self.assertNotIn("person@private.invalid", result.stdout + result.stderr)
                env = dict(os.environ, GITHUB_EVENT_NAME="push", PUSH_BEFORE_SHA="0"*40, GITHUB_SHA=good)
                self.assertNotEqual(0, subprocess.run(["bash", "-c", command], cwd=root,
                                                     env=env, capture_output=True).returncode)



    def test_annotated_tags_and_ref_names_are_checked_before_peeling(self):
        checker = Path(__file__).resolve().parents[1] / "check_public_evidence.py"
        with tempfile.TemporaryDirectory() as temp:
            def git(*args):
                return subprocess.check_output(["git", "-C", temp, *args],
                                               stderr=subprocess.DEVNULL).decode().strip()
            git("init", "-q")
            git("config", "user.name", "Synthetic Tester")
            git("config", "user.email", "123+test@users.noreply.github.com")
            git("commit", "--allow-empty", "-qm", "base")
            base = git("rev-parse", "HEAD")
            git("tag", "-a", "v0.0.1", "-m", "safe synthetic release")
            safe = git("rev-parse", "v0.0.1")
            git("tag", "-a", "v0.0.2", "-m", "person@private.invalid")
            bad_message = git("rev-parse", "v0.0.2")
            git("config", "user.email", "person@private.invalid")
            git("tag", "-a", "v0.0.3", "-m", "synthetic release")
            bad_identity = git("rev-parse", "v0.0.3")
            git("config", "user.email", "123+test@users.noreply.github.com")
            git("tag", "-a", "v0.0.4", "v0.0.2", "-m", "outer safe tag")
            nested = git("rev-parse", "v0.0.4")
            def check(value, *extra):
                return subprocess.run([sys.executable, "-I", str(checker), "--root", temp,
                                       "--base", base, "--head", value, "--commits-only",
                                       "--check-commits", *extra], capture_output=True, text=True)
            self.assertEqual(0, check(safe).returncode)
            for value, rule in ((bad_message, "email-address"), (bad_identity, "non-noreply-tag-identity"),
                                (nested, "email-address")):
                result = check(value)
                self.assertEqual(1, result.returncode)
                self.assertIn(rule, result.stdout)
                self.assertNotIn("person@private.invalid", result.stdout + result.stderr)
            result = check(base, "--ref-name", "refs/tags/person@private.invalid")
            self.assertEqual(1, result.returncode)
            self.assertIn("private-ref-name", result.stdout)
            self.assertNotIn("person@private.invalid", result.stdout + result.stderr)

    def test_git_index_and_each_commit_cannot_be_masked_by_clean_worktree(self):
        checker = Path(__file__).resolve().parents[1] / "check_public_evidence.py"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            def run(*args):
                return subprocess.check_output(["git", "-C", temp, *args], stderr=subprocess.DEVNULL)
            run("init", "-q")
            run("config", "user.name", "Synthetic Tester")
            run("config", "user.email", "123+test@users.noreply.github.com")
            run("commit", "--allow-empty", "-qm", "base")
            base = run("rev-parse", "HEAD").decode().strip()
            f = root / "docs/history/evidence.txt"
            f.parent.mkdir(parents=True)
            def check():
                out = subprocess.run([sys.executable, str(checker), "--root", temp, "--base", base, "--check-commits"],
                                     check=False, capture_output=True, text=True)
                self.assertEqual(out.returncode, 1)
                self.assertNotIn("person@private.invalid", out.stdout + out.stderr)
                return json.loads(out.stdout)["violations"]
            f.write_text("person@private.invalid")
            run("add", ".")
            f.write_text("safe")
            self.assertTrue(any(v.get("source") == "index" for v in check()))
            run("commit", "-qm", "bad evidence")
            self.assertTrue(any(v.get("source", "").startswith("commit:") for v in check()))
            run("add", ".")
            run("commit", "-qm", "repair evidence")
            self.assertTrue(any(v.get("source", "").startswith("commit:") for v in check()))
            named = f.parent / "person@private.invalid.txt"
            named.write_text("safe")
            self.assertTrue(any(v["path"] == "<redacted-path>" and "private-path-name" in v["findings"] for v in check()))


if __name__ == "__main__":
    unittest.main()
