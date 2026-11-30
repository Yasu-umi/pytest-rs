"""Entry point: run pytest-rs inside this interpreter.

The engine is the same as the ``pytest-rs-bin`` executable's; only the
process setup differs, and this module undoes the differences that would
otherwise be visible to tests.
"""

import signal
import sys


def main() -> None:
    # `python -m` / a console script put the script's directory (or the cwd)
    # at sys.path[0]. The embedded interpreter has no such entry; the engine
    # inserts rootdir / conftest dirs itself.
    if sys.path and not sys.flags.safe_path:
        del sys.path[0]
    # Python ignores SIGXFSZ at startup (so writes past RLIMIT_FSIZE raise
    # instead of killing the process); the embedded interpreter leaves it at
    # the default. SIGINT (default_int_handler) and SIGPIPE (ignored) already
    # match.
    if hasattr(signal, "SIGXFSZ"):
        signal.signal(signal.SIGXFSZ, signal.SIG_DFL)

    from pytest_rs._engine import main as engine_main

    try:
        engine_main(["pytest-rs", *sys.argv[1:]], sys.executable)
    except BaseException as exc:
        # A Rust panic reaches here as pyo3's PanicException after the panic
        # hook printed its message; the binary exits 101 then.
        if type(exc).__name__ == "PanicException":
            import os

            os._exit(101)
        raise


if __name__ == "__main__":
    main()
