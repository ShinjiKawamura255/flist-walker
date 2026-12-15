from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
try:
    import verify_macos as VERIFY
finally:
    sys.path.pop(0)

HEAD = "a" * 40
RUST = f"host: aarch64-apple-darwin\nrelease: {VERIFY.PINNED_RUST}\n"


class MacVerificationTests(unittest.TestCase):
    def setUp(self):
        mac = patch.object(VERIFY.sys, "platform", "darwin")
        mac.start()
        self.addCleanup(mac.stop)

    def test_only_clean_exact_head_and_pinned_mac_can_start(self):
        for head, replies in (
            (HEAD[:8], []),
            (HEAD, ["b" * 40]),
            (HEAD, [HEAD, "?? untracked"]),
            (HEAD, [HEAD, "", RUST.replace("aarch64", "x86_64")]),
            (HEAD, [HEAD, "", RUST.replace(VERIFY.PINNED_RUST, "1.0.0")]),
        ):
            with self.subTest(replies=replies), patch.object(VERIFY, "read", side_effect=replies), \
                    patch.object(VERIFY.subprocess, "run") as run:
                with self.assertRaises(ValueError):
                    VERIFY.verify(head)
                run.assert_not_called()

    def test_rechecks_identity_after_all_three_blocking_commands(self):
        for end, ok in (([HEAD, ""], True), (["c" * 40], False), ([HEAD, " M dirty"], False)):
            with self.subTest(end=end), patch.object(VERIFY, "read", side_effect=[HEAD, "", RUST, *end]), \
                    patch.object(VERIFY.subprocess, "run") as run:
                if ok:
                    VERIFY.verify(HEAD)
                else:
                    with self.assertRaises(ValueError):
                        VERIFY.verify(HEAD)
                self.assertEqual([call.args[0] for call in run.call_args_list], [
                    ["cargo", "test", "--locked"],
                    ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
                    ["cargo", "build", "--release", "--locked"],
                ])
                for call in run.call_args_list:
                    self.assertTrue(call.kwargs["check"])
                    self.assertEqual(call.kwargs["cwd"], VERIFY.ROOT / "rust")
                    self.assertEqual(call.kwargs["env"]["CARGO_BUILD_TARGET"], "aarch64-apple-darwin")

    def test_failure_stops_before_next_command(self):
        with patch.object(VERIFY, "read", side_effect=[HEAD, "", RUST]), \
                patch.object(VERIFY.subprocess, "run", side_effect=subprocess.CalledProcessError(1, "cargo")) as run:
            with self.assertRaises(subprocess.CalledProcessError):
                VERIFY.verify(HEAD)
            self.assertEqual(run.call_count, 1)
