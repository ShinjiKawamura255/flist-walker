"""Run POSIX-only unittest cases in the same checkout under WSL on Windows."""
from functools import wraps
import os
from pathlib import Path
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[2]


def posix_case(method):
    if os.name != "nt":
        return method

    @wraps(method)
    def run(self):
        module = Path(method.__code__.co_filename).stem
        name = f"scripts.tests.{module}.{method.__qualname__}"
        try:
            result = subprocess.run(
                ["wsl.exe", "--cd", str(ROOT), "--exec", "python3", "-B",
                 "-m", "scripts.tests.posix_case", name],
                cwd=ROOT, capture_output=True, encoding="utf-8", errors="replace",
                timeout=120,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            self.fail(f"Could not run {name} in WSL with Python 3: {error}")
        if result.returncode or name not in result.stdout.splitlines():
            self.fail(f"WSL {name} exited {result.returncode}\n{result.stdout}{result.stderr}")

    return run


if __name__ == "__main__":
    if os.name != "posix" or len(sys.argv) != 2:
        sys.exit("Expected one unittest name on a POSIX host")
    suite = unittest.defaultTestLoader.loadTestsFromName(sys.argv[1])
    if suite.countTestCases() != 1:
        sys.exit("Expected exactly one test case")
    result = unittest.TextTestRunner().run(suite)
    if not result.wasSuccessful() or result.testsRun != 1 or result.skipped:
        sys.exit(1)
    print(sys.argv[1])
