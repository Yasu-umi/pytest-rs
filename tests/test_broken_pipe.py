"""Regression tests for a stdout closed early, `pytest-rs ... | head` (#153).

pytest stops the run with exit status 1 and prints nothing (`console_main`
catches the BrokenPipeError). pytest-rs used to panic in `println!` and exit
with 101, or report a plugin's BrokenPipeError as an INTERNAL ERROR.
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

MANY_TESTS = textwrap.dedent(
    """
    import pytest

    @pytest.mark.parametrize("i", range(3000))
    def test_x(i):
        print("x" * 100)
    """
)


class TestBrokenPipe(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def run_head(project: Path, *args: str) -> tuple[int, str]:
        """Run with stdout read for one line and then closed, like `| head -1`."""
        proc = subprocess.Popen(
            [str(BINARY), "-p", "no:cacheprovider", *args],
            cwd=project,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert proc.stdout is not None and proc.stderr is not None
        proc.stdout.readline()
        proc.stdout.close()
        with proc.stderr:
            stderr = proc.stderr.read()
        return proc.wait(timeout=120), stderr

    def test_closed_stdout_ends_the_run_like_pytest(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp)
            (project / "test_many.py").write_text(MANY_TESTS)
            for args in (["-v"], ["-v", "-s"], ["-q"], ["-v", "-n", "2"]):
                with self.subTest(args=args):
                    self.assertEqual(self.run_head(project, *args), (1, ""))

    def test_a_plugin_writing_to_the_closed_stdout_ends_the_run_like_pytest(self) -> None:
        """The BrokenPipeError raised in Python is not an INTERNAL ERROR."""
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp)
            (project / "test_one.py").write_text("def test_one():\n    pass\n")
            (project / "conftest.py").write_text(
                textwrap.dedent(
                    """
                    def pytest_terminal_summary(terminalreporter):
                        for i in range(5000):
                            terminalreporter.write_line(f"line {i}")
                    """
                )
            )
            self.assertEqual(self.run_head(project, "-q"), (1, ""))

    def test_a_tests_own_broken_pipe_is_an_ordinary_failure(self) -> None:
        """With stdout open, a BrokenPipeError is not mistaken for it."""
        with tempfile.TemporaryDirectory() as tmp:
            project = Path(tmp)
            (project / "test_pipe.py").write_text(
                textwrap.dedent(
                    """
                    def test_pipe():
                        raise BrokenPipeError(32, "Broken pipe")

                    def test_after():
                        pass
                    """
                )
            )
            result = subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-q"],
                cwd=project,
                capture_output=True,
                text=True,
                timeout=120,
            )
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("1 failed, 1 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
