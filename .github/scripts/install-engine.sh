#!/bin/sh
# Install the pytest-rs wheel in dist/ into a fresh venv of the current
# `python`, and put a `target/debug/pytest-rs-bin` that runs it there
# (`python -m pytest_rs`), so conformance/runner.py, plugin_smoke.py and
# tests/ drive the engine exactly as the wheel ships it.
set -eu
python -m venv .venv-engine
.venv-engine/bin/python -m pip install --quiet --disable-pip-version-check dist/*.whl
mkdir -p target/debug
printf '#!/bin/sh\nexec %s/.venv-engine/bin/python -m pytest_rs "$@"\n' "$PWD" > target/debug/pytest-rs-bin
chmod +x target/debug/pytest-rs-bin
