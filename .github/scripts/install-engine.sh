#!/bin/sh
# Install the pytest-rs wheel in dist/ into a fresh venv of the current
# `python` and link its `pytest-rs` console script at
# `target/debug/pytest-rs-bin`, so conformance/runner.py, plugin_smoke.py and
# tests/ drive the engine exactly as the wheel ships it.
set -eu
python -m venv .venv-engine
.venv-engine/bin/python -m pip install --quiet --disable-pip-version-check dist/*.whl
mkdir -p target/debug
ln -sf "$PWD/.venv-engine/bin/pytest-rs" target/debug/pytest-rs-bin
