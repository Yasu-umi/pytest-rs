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

    @staticmethod
    def start(project: Path, source: str) -> subprocess.Popen[str]:
        """Start a `-n 2` run of `source` in `project`."""
        Path(project, "test_sleep.py").write_text(source)
        return subprocess.Popen(
            [str(BINARY), "-n", "2", "-p", "no:cacheprovider", "test_sleep.py"],
            cwd=project,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            # Its own process group, so a group signal reaches only the
            # run, and SIGINT at SIG_DFL as an interactive shell leaves it.
            start_new_session=True,
            preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL),
        )

    @staticmethod
    def wait_for(path: Path) -> None:
        """Wait until a file matching `path` (a glob in its name) exists."""
        deadline = time.monotonic() + 60
        while not any(path.parent.glob(path.name)):
            if time.monotonic() > deadline:
                raise AssertionError(f"{path} never appeared")
            time.sleep(0.05)

    @staticmethod
    def finish(proc: subprocess.Popen[str]) -> tuple[int, str]:
        try:
            out, _ = proc.communicate(timeout=30)
            return proc.returncode, out
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()

    def interrupt(self, *, whole_group: bool) -> tuple[int, str]:
        """Start a `-n 2` run, SIGINT it once both tests are running, and
        return its exit status and output."""
        with tempfile.TemporaryDirectory() as tmp:
            proc = self.start(Path(tmp), SLEEPING_TESTS)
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
            except BaseException:
                self.finish(proc)
                raise
            code, rest = self.finish(proc)
            return code, "".join(seen) + rest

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

    def test_a_second_sigint_kills_workers_without_replacing_them(self) -> None:
        """Workers that swallow the first interrupt are killed by the second,
        and that is no crash: no replacement, nothing reported failed."""
        source = textwrap.dedent(
            """
            import os, time

            def test_stubborn(worker_id):
                open(f"running-{worker_id}", "w").close()
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline:
                    try:
                        time.sleep(0.1)
                    except KeyboardInterrupt:
                        pass

            test_stubborn_too = test_stubborn
            """
        )
        with tempfile.TemporaryDirectory() as tmp:
            proc = self.start(Path(tmp), source)
            try:
                self.wait_for(Path(tmp, "running-gw0"))
                self.wait_for(Path(tmp, "running-gw1"))
                proc.send_signal(signal.SIGINT)
                # Past the grace period, when the workers got (and
                # swallowed) their own SIGINT.
                time.sleep(2)
                proc.send_signal(signal.SIGINT)
            except BaseException:
                self.finish(proc)
                raise
            code, output = self.finish(proc)
        self.assertEqual(code, 2, output)
        self.assertIn(" KeyboardInterrupt !!!", output)
        self.assertNotIn("crashed", output)
        self.assertNotIn("replacing", output)
        self.assertNotIn("failed", output)

    def test_a_worker_already_shutting_down_finishes_its_teardown(self) -> None:
        """A worker sent Shutdown runs its session teardown undisturbed."""
        source = textwrap.dedent(
            """
            import os, pytest, time

            @pytest.fixture(scope="session")
            def slow_teardown():
                worker = os.environ["PYTEST_XDIST_WORKER"]
                yield
                open(f"teardown-started-{worker}", "w").close()
                time.sleep(3)
                open(f"teardown-done-{worker}", "w").close()

            def test_a(slow_teardown):
                pass

            def test_b(slow_teardown):
                pass
            """
        )
        with tempfile.TemporaryDirectory() as tmp:
            proc = self.start(Path(tmp), source)
            try:
                self.wait_for(Path(tmp, "teardown-started-*"))
                proc.send_signal(signal.SIGINT)
            except BaseException:
                self.finish(proc)
                raise
            code, output = self.finish(proc)
            done = sorted(p.name for p in Path(tmp).glob("teardown-done-*"))
            started = sorted(p.name for p in Path(tmp).glob("teardown-started-*"))
        self.assertEqual(code, 2, output)
        self.assertEqual(len(done), len(started), output)
        self.assertNotIn("KeyboardInterrupt\n", output.split(" KeyboardInterrupt !!!")[0])


if __name__ == "__main__":
    unittest.main()
