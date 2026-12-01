"""Regression tests for the verbosity a failed comparison is explained with
(#159).

pytest's assertion plugin points `_pytest.assertion.util._config` at the
running item's config, and the explanation reads the verbosity from it when a
comparison fails, so a test that changes `config.option.verbose` gets the
full diff. pytest-rs read the level fixed at startup.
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
    import pytest

    pytest_plugins = ["pytester"]

    def failure(left, right):
        with pytest.raises(AssertionError) as excinfo:
            assert left == right
        return str(excinfo.value)

    def where_failure(items):
        with pytest.raises(AssertionError) as excinfo:
            assert len(items) == 3
        return str(excinfo.value)

    LEFT = list(range(100))
    RIGHT = list(range(1, 101))

    def test_raised_verbosity_gives_the_full_diff(pytestconfig):
        assert "Use -v to get more diff" in failure(LEFT, RIGHT)
        pytestconfig.option.verbose = 2
        try:
            assert "Full diff:" in failure(LEFT, RIGHT)
        finally:
            pytestconfig.option.verbose = 0

    def test_raised_verbosity_gives_full_where_reprs(pytestconfig):
        # No explanation for ints: the "+  where 100 = len([...])" line shows
        # the list, cut short unless the verbosity is raised.
        assert "99]" not in where_failure(LEFT)
        pytestconfig.option.verbose = 2
        try:
            assert "99]" in where_failure(LEFT)
        finally:
            pytestconfig.option.verbose = 0

    def test_outer_config_after_a_nested_run(pytester):
        pytester.makepyfile("def test_ok():\\n    pass\\n")
        pytester.inline_run("-vv").assertoutcome(passed=1)
        assert "Use -v to get more diff" in failure(LEFT, RIGHT)
    """
)


class TestAssertRuntimeVerbosity(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    def test_explanations_follow_the_running_config(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_verbosity.py").write_text(TESTS)
            result = subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-q", "test_verbosity.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
                # On CI pytest always gives the full diff, whatever the level.
                env={k: v for k, v in os.environ.items() if k not in ("CI", "BUILD_NUMBER")},
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("3 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
