"""Regression tests for `--full-trace` (#163).

pytest accepts both `--fulltrace` and `--full-trace` (and its KeyboardInterrupt
banner says "use --full-trace"); pytest-rs accepted only `--fulltrace` and
rejected the other spelling as a usage error.
"""

from __future__ import annotations

import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
# PYTEST_RS_BIN selects a binary built for another Python (see conformance/runner.py).
BINARY = Path(os.environ.get("PYTEST_RS_BIN") or ROOT / "target" / "debug" / "pytest-rs-bin")

TESTS = textwrap.dedent(
    """
    def helper():
        __tracebackhide__ = True
        assert 0

    def test_fail(pytestconfig):
        print("fulltrace:", pytestconfig.option.fulltrace, pytestconfig.getoption("fulltrace"))
        helper()
    """
)


class TestFullTraceOption(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def run_with(*args: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_trace.py").write_text(TESTS)
            return subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-q", "-s", *args, "test_trace.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )

    def test_both_spellings_turn_on_the_full_trace(self) -> None:
        results = {flag: self.run_with(flag) for flag in ("--fulltrace", "--full-trace")}
        for flag, result in results.items():
            with self.subTest(flag):
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("fulltrace: True True", result.stdout)
                # The hidden helper frame is shown, as with pytest's flag.
                self.assertIn("__tracebackhide__ = True", result.stdout)

    def test_without_the_flag_hidden_frames_stay_hidden(self) -> None:
        result = self.run_with()
        self.assertIn("fulltrace: False False", result.stdout)
        self.assertNotIn("__tracebackhide__ = True", result.stdout)


if __name__ == "__main__":
    unittest.main()
