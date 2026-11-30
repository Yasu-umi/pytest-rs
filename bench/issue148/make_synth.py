"""Write a collection/fixture-heavy suite (18000 tests) into the given dir."""

import sys
from pathlib import Path

CONFTEST = """import pytest


@pytest.fixture(scope="session")
def sess():
    return 1


@pytest.fixture
def base(sess):
    return sess + 1


@pytest.fixture(params=[1, 2])
def p(request, base):
    return request.param + base
"""


def module() -> str:
    lines = ["import pytest", ""]
    for c in range(4):
        lines += [f"class TestC{c}:", "    @pytest.fixture", "    def local(self, base):"]
        lines += ["        yield base"]
        for t in range(5):
            lines += ["    @pytest.mark.parametrize('x', range(3))"]
            lines += [f"    def test_{t}(self, x, p, local):", "        assert x + p + local > 0"]
    return "\n".join(lines) + "\n"


def main() -> None:
    root = Path(sys.argv[1])
    root.mkdir(parents=True, exist_ok=True)
    (root / "conftest.py").write_text(CONFTEST)
    for index in range(150):
        (root / f"test_m{index:03d}.py").write_text(module())


if __name__ == "__main__":
    main()
