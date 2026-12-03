"""Regression tests for pytest's other option spellings (#165).

pytest 9.2 accepts `--collectonly`, `--keepduplicates`, `--setuponly`,
`--setupplan`, `--setupshow` and `--trace-config` besides the spellings
pytest-rs knew, and has `--code-highlight {yes,no}` (whether colored output
also highlights source with pygments). pytest-rs rejected all of them as
usage errors, and its `config.option` lacked `keepduplicates`, `setuponly`,
`setupplan`, `setupshow` and `code_highlight`. The expected values below are
pytest 9.2's for the same command lines.
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
# PYTEST_RS_BIN selects a binary built for another Python (see conformance/runner.py).
BINARY = Path(os.environ.get("PYTEST_RS_BIN") or ROOT / "target" / "debug" / "pytest-rs-bin")

NAMES = [
    "collectonly",
    "keepduplicates",
    "setuponly",
    "setupplan",
    "setupshow",
    "traceconfig",
    "code_highlight",
]

CONFTEST = textwrap.dedent(
    f"""
    import json

    def pytest_configure(config):
        values = {{
            name: [getattr(config.option, name), config.getoption(name)]
            for name in {NAMES!r}
        }}
        print("OPTIONS " + json.dumps(values))
    """
)

DEFAULTS = {
    "collectonly": False,
    "keepduplicates": False,
    "setuponly": False,
    "setupplan": False,
    "setupshow": False,
    "traceconfig": False,
    "code_highlight": "yes",
}

# Each spelling and the values pytest gives the options it changes
# (--setupplan implies --setuponly, which implies --setupshow).
CASES = {
    "--collectonly": {"collectonly": True},
    "--collect-only": {"collectonly": True},
    "--keepduplicates": {"keepduplicates": True},
    "--keep-duplicates": {"keepduplicates": True},
    "--setuponly": {"setuponly": True, "setupshow": True},
    "--setup-only": {"setuponly": True, "setupshow": True},
    "--setupplan": {"setupplan": True, "setuponly": True, "setupshow": True},
    "--setup-plan": {"setupplan": True, "setuponly": True, "setupshow": True},
    "--setupshow": {"setupshow": True},
    "--setup-show": {"setupshow": True},
    "--trace-config": {"traceconfig": True},
    "--traceconfig": {"traceconfig": True},
    "--code-highlight=no": {"code_highlight": "no"},
    "--code-highlight=yes": {},
}


class TestOptionSpellings(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def run_with(*args: str, conftest: str = CONFTEST) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "conftest.py").write_text(conftest)
            Path(tmp, "test_it.py").write_text("def test_it():\n    x = 1\n    assert x == 2\n")
            return subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-s", *args, "test_it.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )

    def options(self, *args: str) -> dict[str, list[object]]:
        result = self.run_with(*args)
        lines = [line for line in result.stdout.splitlines() if line.startswith("OPTIONS ")]
        self.assertEqual(len(lines), 1, result.stdout + result.stderr)
        return json.loads(lines[0].removeprefix("OPTIONS "))

    def test_each_spelling_sets_the_options_like_pytest(self) -> None:
        for flag, changed in {"(none)": {}, **CASES}.items():
            with self.subTest(flag):
                args = () if flag == "(none)" else (flag,)
                expected = {name: [value, value] for name, value in {**DEFAULTS, **changed}.items()}
                self.assertEqual(self.options(*args), expected)

    def test_an_invalid_code_highlight_is_a_usage_error(self) -> None:
        result = self.run_with("--code-highlight=maybe")
        self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
        self.assertIn(
            "argument --code-highlight: invalid choice: 'maybe' (choose from 'yes', 'no')",
            result.stderr,
        )

    def test_code_highlight_no_keeps_color_without_highlighting(self) -> None:
        highlighted = "\x1b[94mdef\x1b[39;49;00m"
        colored = self.run_with("--color=yes", conftest="").stdout
        if highlighted not in colored:
            self.skipTest("pygments is not importable by the binary")
        plain = self.run_with("--color=yes", "--code-highlight=no", conftest="").stdout
        self.assertNotIn(highlighted, plain)
        self.assertIn("    def test_it():", plain)
        # Still colored output, only the source is not highlighted.
        self.assertIn("\x1b[31m", plain)

    def test_help_lists_code_highlight_like_pytest(self) -> None:
        out = self.run_with("--help", conftest="").stdout.splitlines()
        color = next(i for i, line in enumerate(out) if line.startswith("  --color=color"))
        self.assertEqual(
            out[color + 1 : color + 4],
            [
                "  --code-highlight={yes,no}",
                "                        Whether code should be highlighted (only if --color is",
                "                        also enabled). Default: yes.",
            ],
        )

    def test_a_nested_run_puts_the_outer_traceback_settings_back(self) -> None:
        """An in-process nested run with its own -l / --full-trace /
        --code-highlight / -vvv leaves the outer run's settings as they were
        (pytester runs it against freshly imported shim modules and restores
        sys.modules afterwards, so the outer `pytest._tb` is never touched)."""
        test = textwrap.dedent(
            """
            pytest_plugins = ["pytester"]

            def settings():
                from pytest import _tb

                return (_tb._code_highlight, _tb._showlocals, _tb._fulltrace, _tb._truncate_args)

            def test_outer(pytester):
                before = settings()
                pytester.makepyfile("def test_ok():\\n    pass\\n")
                pytester.inline_run(
                    "--code-highlight=no", "--showlocals", "--full-trace", "-vvv"
                ).assertoutcome(passed=1)
                assert settings() == before
            """
        )
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_nested.py").write_text(test)
            result = subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", "-q", "test_nested.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("1 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
