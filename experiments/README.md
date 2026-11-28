# Nizam experiments

This directory contains the reproducible experiments for the Nizam parallel
task-graph executor. The harness generates five workload graphs, measures
sequential and parallel execution with 1, 2, 4, and 8 workers, exercises the
error-handling paths, and produces the figures and LaTeX tables used in the
project report.

## 1. Experiment host

The measurements in `raw/` were collected on the following machine. The same
values are stored in `raw/metadata.json` together with the git commit and the
timestamp of the run.

| Component | Value |
| --- | --- |
| CPU | Intel Core i5-6200U @ 2.30 GHz |
| Logical CPUs | 4 |
| Memory | 12,127,424 kB (about 11.6 GiB) |
| Operating system | Linux 7.2.15-1-omarchy, x86_64, glibc 2.44 |
| Rust | rustc 1.99.0, cargo 1.99.0 |
| Python | 3.14.8 |
| maturin | 1.16.0 |
| Nizam | 0.1.0 |
| matplotlib | 3.11.2 |
| pytest | 9.2.0 |

The host has four logical CPUs, so runs with 8 workers intentionally
oversubscribe the CPU. This is useful for observing how the scheduler behaves
when the worker count exceeds the hardware parallelism.

## 2. Workload graphs

`gen_graphs.py` writes deterministic JSON templates to `graphs/`. All sleep
durations are in seconds and the random graph uses a fixed seed (`42`), so
regenerating the graphs produces byte-identical files.

| Graph | Tasks | Structure | Purpose |
| --- | --- | --- | --- |
| `chain_8.json` | 8 | Single dependency chain | Sequential lower bound; parallelism cannot help. |
| `diamond_7.json` | 7 | One root, four parallel branches, merge, final check | Classic fork/join with a critical path of about 0.5 s. |
| `independent_16.json` | 16 | No dependencies | Maximum available parallelism and worker scaling. |
| `random_dag_24.json` | 24 | Seeded layered DAG, one or two edges per task | Irregular graph with a longer critical path. |
| `mixed_12.json` | 13 | 6 I/O-like `sleep` jobs, 6 CPU-burning jobs, one join | Mixed workload where CPU jobs contend for cores. |

The I/O-like tasks use `sleep`, while CPU-like tasks run
`experiments/cpu_task.py`, a small Python busy loop. Both are intentionally
short so a complete benchmark campaign finishes in a few minutes. Because the
CPU tasks are Python processes, they also include interpreter start-up cost;
this is part of the measured workload and is discussed in the report.

## 3. Protocol

For every graph and every configuration:

1. Run one warm-up execution that is not recorded.
2. Run five measured repetitions.
3. Record the wall-clock time around `Engine.run_with` with
   `time.perf_counter()`, in milliseconds.
4. Report the median, mean, standard deviation, minimum, and maximum.
5. Compare parallel configurations against the sequential execution of the
   same graph.

The configurations are:

- `sequential`: the reference execution mode with a single worker.
- `parallel` with `workers = 1, 2, 4, 8`.

`workers = 1` in parallel mode isolates the scheduling overhead from the
process pool itself: it should be close to the sequential baseline, but it
still uses the parallel scheduler.

Two engine metrics complement wall-clock time:

- **Work** (`work_ms`): the sum of the measured task durations.
- **Critical path** (`critical_path_ms`): the longest dependency path in the
  measured execution.
- **Theoretical speedup**: `work / critical_path`, the upper bound implied by
  the graph structure.

The raw per-run data are in `raw/benchmarks.csv`; the aggregated statistics are
in `raw/summary.csv`; per-task timings are in `raw/tasks.csv`.

## 4. Controlled scenarios

`run_benchmarks.py` also records four error-handling scenarios and one
interruption scenario. Their JSON reports are in `raw/scenarios/`.

| Scenario | Template | Expected behaviour |
| --- | --- | --- |
| Failure with dependent cancellation | `templates/failures/cancel_dependents.json` | The failing task is reported, its dependents are skipped, and independent work still completes. |
| Failure with continuation | `templates/failures/continue_after_failure.json` | The engine keeps running and allows a dependent task to execute after a failure when cancellation is disabled. |
| Timeout | `templates/failures/timeout.json` | A task exceeding the global timeout is marked `timed_out`; its dependent is skipped. |
| Resource limits | `templates/resources.json` | Tasks of the same resource kind are serialised while other work proceeds. |
| Interruption | `templates/failures/interrupt.json` | `SIGINT` stops the scheduler; running and pending tasks are reported as `cancelled`. |

The interruption scenario sends `SIGINT` to the benchmark process while
`Engine.run_with` is executing in a background thread. The Python extension
installs a native signal handler, so the execution returns normally with
`interrupted = true` and a task-level report instead of terminating the
process. This exercises the same scheduler path as `Ctrl+C` in the CLI.

Observed outcomes with the recorded data:

