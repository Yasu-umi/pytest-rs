"""Entry point: run pytest-rs inside this interpreter.

The engine is the same as the ``pytest-rs-bin`` executable's; only the
process setup differs, and this module undoes the differences that would
otherwise be visible to tests.
"""

import os
import signal
import sys


def main() -> None:
    # `python -m` puts the cwd, and a console script its own directory
    # (symlinks resolved), at sys.path[0]. The embedded interpreter has no
    # such entry; the engine inserts rootdir / conftest dirs itself. Only that
    # entry is dropped, so a caller that set sys.path up itself keeps it.
    if sys.path and not sys.flags.safe_path:
        script = sys.argv[0] if sys.argv else ""
        inserted = {os.getcwd()}
        if script and script != "-c":
            inserted.add(os.path.dirname(os.path.abspath(script)))
            inserted.add(os.path.dirname(os.path.realpath(script)))
        if sys.path[0] == "" or os.path.abspath(sys.path[0]) in inserted:
            del sys.path[0]
    # Python ignores SIGXFSZ at startup (so writes past RLIMIT_FSIZE raise
    # instead of killing the process); the embedded interpreter leaves it at
    # the default. SIGPIPE (ignored) matches; SIGINT gets Python's handler
    # here at startup and in the binary once `signal` is imported (session
    # bootstrap), and --looponfail, which runs before that, restores SIG_DFL.
    if hasattr(signal, "SIGXFSZ"):
        signal.signal(signal.SIGXFSZ, signal.SIG_DFL)

    from pytest_rs._engine import main as engine_main

    try:
        engine_main(["pytest-rs", *sys.argv[1:]], sys.executable)
    except BaseException as exc:
        # A Rust panic reaches here as pyo3's PanicException after the panic
        # hook printed its message; the binary exits 101 then.
        if type(exc).__name__ == "PanicException":
            for stream in (sys.stdout, sys.stderr):
                try:
                    stream.flush()
                except Exception:
                    pass
            os._exit(101)
        raise


if __name__ == "__main__":
    main()
