"""Regression tests for removing other builds' shim directories (#156).

Each build extracts its shims to `shims-<version>-<hash>` in the per-user
directory. Every run holds a shared flock on `<dir>.lock`; the first run of a
new build removes the other builds' directories nobody holds and nobody used
within the last hour, and launchers whose interpreter is gone.
"""

from __future__ import annotations

import fcntl
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
# PYTEST_RS_BIN selects a binary built for another Python (see conformance/runner.py).
BINARY = Path(os.environ.get("PYTEST_RS_BIN") or ROOT / "target" / "debug" / "pytest-rs-bin")


class TestShimCleanup(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def run_in(runtime: Path, project: Path) -> subprocess.CompletedProcess[str]:
        """One run whose per-user directory is `runtime/pytest-rs`."""
        return subprocess.run(
            [str(BINARY), "-q", "-p", "no:cacheprovider", "test_ok.py"],
            cwd=project,
            env={**os.environ, "XDG_RUNTIME_DIR": str(runtime)},
            capture_output=True,
            text=True,
            timeout=120,
        )

    @staticmethod
    def old_shims(user_dir: Path, name: str, *, idle: float) -> Path:
        """A shim directory another build left, last used `idle` seconds ago."""
        shims = user_dir / name
        (shims / "pytest").mkdir(parents=True)
        (shims / "pytest" / "__init__.py").write_text("")
        lock = user_dir / f"{name}.lock"
        lock.write_text("")
        then = time.time() - idle
        os.utime(lock, (then, then))
        os.utime(shims, (then, then))
        return shims

    def test_first_run_of_a_build_removes_unused_old_shims(self) -> None:
        with (
            tempfile.TemporaryDirectory() as runtime_tmp,
            tempfile.TemporaryDirectory() as project_tmp,
        ):
            runtime, project = Path(runtime_tmp), Path(project_tmp)
            (project / "test_ok.py").write_text("def test_ok():\n    pass\n")
            user_dir = runtime / "pytest-rs"
            user_dir.mkdir(mode=0o700)
            stale = self.old_shims(user_dir, "shims-0.0.0-0000000000000001", idle=7200)
            recent = self.old_shims(user_dir, "shims-0.0.0-0000000000000002", idle=60)
            held = self.old_shims(user_dir, "shims-0.0.0-0000000000000003", idle=7200)
            gone_python = user_dir / "pytest-rs-00000000000000aa"
            gone_python.write_text(f"#!{runtime / 'no-such-venv' / 'python'}\n")
            live_python = user_dir / "pytest-rs-00000000000000bb"
            live_python.write_text(f"#!{BINARY}\n")

            # Another process still running the build of `held`.
            with open(user_dir / f"{held.name}.lock") as lock:
                fcntl.flock(lock, fcntl.LOCK_SH)
                result = self.run_in(runtime, project)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            self.assertFalse(stale.exists())
            self.assertFalse((user_dir / f"{stale.name}.lock").exists())
            self.assertTrue(recent.exists())
            self.assertTrue((held / "pytest" / "__init__.py").exists())
            self.assertFalse(gone_python.exists())
            self.assertTrue(live_python.exists())
            own = [
                p.name for p in user_dir.glob("shims-*") if p.is_dir() and p not in (recent, held)
            ]
            self.assertEqual(len(own), 1, own)
            self.assertTrue((user_dir / f"{own[0]}.lock").exists())

            # A warm run (shims already extracted) leaves the directory alone.
            later = self.old_shims(user_dir, "shims-0.0.0-0000000000000004", idle=7200)
            result = self.run_in(runtime, project)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue(later.exists())


if __name__ == "__main__":
    unittest.main()
