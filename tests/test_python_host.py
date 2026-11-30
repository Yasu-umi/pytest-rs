"""Regression tests for running the engine inside the user's python (#148).

The wheel ships the engine as the `pytest_rs._engine` extension module, and
`pytest-rs` is a console script for `python -m pytest_rs`; CI points BINARY
at that console script (.github/scripts/install-engine.sh). Locally BINARY is
usually the libpython-embedding development binary, where the python-host
specific tests skip.
"""

from __future__ import annotations

import os
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
# PYTEST_RS_BIN selects a binary built for another Python (see conformance/runner.py).
BINARY = Path(os.environ.get("PYTEST_RS_BIN") or ROOT / "target" / "debug" / "pytest-rs-bin")


class TestPythonHost(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    @staticmethod
    def host_python() -> str | None:
        """The interpreter BINARY runs in when it is a python console script."""
        with open(BINARY.resolve(), "rb") as f:
            first = f.readline().decode(errors="replace").strip()
        if first.startswith("#!") and "python" in os.path.basename(first[2:]):
            return first[2:]
        return None

    def test_ctrl_c_ends_looponfail(self) -> None:
        """`-f` must die on SIGINT like the binary does (the loop never runs
        Python code, so a Python SIGINT handler would swallow it)."""
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_ok.py").write_text("def test_ok():\n    pass\n")
            proc = subprocess.Popen(
                [str(BINARY), "-f", "-q", "-p", "no:cacheprovider", "test_ok.py"],
                cwd=tmp,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                # Start with SIGINT at SIG_DFL, as an interactive shell does
                # (a shell's `cmd &` would hand it over ignored instead).
                preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL),
            )
            try:
                assert proc.stdout is not None
                deadline = time.monotonic() + 60
                seen = []
                for line in proc.stdout:
                    seen.append(line)
                    if "waiting for changes" in line:
                        break
                    if time.monotonic() > deadline:
                        break
                self.assertTrue(any("waiting for changes" in line for line in seen), "".join(seen))
                proc.send_signal(signal.SIGINT)
                try:
                    proc.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    self.fail("--looponfail kept running after SIGINT")
                self.assertEqual(proc.returncode, -signal.SIGINT)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                if proc.stdout is not None:
                    proc.stdout.close()

    def test_panic_exits_101(self) -> None:
        """A Rust panic (pyo3's PanicException) exits 101, like the binary."""
        script = textwrap.dedent(
            """
            import sys, types

            class PanicException(BaseException):
                pass

            def main(argv, python):
                print("before the panic", end="")
                raise PanicException("boom")

            engine = types.ModuleType("pytest_rs._engine")
            engine.main = main
            sys.modules["pytest_rs._engine"] = engine
            from pytest_rs.__main__ import main as entry
            entry()
            """
        )
        result = subprocess.run(
            [sys.executable, "-c", script],
            env={**os.environ, "PYTHONPATH": str(ROOT / "crates" / "pytest-rs-core" / "py")},
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 101, result.stderr)
        # Flushed before os._exit.
        self.assertEqual(result.stdout, "before the panic")

    def test_python_m_and_subprocess_runner(self) -> None:
        """`python -m pytest_rs` runs, and the runner it hands to subprocess
        runs (PYTEST_RS_EXE) is an executable in a private per-user dir."""
        python = self.host_python()
        if python is None:
            raise unittest.SkipTest("BINARY is not the python-hosted console script")
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_env.py").write_text(
                textwrap.dedent(
                    """
                    import os, stat

                    def test_runner_exe():
                        exe = os.environ["PYTEST_RS_EXE"]
                        assert os.access(exe, os.X_OK), exe
                        mode = os.stat(os.path.dirname(exe)).st_mode
                        assert not mode & (stat.S_IWGRP | stat.S_IWOTH), oct(mode)
                    """
                )
            )
            for command in (
                [python, "-m", "pytest_rs", "-q", "-p", "no:cacheprovider", "test_env.py"],
                [str(BINARY), "-q", "-p", "no:cacheprovider", "-n", "2", "test_env.py"],
            ):
                result = subprocess.run(
                    command,
                    cwd=tmp,
                    capture_output=True,
                    text=True,
                    env={**os.environ, "PYTEST_RS_DIST_SPAWN": "1"},
                )
                self.assertEqual(
                    result.returncode, 0, f"{command}\n{result.stdout}\n{result.stderr}"
                )
                self.assertIn("1 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