| Scenario | Succeeded | Failed | Timed out | Skipped | Cancelled |
| --- | ---: | ---: | ---: | ---: | ---: |
| Failure with cancellation | 2 | 1 | 0 | 2 | 0 |
| Failure with continuation | 2 | 1 | 0 | 0 | 0 |
| Timeout | 1 | 0 | 1 | 1 | 0 |
| Resource limits | 3 | 0 | 0 | 0 | 0 |
| Interruption | 0 | 0 | 0 | 0 | 4 |

## 5. Recorded results

The table below summarises `raw/summary.csv`. The speedup is the ratio of the
sequential median to the parallel median; the best parallel result for each
graph is shown.

| Graph | Sequential median (ms) | Best parallel median (ms) | Workers | Measured speedup | Theoretical speedup |
| --- | ---: | ---: | ---: | ---: | ---: |
| `chain_8` | 1657 | 1671 | 8 | 0.99 | 1.00 |
| `diamond_7` | 1126 | 505 | 8 | 2.23 | 2.25 |
| `independent_16` | 3314 | 423 | 8 | 7.83 | 15.34 |
| `random_dag_24` | 3721 | 631 | 8 | 5.90 | 5.89 |
| `mixed_12` | 2755 | 545 | 8 | 5.06 | 8.63 |

Key observations:

- The chain cannot be accelerated: all configurations stay within noise of the
  sequential baseline.
- The diamond reaches its structural limit at 4 workers; adding more workers
  does not help because only four branches are runnable at once.
- Independent sleep jobs scale beyond four workers because the processes are
  mostly waiting. At 8 workers the speedup is 7.83, while the theoretical bound
  is about 15.3 because 16 jobs remain.
- The random DAG follows its critical path closely: the measured speedup at 8
  workers (5.90) is essentially the theoretical bound (5.89).
- The mixed workload is limited by the four physical cores. CPU jobs contend
  for the CPU, so 8 workers give 5.06 rather than the structural 8.63.
- Standard deviations are small for regular graphs (typically 4–35 ms) and
  larger for the mixed graph (up to about 100 ms), which is expected from CPU
  contention and interpreter start-up.

## 6. Outputs

```
experiments/
├── gen_graphs.py          # deterministic graph generator
├── cpu_task.py            # CPU-burning helper used by mixed_12.json
├── run_benchmarks.py      # benchmark and scenario runner
├── plot_results.py        # figures and LaTeX tables
├── graphs/                # generated templates
├── raw/                   # raw and aggregated measurements
│   ├── benchmarks.csv
│   ├── tasks.csv
│   ├── summary.csv
│   ├── metadata.json
│   └── scenarios/
├── figures/               # PDF and PNG figures
└── tables/                # LaTeX tables
```

Figures:

- `runtime_speedup.pdf/png`: parallel runtime and measured speedup.
- `work_critical_path.pdf/png`: work and critical path per graph.
- `resource_gantt.pdf/png`: measured schedule of the resource-limited graph.
- `scenario_outcomes.pdf/png`: task states in the controlled scenarios.

Tables:

- `benchmarks.tex`: runtime, standard deviation, speedup, and work.
- `critical_path.tex`: work, critical path, and theoretical speedup.
- `scenarios.tex`: task states observed in each scenario.

## 7. Reproducing the experiments

Run the commands from the repository root. The generated graph templates
invoke `python3 experiments/cpu_task.py`, so the working directory matters.

```bash
# 1. Python environment and release build
python3 -m venv .venv
source .venv/bin/activate
pip install "maturin>=1.5,<2.0" pytest "matplotlib>=3.8"
maturin develop --release

# 2. Generate the five graphs
python experiments/gen_graphs.py

# 3. Run the benchmarks and scenarios (about 3-4 minutes on the test host)
python experiments/run_benchmarks.py

# 4. Produce figures and LaTeX tables
python experiments/plot_results.py
```

Useful options:

```bash
# Faster smoke test with one repetition and two worker counts
python experiments/run_benchmarks.py --reps 1 --workers 1,2

# Re-run only the controlled scenarios
python experiments/run_benchmarks.py --skip-benchmarks

# Write the outputs somewhere else
python experiments/run_benchmarks.py --raw /tmp/nizam-raw
python experiments/plot_results.py --raw /tmp/nizam-raw \
    --figures /tmp/nizam-figures --tables /tmp/nizam-tables
```

`run_benchmarks.py` writes `metadata.json` before measuring, so every result
directory records the exact commit, host, and toolchain used for that run.

## 8. Notes and limitations

- Wall-clock measurements include process creation, scheduling, logging, and
  Python interpreter start-up for CPU tasks. They therefore represent
  end-to-end task-runner behaviour rather than pure scheduler CPU time.
- Logging is set to `error` during the benchmarks to avoid measuring log I/O.
- The host has four logical CPUs. Results with 8 workers describe
  oversubscription and should not be read as eight-way hardware parallelism.
- The resource Gantt chart uses measured task offsets from the Python API.
  `started_offset_ms` and `ended_offset_ms` are relative to the start of the
  execution.
- The random DAG is generated with a fixed seed. Changing `--seed` produces a
  different graph, so results should only be compared within one generated set.
