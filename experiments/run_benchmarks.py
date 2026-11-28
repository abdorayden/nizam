#!/usr/bin/env python3
"""Run Nizam benchmarks and controlled error scenarios.

The script measures sequential and parallel execution of the generated graphs,
writes raw CSV/JSON data, and records failure, timeout, interruption, and
resource-limit scenarios. Run it from the repository root after building the
release extension with ``maturin develop --release``.
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import platform
import signal
import statistics
import subprocess
import sys
import time
from contextlib import ExitStack
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_GRAPHS = REPO_ROOT / "experiments" / "graphs"
DEFAULT_RAW = REPO_ROOT / "experiments" / "raw"

try:
    from nizam import Engine, configure_logging
except ImportError as error:  # pragma: no cover - environment error path
    raise SystemExit(
        "cannot import nizam; build the extension first with "
        f"`maturin develop --release` ({error})"
    )


def command_output(command: list[str]) -> str | None:
    try:
        return subprocess.check_output(
            command,
            cwd=REPO_ROOT,
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def cpu_model() -> str:
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.exists():
        for line in cpuinfo.read_text(encoding="utf-8").splitlines():
            if line.lower().startswith("model name"):
                return line.split(":", 1)[1].strip()
    return platform.processor() or "unknown"


def memory_total() -> str | None:
    meminfo = Path("/proc/meminfo")
    if meminfo.exists():
        for line in meminfo.read_text(encoding="utf-8").splitlines():
            if line.startswith("MemTotal:"):
                return line.split(":", 1)[1].strip()
    return None


def package_version(name: str) -> str | None:
    try:
        from importlib.metadata import version

        return version(name)
    except Exception:
        return None


def collect_metadata(reps: int, workers: list[int]) -> dict:
    return {
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "git_commit": command_output(["git", "rev-parse", "HEAD"]),
        "hostname": platform.node(),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "processor": cpu_model(),
        "cpu_count": os.cpu_count(),
        "memory_total": memory_total(),
        "python": platform.python_version(),
        "rustc": command_output(["rustc", "--version"]),
        "cargo": command_output(["cargo", "--version"]),
        "maturin": package_version("maturin"),
        "nizam": package_version("nizam"),
        "repetitions": reps,
        "worker_counts": workers,
    }


def task_rows(
    graph: str,
    mode: str,
    workers: int,
    repetition: int,
    execution,
) -> list[dict]:
    rows = []
    for result in execution.results:
        rows.append(
            {
                "graph": graph,
                "mode": mode,
                "workers": workers,
                "rep": repetition,
                "task_id": result.task_id,
                "state": result.state,
                "duration_ms": result.duration_ms,
                "started_offset_ms": result.started_offset_ms,
                "ended_offset_ms": result.ended_offset_ms,
                "reason": result.reason or "",
            }
        )
    return rows


def run_once(
    engine,
    graph: str,
    mode: str,
    workers: int,
    repetition: int,
) -> tuple[dict, list[dict]]:
    sequential = mode == "sequential"
    start = time.perf_counter()
    execution = engine.run_with(
        workers=None if sequential else workers,
        sequential=sequential,
    )
    wall_ms = (time.perf_counter() - start) * 1000.0
    stats = execution.stats
    row = {
        "graph": graph,
        "mode": mode,
        "workers": workers,
        "rep": repetition,
        "wall_ms": round(wall_ms, 3),
        "work_ms": stats["work_ms"],
        "critical_path_ms": stats["critical_path_ms"],
        "theoretical_speedup": stats["theoretical_speedup"],
        "planned_work": stats["planned_work"],
        "planned_critical_path": stats["planned_critical_path"],
        "planned_theoretical_speedup": stats["planned_theoretical_speedup"],
        "succeeded": execution.succeeded,
        "interrupted": execution.interrupted,
        "task_count": len(execution.results),
    }
    return row, task_rows(graph, mode, workers, repetition, execution)


def benchmark_graph(
    graph_path: Path,
    reps: int,
    worker_counts: list[int],
    benchmark_writer: csv.DictWriter,
    task_writer: csv.DictWriter,
) -> list[dict]:
    graph = graph_path.stem
    engine = Engine(str(graph_path))
    configs = [("sequential", 1)] + [("parallel", count) for count in worker_counts]
    rows: list[dict] = []

    for mode, workers in configs:
        label = f"{graph} {mode} workers={workers}"
        print(f"  warm-up: {label}", file=sys.stderr)
        run_once(engine, graph, mode, workers, 0)

        for repetition in range(1, reps + 1):
            print(f"  run {repetition}/{reps}: {label}", file=sys.stderr)
            row, tasks = run_once(engine, graph, mode, workers, repetition)
            rows.append(row)
            benchmark_writer.writerow(row)
            task_writer.writerows(tasks)

    return rows


def summarize(rows: list[dict], path: Path) -> None:
    groups: dict[tuple[str, str, int], list[dict]] = {}
    for row in rows:
        key = (row["graph"], row["mode"], row["workers"])
        groups.setdefault(key, []).append(row)

    sequential = {
        key[0]: statistics.median(row["wall_ms"] for row in group)
        for key, group in groups.items()
        if key[1] == "sequential"
    }

    fields = [
        "graph",
        "mode",
        "workers",
        "reps",
        "median_wall_ms",
        "mean_wall_ms",
        "stdev_wall_ms",
        "min_wall_ms",
        "max_wall_ms",
        "median_work_ms",
        "median_critical_path_ms",
        "theoretical_speedup",
        "measured_speedup",
        "task_count",
    ]
    with path.open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields)
        writer.writeheader()
        for key in sorted(groups):
            graph, mode, workers = key
            group = groups[key]
            walls = [row["wall_ms"] for row in group]
            median = statistics.median(walls)
            baseline = sequential.get(graph, median)
            writer.writerow(
                {
                    "graph": graph,
                    "mode": mode,
                    "workers": workers,
                    "reps": len(group),
                    "median_wall_ms": round(median, 3),
                    "mean_wall_ms": round(statistics.mean(walls), 3),
                    "stdev_wall_ms": round(
                        statistics.stdev(walls) if len(walls) > 1 else 0.0, 3
                    ),
                    "min_wall_ms": round(min(walls), 3),
                    "max_wall_ms": round(max(walls), 3),
                    "median_work_ms": statistics.median(
                        row["work_ms"] for row in group
                    ),
                    "median_critical_path_ms": statistics.median(
                        row["critical_path_ms"] for row in group
                    ),
                    "theoretical_speedup": statistics.median(
                        row["theoretical_speedup"] for row in group
                    ),
                    "measured_speedup": round(baseline / median, 3) if median else 0.0,
                    "task_count": group[0]["task_count"],
                }
            )


def scenario_results(execution) -> list[dict]:
    return [
        {
            "task_id": result.task_id,
            "state": result.state,
            "reason": result.reason or "",
            "duration_ms": result.duration_ms,
            "started_offset_ms": result.started_offset_ms,
            "ended_offset_ms": result.ended_offset_ms,
        }
        for result in execution.results
    ]


def write_scenario(
    output_dir: Path,
    name: str,
    template: Path,
    **options,
) -> dict:
    engine = Engine(str(template))
    start = time.perf_counter()
    execution = engine.run_with(**options)
    elapsed_ms = (time.perf_counter() - start) * 1000.0
    data = {
        "name": name,
        "template": str(template.relative_to(REPO_ROOT)),
        "elapsed_ms": round(elapsed_ms, 3),
        "succeeded": execution.succeeded,
        "interrupted": execution.interrupted,
        "stats": execution.stats,
        "results": scenario_results(execution),
    }
    path = output_dir / f"{name}.json"
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print(f"  wrote {path}", file=sys.stderr)
    return data


def run_interruption(output_dir: Path, template: Path) -> dict:
    report_path = output_dir / "interruption_report.json"
    release_binary = REPO_ROOT / "target" / "release" / "nizam"
    if release_binary.exists():
        command = [
            str(release_binary),
            "--workers",
            "2",
            "--report-json",
            str(report_path),
            str(template),
        ]
    else:
        command = [
            sys.executable,
            "-m",
            "nizam",
            "report",
            "--workers",
            "2",
            "--format",
            "json",
            "--output",
            str(report_path),
            str(template),
        ]

    start = time.perf_counter()
    process = subprocess.Popen(
        command,
        cwd=REPO_ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    time.sleep(0.8)
    interrupted_after_ms = (time.perf_counter() - start) * 1000.0

    if os.name == "nt":
        data = {
            "name": "interruption",
            "template": str(template.relative_to(REPO_ROOT)),
            "command": command,
            "skipped": "SIGINT interruption scenario is POSIX-only",
        }
        process.terminate()
        process.communicate(timeout=10)
    else:
        process.send_signal(signal.SIGINT)
        timed_out = False
        try:
            stdout, stderr = process.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            timed_out = True
            process.kill()
            stdout, stderr = process.communicate()
        report = None
        if report_path.exists():
            try:
                report = json.loads(report_path.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                report = None
        data = {
            "name": "interruption",
            "template": str(template.relative_to(REPO_ROOT)),
            "command": command,
            "returncode": process.returncode,
            "interrupted_after_ms": round(interrupted_after_ms, 3),
            "elapsed_ms": round((time.perf_counter() - start) * 1000.0, 3),
            "timed_out": timed_out,
            "report": report,
            "stdout": stdout,
            "stderr": stderr,
        }

    path = output_dir / "interruption.json"
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print(f"  wrote {path}", file=sys.stderr)
    return data


def write_resource_tasks(output_dir: Path, data: dict) -> None:
    fields = [
        "task_id",
        "state",
        "duration_ms",
        "started_offset_ms",
        "ended_offset_ms",
        "reason",
    ]
    path = output_dir / "resources_tasks.csv"
    with path.open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields)
        writer.writeheader()
        writer.writerows(data["results"])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graphs", type=Path, default=DEFAULT_GRAPHS)
    parser.add_argument("--raw", type=Path, default=DEFAULT_RAW)
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument(
        "--workers",
        default="1,2,4,8",
        help="comma-separated parallel worker counts",
    )
    parser.add_argument("--skip-benchmarks", action="store_true")
    parser.add_argument("--skip-scenarios", action="store_true")
    args = parser.parse_args()

    if args.reps < 1:
        parser.error("--reps must be at least 1")

    workers = [int(value) for value in args.workers.split(",") if value.strip()]
    if not workers or any(value < 1 for value in workers):
        parser.error("--workers must contain positive integers")

    args.raw.mkdir(parents=True, exist_ok=True)
    scenario_dir = args.raw / "scenarios"
    scenario_dir.mkdir(parents=True, exist_ok=True)

    configure_logging(False, "error", None)
    metadata = collect_metadata(args.reps, workers)
    (args.raw / "metadata.json").write_text(
        json.dumps(metadata, indent=2) + "\n", encoding="utf-8"
    )

    graph_paths = sorted(args.graphs.glob("*.json"))
    if not args.skip_benchmarks and not graph_paths:
        parser.error(f"no graph templates found in {args.graphs}")

    if not args.skip_benchmarks:
        benchmark_fields = [
            "graph",
            "mode",
            "workers",
            "rep",
            "wall_ms",
            "work_ms",
            "critical_path_ms",
            "theoretical_speedup",
            "planned_work",
            "planned_critical_path",
            "planned_theoretical_speedup",
            "succeeded",
            "interrupted",
            "task_count",
        ]
        task_fields = [
            "graph",
            "mode",
            "workers",
            "rep",
            "task_id",
            "state",
            "duration_ms",
            "started_offset_ms",
            "ended_offset_ms",
            "reason",
        ]
        all_rows: list[dict] = []
        with ExitStack() as stack:
            benchmark_stream = stack.enter_context(
                (args.raw / "benchmarks.csv").open(
                    "w", newline="", encoding="utf-8"
                )
            )
            task_stream = stack.enter_context(
                (args.raw / "tasks.csv").open(
                    "w", newline="", encoding="utf-8"
                )
            )
            benchmark_writer = csv.DictWriter(
                benchmark_stream, fieldnames=benchmark_fields
            )
            task_writer = csv.DictWriter(task_stream, fieldnames=task_fields)
            benchmark_writer.writeheader()
            task_writer.writeheader()

            for graph_path in graph_paths:
                print(f"benchmarking {graph_path.name}", file=sys.stderr)
                all_rows.extend(
                    benchmark_graph(
                        graph_path,
                        args.reps,
                        workers,
                        benchmark_writer,
                        task_writer,
                    )
                )

        summarize(all_rows, args.raw / "summary.csv")
        print(f"wrote {args.raw / 'summary.csv'}", file=sys.stderr)

    if not args.skip_scenarios:
        write_scenario(
            scenario_dir,
            "failure_cancel",
            REPO_ROOT / "templates" / "failures" / "cancel_dependents.json",
        )
        write_scenario(
            scenario_dir,
            "failure_continue",
            REPO_ROOT / "templates" / "failures" / "continue_after_failure.json",
        )
        write_scenario(
            scenario_dir,
            "timeout",
            REPO_ROOT / "templates" / "failures" / "timeout.json",
        )
        resources = write_scenario(
            scenario_dir,
            "resources",
            REPO_ROOT / "templates" / "resources.json",
        )
        write_resource_tasks(scenario_dir, resources)
        run_interruption(
            scenario_dir,
            REPO_ROOT / "templates" / "failures" / "interrupt.json",
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
