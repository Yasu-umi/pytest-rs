#!/bin/sh
# Install the pytest-rs wheel in dist/ into a fresh venv of the current
# `python`, and put a `target/debug/pytest-rs-bin` that runs it there
# (as `python -m pytest_rs` does), so conformance/runner.py, plugin_smoke.py and
# tests/ drive the engine exactly as the wheel ships it.
set -eu
python -m venv .venv-engine
.venv-engine/bin/python -m pip install --quiet --disable-pip-version-check dist/*.whl
mkdir -p target/debug
# A python-shebang script (not /bin/sh + exec): see runner_exe.rs.
printf '#!%s/.venv-engine/bin/python\nimport sys\nfrom pytest_rs.__main__ import main\n\nif __name__ == "__main__":\n    sys.exit(main())\n' "$PWD" > target/debug/pytest-rs-bin
chmod +x target/debug/pytest-rs-bin
