import pytest
import workload


def test_loop() -> None:
    workload.timed("loop", workload.loop)


@pytest.mark.skipif(not workload.has_pandas(), reason="pandas not installed")
def test_frames() -> None:
    workload.timed("frames", workload.frames)
