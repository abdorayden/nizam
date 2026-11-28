#!/usr/bin/env python3
"""Create report figures and LaTeX tables from the experiment data."""

from __future__ import annotations

import argparse
import csv
import json
from collections import Counter
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_RAW = REPO_ROOT / "experiments" / "raw"
DEFAULT_FIGURES = REPO_ROOT / "experiments" / "figures"
DEFAULT_TABLES = REPO_ROOT / "experiments" / "tables"

GRAPH_ORDER = [
    "chain_8",
    "diamond_7",
    "independent_16",
    "random_dag_24",
    "mixed_12",
]
COLORS = ["#1f77b4", "#ff7f0e", "#2ca02c", "#d62728", "#9467bd"]
STATE_ORDER = ["succeeded", "failed", "timed_out", "skipped", "cancelled"]
STATE_COLORS = {
    "succeeded": "#2ca02c",
    "failed": "#d62728",
    "timed_out": "#ff7f0e",
    "skipped": "#7f7f7f",
    "cancelled": "#9467bd",
}


def read_csv(path: Path) -> list[dict]:
    with path.open(newline="", encoding="utf-8") as stream:
        return list(csv.DictReader(stream))


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def number(value, default=0.0) -> float:
    try:
        return float(value)
    except (TypeError, ValueError):
        return default


def ordered_graphs(rows: list[dict]) -> list[str]:
    present = {row["graph"] for row in rows}
    ordered = [graph for graph in GRAPH_ORDER if graph in present]
    ordered.extend(sorted(present - set(ordered)))
    return ordered


def graph_label(graph: str) -> str:
    return graph.replace("_", " ")


