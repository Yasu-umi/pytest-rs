"""Regression tests for the "+  where" lines of a failed comparison (#159).

pytest's `_call_reprcompare` returns a pytest_assertrepr_compare explanation
(a sequence diff, approx's mismatch table, ...) in place of the comparison's
own explanation, so the operands' "+  where" breakdown is shown only when no
such explanation exists. pytest-rs appended it in both cases.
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

    def f():
        return [2, 3]

    def g():
        return 2

    def test_sequence_diff():
        assert f() == [1, 3]

    def test_approx_mismatch():
        assert f() == pytest.approx([1.0, 3.0])

    def test_approx_sizes():
        assert f() == pytest.approx([1.0])

    def test_no_explanation():
        assert g() == 3
    """
)


class TestAssertWhereLines(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_where.py").write_text(TESTS)
            result = subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-q", "test_where.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )
        cls.sections = {
            name: section
            for section in result.stdout.split("\n_")
            for name in ("sequence_diff", "approx_mismatch", "approx_sizes", "no_explanation")
            if f" test_{name} " in section.split("\n", 1)[0]
        }

    def test_an_explained_comparison_has_no_where_lines(self) -> None:
        for name in ("sequence_diff", "approx_mismatch", "approx_sizes"):
            with self.subTest(name):
                section = self.sections[name]
                self.assertIn("E         ", section)
                self.assertNotIn("+  where", section)

    def test_an_unexplained_comparison_keeps_its_where_line(self) -> None:
        self.assertIn("E        +  where 2 = g()", self.sections["no_explanation"])


if __name__ == "__main__":
    unittest.main()
