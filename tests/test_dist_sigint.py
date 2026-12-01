"""Regression tests for SIGINT under `-n` (#154).

With pytest-xdist, a KeyboardInterrupt in the controller escapes DSession's
event loop and ends the session: the "!!! KeyboardInterrupt !!!" banner,
"no tests ran" and exit status 2. pytest-rs's controller waited for worker
events in Rust without checking Python's pending-signal flag, so a SIGINT
sent only to the controller did not stop the run, and a Ctrl-C (the whole
process group) surfaced later as an INTERNAL ERROR.
"""

from __future__ import annotations

import os
import signal
import subprocess
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
# PYTEST_RS_BIN selects a binary built for another Python (see conformance/runner.py).
BINARY = Path(os.environ.get("PYTEST_RS_BIN") or ROOT / "target" / "debug" / "pytest-rs-bin")

SLEEPING_TESTS = textwrap.dedent(
    """
    import time

    def test_a():
        time.sleep(60)

    def test_b():
        time.sleep(60)
    """
)


class TestDistSigint(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        if not BINARY.exists():
            raise unittest.SkipTest("debug binary not built")

    def interrupt(self, *, whole_group: bool) -> tuple[int, str]:
        """Start a `-n 2` run, SIGINT it once both tests are running, and
        return its exit status and output."""
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "test_sleep.py").write_text(SLEEPING_TESTS)
            proc = subprocess.Popen(
                [str(BINARY), "-n", "2", "-p", "no:cacheprovider", "test_sleep.py"],
                cwd=tmp,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                # Its own process group, so a group signal reaches only the
                # run, and SIGINT at SIG_DFL as an interactive shell leaves it.
                start_new_session=True,
                preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL),
            )
            try:
                assert proc.stdout is not None
                seen = []
                for line in proc.stdout:
                    seen.append(line)
                    if line.startswith("2 workers [2 items]"):
                        break
                # Let the workers get into the tests.
                time.sleep(2)
                if whole_group:
                    os.killpg(proc.pid, signal.SIGINT)
                else:
                    proc.send_signal(signal.SIGINT)
                rest, _ = proc.communicate(timeout=30)
                return proc.returncode, "".join(seen) + rest
            finally:
                if proc.poll() is None:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()

    def assert_interrupted_like_xdist(self, code: int, output: str) -> None:
        self.assertEqual(code, 2, output)
        self.assertIn(" KeyboardInterrupt !!!", output)
        self.assertIn("no tests ran", output)
        self.assertNotIn("INTERNAL", output)
        self.assertNotIn("stopping after", output)

    def test_sigint_to_the_controller_only_ends_the_run(self) -> None:
        self.assert_interrupted_like_xdist(*self.interrupt(whole_group=False))

    def test_ctrl_c_to_the_process_group_ends_the_run(self) -> None:
        self.assert_interrupted_like_xdist(*self.interrupt(whole_group=True))


if __name__ == "__main__":
    unittest.main()
