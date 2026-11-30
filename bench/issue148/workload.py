"""CPU-bound workloads for issue #148 (embedded vs python-hosted interpreter)."""

import time
from collections.abc import Callable


def loop() -> None:
    counts: dict[int, int] = {}
    for i in range(3_000_000):
        key = i % 1000
        counts[key] = counts.get(key, 0) + i


def frames() -> None:
    import numpy as np
    import pandas as pd

    rng = np.random.default_rng(0)
    left = pd.DataFrame({"k": rng.integers(0, 10_000, 5_000_000), "v": rng.random(5_000_000)})
    right = pd.DataFrame({"k": np.arange(10_000), "w": rng.random(10_000)})
    merged = left.merge(right, on="k")
    merged.groupby("k").agg({"v": "sum", "w": "mean"})
    merged.sort_values(["k", "v"]).groupby("k").head(3)


def timed(name: str, func: Callable[[], None]) -> None:
    start = time.perf_counter()
    func()
    print(f"TIME {name} {time.perf_counter() - start:.4f}", flush=True)


def has_pandas() -> bool:
    try:
        import pandas  # noqa: F401
    except ImportError:
        return False
    return True


if __name__ == "__main__":
    timed("loop", loop)
    if has_pandas():
        timed("frames", frames)