def save_figure(fig, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(path.with_suffix(".pdf"), bbox_inches="tight")
    fig.savefig(path.with_suffix(".png"), dpi=160, bbox_inches="tight")
    plt.close(fig)


def plot_runtime_and_speedup(summary: list[dict], metadata: dict, path: Path) -> None:
    graphs = ordered_graphs(summary)
    fig, (left, right) = plt.subplots(1, 2, figsize=(10.5, 4.2))

    for index, graph in enumerate(graphs):
        rows = sorted(
            (
                row
                for row in summary
                if row["graph"] == graph and row["mode"] == "parallel"
            ),
            key=lambda row: int(row["workers"]),
        )
        if not rows:
            continue
        workers = [int(row["workers"]) for row in rows]
        wall = [number(row["median_wall_ms"]) / 1000.0 for row in rows]
        speedup = [number(row["measured_speedup"]) for row in rows]
        color = COLORS[index % len(COLORS)]
        left.plot(workers, wall, marker="o", color=color, label=graph_label(graph))
        right.plot(
            workers,
            speedup,
            marker="o",
            color=color,
            label=graph_label(graph),
        )

    ideal = [1, 2, 4, 8]
    right.plot(ideal, ideal, linestyle="--", color="black", linewidth=1, label="linear")
    right.axhline(1.0, color="gray", linewidth=1, linestyle=":")

    for axis in (left, right):
        axis.set_xscale("log", base=2)
        axis.set_xticks([1, 2, 4, 8])
        axis.set_xticklabels(["1", "2", "4", "8"])
        axis.set_xlabel("Workers")
        axis.grid(True, which="both", alpha=0.25)

    left.set_ylabel("Median wall time (s)")
    left.set_title("Parallel runtime")
    right.set_ylabel("Speedup over sequential")
    right.set_title("Measured speedup")
    right.set_ylim(bottom=0.9)

    handles, labels = right.get_legend_handles_labels()
    fig.suptitle(
        f"Nizam scheduling experiments ({metadata.get('cpu_count', '?')} logical CPUs)",
        y=1.02,
    )
    fig.tight_layout(rect=(0, 0.10, 1, 1))
    fig.legend(
        handles,
        labels,
        loc="lower center",
        ncol=3,
        frameon=False,
        bbox_to_anchor=(0.5, 0.01),
    )
    save_figure(fig, path)


def plot_work_and_critical_path(summary: list[dict], path: Path) -> None:
    graphs = ordered_graphs(summary)
    rows = []
    for graph in graphs:
        sequential = next(
            (
                row
                for row in summary
                if row["graph"] == graph and row["mode"] == "sequential"
            ),
            None,
        )
        if sequential is not None:
            rows.append(sequential)

    work = [number(row["median_work_ms"]) / 1000.0 for row in rows]
    critical = [number(row["median_critical_path_ms"]) / 1000.0 for row in rows]
    labels = [graph_label(row["graph"]) for row in rows]
    positions = list(range(len(rows)))
    width = 0.38

    fig, axis = plt.subplots(figsize=(8.2, 4.2))
    axis.bar(
        [position - width / 2 for position in positions],
        work,
        width,
        label="Work",
        color="#4c78a8",
    )
    axis.bar(
        [position + width / 2 for position in positions],
        critical,
        width,
        label="Critical path",
        color="#f58518",
    )
    for position, row in zip(positions, rows):
        theoretical = number(row["theoretical_speedup"])
        axis.text(
            position,
            max(work[position], critical[position]) * 1.03,
            f"{theoretical:.2f}x",
            ha="center",
            va="bottom",
            fontsize=8,
        )
    axis.set_xticks(positions)
    axis.set_xticklabels(labels, rotation=20, ha="right")
    axis.set_ylabel("Time (s)")
    axis.set_title("Work and critical path (sequential baseline)")
    axis.set_ylim(0, max(work) * 1.15)
    axis.grid(axis="y", alpha=0.25)
    axis.legend(frameon=False)
    fig.tight_layout()
    save_figure(fig, path)


def plot_resource_gantt(tasks_path: Path, template_path: Path, path: Path) -> None:
    rows = sorted(
        read_csv(tasks_path),
        key=lambda row: (int(row["started_offset_ms"]), row["task_id"]),
    )
    template = read_json(template_path)
    kinds = {
        task_id: ((task.get("resources") or {}).get("kind") or "default")
        for task_id, task in template["tasks"].items()
    }
    kind_colors = {
        "compile": "#4c78a8",
        "link": "#f58518",
        "default": "#72b7b2",
    }

    fig, axis = plt.subplots(figsize=(8.2, 3.6))
    for index, row in enumerate(rows):
        start = int(row["started_offset_ms"]) / 1000.0
        end = int(row["ended_offset_ms"]) / 1000.0
        kind = kinds.get(row["task_id"], "default")
        axis.barh(
            index,
            max(end - start, 0.01),
            left=start,
            height=0.52,
            color=kind_colors.get(kind, "#72b7b2"),
            edgecolor="black",
            linewidth=0.6,
        )
        axis.text(
            start + 0.03,
            index,
            row["task_id"],
            va="center",
            ha="left",
            fontsize=9,
            color="white" if kind == "compile" else "black",
        )

    axis.set_yticks(range(len(rows)))
    axis.set_yticklabels([row["task_id"] for row in rows])
    axis.invert_yaxis()
    axis.set_xlabel("Time since start (s)")
    axis.set_title("Resource-constrained schedule")
    axis.grid(axis="x", alpha=0.3)

    handles = [
        plt.Rectangle((0, 0), 1, 1, color=color, label=kind)
        for kind, color in kind_colors.items()
        if kind != "default"
    ]
    axis.set_title("Resource-constrained schedule", pad=24)
    axis.legend(
        handles=handles,
        frameon=False,
        loc="lower center",
        bbox_to_anchor=(0.5, 1.01),
        ncol=2,
    )
    fig.tight_layout()
    save_figure(fig, path)


def scenario_counts(scenario_dir: Path) -> list[tuple[str, Counter, dict]]:
    names = [
        "failure_cancel",
        "failure_continue",
        "timeout",
        "resources",
        "interruption",
    ]
    results = []
    for name in names:
        path = scenario_dir / f"{name}.json"
        if not path.exists():
            continue
        data = read_json(path)
        counts = Counter(
            result["state"] for result in data.get("results", [])
        )
        results.append((name, counts, data))
    return results


def plot_scenario_outcomes(scenario_dir: Path, path: Path) -> None:
    scenarios = scenario_counts(scenario_dir)
    if not scenarios:
        return

    fig, axis = plt.subplots(figsize=(8.0, 3.8))
    bottom = [0] * len(scenarios)
    positions = list(range(len(scenarios)))
    for state in STATE_ORDER:
        values = [counts.get(state, 0) for _, counts, _ in scenarios]
        axis.bar(
            positions,
            values,
            bottom=bottom,
            color=STATE_COLORS[state],
            label=state,
        )
        bottom = [left + right for left, right in zip(bottom, values)]

    for position, (_, _, data) in zip(positions, scenarios):
        if data.get("interrupted"):
            axis.text(
                position,
                bottom[position] + 0.1,
                f"interrupted after "
                f"{number(data.get('interrupted_after_ms')) / 1000.0:.1f}s",
                ha="center",
                va="bottom",
                fontsize=8,
            )

    axis.set_xticks(positions)
    axis.set_xticklabels(
        [name.replace("_", " ") for name, _, _ in scenarios],
        rotation=15,
        ha="right",
    )
    axis.set_ylabel("Tasks")
    axis.set_title("Controlled scenario outcomes", pad=28)
    axis.legend(
        frameon=False,
        ncol=5,
        loc="lower center",
        bbox_to_anchor=(0.5, 1.01),
    )
    fig.tight_layout()
    save_figure(fig, path)


def tex_escape(value) -> str:
    replacements = {
        "\\": r"\textbackslash{}",
        "&": r"\&",
        "%": r"\%",
        "$": r"\$",
        "#": r"\#",
        "_": r"\_",
        "{": r"\{",
        "}": r"\}",
        "~": r"\textasciitilde{}",
        "^": r"\textasciicircum{}",
    }
    return "".join(replacements.get(character, character) for character in str(value))


def write_benchmark_table(summary: list[dict], path: Path) -> None:
    graphs = ordered_graphs(summary)
    lines = [
        r"\begin{table}[ht]",
        r"\centering",
        r"\small",
        r"\begin{tabular}{llrrrrr}",
        r"\toprule",
        r"Graph & Mode & Workers & Median (ms) & Std (ms) & Speedup & Work (ms) \\",
        r"\midrule",
    ]
    for graph in graphs:
        rows = [row for row in summary if row["graph"] == graph]
        rows.sort(key=lambda row: (row["mode"] != "sequential", int(row["workers"])))
        for row in rows:
            mode = "seq." if row["mode"] == "sequential" else "par."
            lines.append(
                " & ".join(
                    [
                        rf"\texttt{{{tex_escape(graph)}}}",
                        mode,
                        str(row["workers"]),
                        f"{number(row['median_wall_ms']):.0f}",
                        f"{number(row['stdev_wall_ms']):.0f}",
                        f"{number(row['measured_speedup']):.2f}",
                        f"{number(row['median_work_ms']):.0f}",
                    ]
                )
                + r" \\"
            )
        lines.append(r"\midrule")
    lines[-1] = r"\bottomrule"
    lines.extend(
        [
            r"\end{tabular}",
            r"\caption{Sequential and parallel runtime (median of five runs).}",
            r"\label{tab:benchmarks}",
            r"\end{table}",
        ]
    )
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_critical_path_table(summary: list[dict], path: Path) -> None:
    graphs = ordered_graphs(summary)
    lines = [
        r"\begin{table}[ht]",
        r"\centering",
        r"\small",
        r"\begin{tabular}{lrrrr}",
        r"\toprule",
        r"Graph & Tasks & Work (s) & Critical path (s) & Theoretical speedup \\",
        r"\midrule",
    ]
    for graph in graphs:
        row = next(
            (
                item
                for item in summary
                if item["graph"] == graph and item["mode"] == "sequential"
            ),
            None,
        )
        if row is None:
            continue
        lines.append(
            " & ".join(
                [
                    rf"\texttt{{{tex_escape(graph)}}}",
                    str(row["task_count"]),
                    f"{number(row['median_work_ms']) / 1000.0:.2f}",
                    f"{number(row['median_critical_path_ms']) / 1000.0:.2f}",
                    f"{number(row['theoretical_speedup']):.2f}",
                ]
            )
            + r" \\"
        )
    lines.extend(
        [
            r"\bottomrule",
            r"\end{tabular}",
            r"\caption{Measured work and critical path per graph.}",
            r"\label{tab:critical-path}",
            r"\end{table}",
        ]
    )
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_scenario_table(scenario_dir: Path, path: Path) -> None:
    scenarios = scenario_counts(scenario_dir)
    lines = [
        r"\begin{table}[ht]",
        r"\centering",
        r"\small",
        r"\begin{tabular}{lrrrrrl}",
        r"\toprule",
        r"Scenario & Succeeded & Failed & Timed out & Skipped & Cancelled & Result \\",
        r"\midrule",
    ]
    for name, counts, data in scenarios:
        if data.get("interrupted"):
            result = (
                "interrupted after "
                f"{number(data.get('interrupted_after_ms')) / 1000.0:.1f}s"
            )
        elif data.get("succeeded"):
            result = "all succeeded"
        else:
            result = "expected failure"
        lines.append(
            " & ".join(
                [
                    tex_escape(name.replace("_", " ")),
                    str(counts.get("succeeded", 0)),
                    str(counts.get("failed", 0)),
                    str(counts.get("timed_out", 0)),
                    str(counts.get("skipped", 0)),
                    str(counts.get("cancelled", 0)),
                    result,
                ]
            )
            + r" \\"
        )
    lines.extend(
        [
            r"\bottomrule",
            r"\end{tabular}",
            r"\caption{Task states observed in the controlled scenarios.}",
            r"\label{tab:scenarios}",
            r"\end{table}",
        ]
    )
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, default=DEFAULT_RAW)
    parser.add_argument("--figures", type=Path, default=DEFAULT_FIGURES)
    parser.add_argument("--tables", type=Path, default=DEFAULT_TABLES)
    args = parser.parse_args()

    summary_path = args.raw / "summary.csv"
    metadata_path = args.raw / "metadata.json"
    if not summary_path.exists():
        parser.error(f"missing {summary_path}; run run_benchmarks.py first")
    summary = read_csv(summary_path)
    metadata = read_json(metadata_path) if metadata_path.exists() else {}

    args.figures.mkdir(parents=True, exist_ok=True)
    args.tables.mkdir(parents=True, exist_ok=True)

    plot_runtime_and_speedup(
        summary, metadata, args.figures / "runtime_speedup"
    )
    plot_work_and_critical_path(
        summary, args.figures / "work_critical_path"
    )

    tasks_path = args.raw / "scenarios" / "resources_tasks.csv"
    template_path = REPO_ROOT / "templates" / "resources.json"
    if tasks_path.exists() and template_path.exists():
        plot_resource_gantt(
            tasks_path, template_path, args.figures / "resource_gantt"
        )
    plot_scenario_outcomes(
        args.raw / "scenarios", args.figures / "scenario_outcomes"
    )

    write_benchmark_table(summary, args.tables / "benchmarks.tex")
    write_critical_path_table(summary, args.tables / "critical_path.tex")
    write_scenario_table(args.raw / "scenarios", args.tables / "scenarios.tex")

    print(f"wrote figures to {args.figures}")
    print(f"wrote tables to {args.tables}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
