"""Run the #148 workloads under each runner and print a markdown table.

Usage: run.py ROUNDS NAME=COMMAND... (COMMAND is split on spaces and run in
this directory; the best in-process time per workload is reported, so
interpreter / runner startup is excluded).
"""

import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
# Not anchored: pytest prints the progress dot on the same line under -s.
TIME_RE = re.compile(r"TIME (\w+) ([0-9.]+)$", re.M)


def main() -> None:
    rounds = int(sys.argv[1])
    runners = [arg.split("=", 1) for arg in sys.argv[2:]]
    best: dict[str, dict[str, float]] = {}
    wall: dict[str, float] = {}
    # Interleave runners round by round so drift on the machine hits all alike.
    for _ in range(rounds):
        for name, command in runners:
            start = time.perf_counter()
            out = subprocess.run(command.split(), cwd=HERE, capture_output=True, text=True)
            elapsed = time.perf_counter() - start
            if out.returncode != 0:
                sys.exit(f"{name} failed ({out.returncode}):\n{out.stdout}\n{out.stderr}")
            wall[name] = min(wall.get(name, elapsed), elapsed)
            for workload, seconds in TIME_RE.findall(out.stdout):
                slot = best.setdefault(name, {})
                slot[workload] = min(slot.get(workload, float(seconds)), float(seconds))
    base = runners[0][0]
    workloads = sorted({w for times in best.values() for w in times})
    print(f"| runner | {' | '.join(workloads)} | wall |")
    print(f"|---|{'---|' * len(workloads)}---|")
    for name, _ in runners:
        cells = []
        for w in workloads:
            seconds = best.get(name, {}).get(w)
            ref = best.get(base, {}).get(w)
            if seconds is None or ref is None:
                cells.append("-")
            else:
                cells.append(f"{seconds:.3f} s ({(seconds / ref - 1) * 100:+.1f}%)")
        print(f"| {name} | {' | '.join(cells)} | {wall[name]:.2f} s |")


if __name__ == "__main__":
    main()
