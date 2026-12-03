"""Regression tests for the scope of the xdist fixtures (#166).

pytest-xdist 3.8 defines `worker_id` and `testrun_uid` with
`scope="session"`, so a session fixture (a per-worker database or directory)
can request them. pytest-rs's `worker_id` was function-scoped, which made
that a ScopeMismatch error.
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
    import os

    import pytest

    @pytest.fixture(scope="session")
    def per_worker(worker_id, testrun_uid):
        return worker_id, testrun_uid

    @pytest.mark.parametrize("i", range(4))
    def test_per_worker(per_worker, i):
        worker_id, testrun_uid = per_worker
        assert worker_id == os.environ.get("PYTEST_XDIST_WORKER", "master")
        assert testrun_uid
    """
)


class TestXdistFixtureScopes(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def run_with(*args: str) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_scopes.py").write_text(TESTS)
            return subprocess.run(
                [str(BINARY), "-p", "no:cacheprovider", *args, "test_scopes.py"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )

    def test_a_session_fixture_can_use_them(self) -> None:
        for args in ([], ["-n", "2"]):
            with self.subTest(args=args):
                result = self.run_with("-q", *args)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("4 passed", result.stdout)

    def test_fixtures_lists_them_like_xdist(self) -> None:
        out = self.run_with("--fixtures").stdout
        for line in (
            "worker_id [session scope]",
            "    Return the id of the current worker ('gw0', 'gw1', etc) or 'master'",
            "testrun_uid [session scope]",
            "    Return the unique id of the current test.",
        ):
            self.assertIn(line, out)


if __name__ == "__main__":
    unittest.main()
