"""Regression tests for conformance/runner.py's `--check` gate (#152).

`--check` used to compare only the files pinned in expected/<suite>.toml, so
a file that died (timed out, crashed) went unnoticed when it was not pinned:
a partially passing file, or any file of a suite with no pins yet.
"""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).parent.parent


class TestConformanceCheck(unittest.TestCase):
    runner: ModuleType

    @classmethod
    def setUpClass(cls) -> None:
        spec = importlib.util.spec_from_file_location(
            "conformance_runner", ROOT / "conformance" / "runner.py"
        )
        assert spec is not None and spec.loader is not None
        cls.runner = importlib.util.module_from_spec(spec)
        # dataclasses resolves the module's annotations through sys.modules.
        sys.modules[spec.name] = cls.runner
        spec.loader.exec_module(cls.runner)

    def suite(self, name: str) -> object:
        return self.runner.Suite(name, {"tag": "v0", "testpaths": ["tests"]})

    def result(self, file: str, status: str, **counts: int) -> object:
        exit_code = {"passed": 0, "failed": 1, "error": 3, "timeout": None}[status]
        return self.runner.FileResult(file=file, status=status, exit_code=exit_code, **counts)

    def test_an_unpinned_file_that_died_is_a_regression(self) -> None:
        # No expected/<name>.toml: nothing pinned at all.
        suite = self.suite("no-such-suite")
        violations = self.runner.check_suite(
            suite,
            [
                self.result("tests/test_hung.py", "timeout"),
                self.result("tests/test_crashed.py", "error"),
                self.result("tests/test_partial.py", "failed", passed=40, failed=2),
                self.result("tests/test_ok.py", "passed", passed=3),
            ],
        )
        self.assertEqual(
            violations,
            [
                "no-such-suite: tests/test_hung.py: died (timeout, exit None) "
                "before running any test",
                "no-such-suite: tests/test_crashed.py: died (error, exit 3) "
                "before running any test",
            ],
        )

    def test_a_pinned_file_is_reported_once(self) -> None:
        # pytest's pins include testing/test_assertion.py as passed.
        suite = self.suite("pytest")
        violations = self.runner.check_suite(
            suite, [self.result("testing/test_assertion.py", "timeout")]
        )
        self.assertIn("pytest: testing/test_assertion.py: expected passed, got timeout", violations)
        self.assertEqual(
            [v for v in violations if "testing/test_assertion.py" in v],
            ["pytest: testing/test_assertion.py: expected passed, got timeout"],
        )


if __name__ == "__main__":
    unittest.main()
