import gzip
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tarfile
import unittest
import zipfile

from scripts.check_public_evidence import Budget, EvidenceError, inspect, scan_bytes, public_commit_email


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
