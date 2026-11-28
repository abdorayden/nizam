#!/usr/bin/env python3
"""Generate deterministic task graphs for the Nizam experiments.

The generated templates use short ``sleep`` commands for I/O-like work and a
small Python helper for CPU-like work. They are intended for the Linux
experiment host; the scheduler itself is platform independent.
"""

from __future__ import annotations

import argparse
import json
import random
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUTPUT = REPO_ROOT / "experiments" / "graphs"
CPU_COMMAND = "python3 experiments/cpu_task.py 0.20"


def task(
    cmd: str,
    deps: list[str] | None = None,
    *,
    weight: float | None = None,
) -> dict:
    """Build one task entry."""
    entry: dict = {"cmd": cmd}
    if deps:
        entry["deps"] = deps
    if weight is not None:
        entry["weight"] = weight
    return entry


def chain(count: int, duration: float) -> dict:
    """A single dependency chain: no task can overlap another."""
    tasks: dict[str, dict] = {}
    previous: str | None = None
    for index in range(1, count + 1):
        task_id = f"t{index:02d}"
        deps = [previous] if previous else []
        tasks[task_id] = task(f"sleep {duration:.2f}", deps, weight=duration)
        previous = task_id
    return {"limite_tasks": 8, "timeout": 30, "tasks": tasks}


def diamond() -> dict:
    """One root, four parallel branches, one merge, and a final check."""
    branches = [f"branch_{index}" for index in range(1, 5)]
    tasks = {"root": task("sleep 0.10", weight=0.10)}
    for branch in branches:
        tasks[branch] = task("sleep 0.20", ["root"], weight=0.20)
    tasks["merge"] = task("sleep 0.10", branches, weight=0.10)
    tasks["verify"] = task("sleep 0.05", ["merge"], weight=0.05)
    return {"limite_tasks": 8, "timeout": 30, "tasks": tasks}


def independent(count: int, duration: float) -> dict:
    """Independent jobs with no precedence constraints."""
    tasks = {
        f"job_{index:02d}": task(f"sleep {duration:.2f}", weight=duration)
        for index in range(1, count + 1)
    }
    return {"limite_tasks": 8, "timeout": 30, "tasks": tasks}


def random_dag(
    layers: int = 4,
    width: int = 6,
    duration: float = 0.15,
    seed: int = 42,
) -> dict:
    """A seeded layered DAG with one or two edges between adjacent layers."""
    rng = random.Random(seed)
    tasks: dict[str, dict] = {}
    previous: list[str] = []
    for layer in range(layers):
        current: list[str] = []
        for index in range(width):
            task_id = f"l{layer}_t{index}"
            deps: list[str] = []
            if previous:
                count = rng.randint(1, min(2, len(previous)))
                deps = sorted(rng.sample(previous, count))
            tasks[task_id] = task(f"sleep {duration:.2f}", deps, weight=duration)
            current.append(task_id)
        previous = current
    return {"limite_tasks": 8, "timeout": 30, "tasks": tasks}


def mixed(io_count: int = 6, cpu_count: int = 6, duration: float = 0.20) -> dict:
    """Independent I/O and CPU jobs followed by a join task."""
    tasks: dict[str, dict] = {}
    for index in range(1, io_count + 1):
        tasks[f"io_{index:02d}"] = task(
            f"sleep {duration:.2f}", weight=duration
        )
    for index in range(1, cpu_count + 1):
        tasks[f"cpu_{index:02d}"] = task(CPU_COMMAND, weight=duration)
    tasks["done"] = task("sleep 0.05", list(tasks), weight=0.05)
    return {"limite_tasks": 8, "timeout": 30, "tasks": tasks}


def build(seed: int, duration: float) -> dict[str, dict]:
    return {
        "chain_8.json": chain(8, duration),
        "diamond_7.json": diamond(),
        "independent_16.json": independent(16, duration),
        "random_dag_24.json": random_dag(seed=seed),
        "mixed_12.json": mixed(),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--duration", type=float, default=0.20)
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    for name, model in build(args.seed, args.duration).items():
        path = args.output / name
        path.write_text(
            json.dumps(model, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        print(f"wrote {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
