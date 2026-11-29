# NEEDED — Gap analysis and implementation checklist

**Project:** Nizam — Rust task runner with a Python/PyO3 layer  
**References:** `PROMPT.md`, `PROJECT.md`, `THEME.md`  
**Baseline:** 48 Rust tests pass (`cargo test`)  
**Date:** 2026-11-21

This document compares the current implementation with the requirements of `THEME.md` (parallel DAG executor) and `PROJECT.md` (mini-project deliverables and common requirements). It then lists what is missing and provides a step-by-step TODO list.

Status legend:

- ✅ Implemented
- 🟡 Partial
- ❌ Missing

---

## 1. What is already implemented

### Rust core

| Module | Current implementation |
|---|---|
| `src/json.rs` | JSON model (`Model`, `TaskOptions`, `Cmd`), `load`/`unload`, `uses` inheritance, binding substitution (`^name^`), built-in `HOME`/`PWD`, OS-conditional commands, `//` comment stripping. |
| `src/task_manager.rs` | Only `find_missing_dep`: detects a dependency that does not exist. |
| `src/kahn.rs` | Kahn topological sort, deterministic order, dependency levels, cycle flag. Also `commands()` to convert levels to command lists. |
| `src/process.rs` | `ProcInfo`, `run_cmd`, `run_cmd_async`, `run_chained`, `run_multi_chained`. Captures stdout/stderr and exit status. |
| `src/engine.rs` | Validates missing deps and cycles, computes Kahn schedule, dispatches ready tasks, spawns **one thread per task**, runs a child process per task, limits concurrency with `limite_tasks`, supports `exit_on_first_error`, collects results. |
| `src/logs.rs` | Timestamped logs with level, PID, thread id, task, start/end, error, return code. Console output and optional `NIZAM_LOG_FILE`. |
| `src/main.rs` | Rust CLI accepting template files/directories, defaulting to `templates/`. Exit code 0/1. |
| `src/lib.rs` | PyO3 module exposing `Engine`, `Execution`, `TaskResult`, plus a demo `add` function. |
| Tests | **48 tests pass**: 1 unit, 12 engine, 20 JSON, 4 Kahn, 11 process. |

The Rust core is already a real working task runner. It is not a stub.

### Python layer

The Python side exists, but it is currently a demo, not a high-level layer:

- `nizam/__main__.py` unconditionally calls `init_nizam_template()`, prints `add(1,2)`, and runs the hardcoded `templates/06_chained.json`.
- `nizam/args.py` is an empty `ArgumentParser` subclass.
- `nizam/init.py` writes `Nizam.json` but uses `from template import TEMPLATE` instead of a package-relative import.
- `nizam/template.py` generates a commented template.
- `pyproject.toml` has no `[project.scripts]`, no dependencies, and no package configuration.
- There is no `nizam/__init__.py`.
- There are no Python tests and no `requirements.txt`.

Concrete packaging bug: from the repository root, `import nizam` gives a **namespace package**, not the extension:

```text
<module 'nizam' (namespace) from ['/home/rayden/Projects/nizam/nizam']>
```

The extension is only importable when the current directory is `nizam/`, because `nizam.abi3.so` is inside that directory. `nizam.sh` works around this by running `python ./nizam`, but it is not a proper Python package.

---

## 2. Compliance with THEME 1

| # | Requirement | Status | What is missing / what to implement |
|---|---|---|---|
| 1 | Read a graph from JSON | ✅ | Implemented. |
| 2 | Verify tasks and dependencies | 🟡 | Only unknown dependencies are checked. Missing: empty command detection, duplicate/self dependencies, invalid `timeout`/`limite_tasks`, resource validation, complete schema validation. |
| 3 | Cycle detection | ✅ | Implemented via Kahn. Improvement: report the full cycle path, not only the blocked nodes. |
| 4 | Compute activatable tasks | ✅ | Engine `ready` set and Kahn levels. |
| 5 | Produce a topological order | ✅ | `KahnResult.order`. |
| 6 | Sequential reference execution | ❌ | No sequential mode exposed. `run_multi_chained(false)` exists but is **not used by the engine**. Need a real `--sequential` mode that runs the whole DAG one task at a time, for performance comparison. |
| 7 | Parallel execution with a process pool | 🟡 | Child processes run in parallel, but the engine creates **one thread per task** and one process per task. There is a concurrency cap, but no fixed worker pool. Need an explicit pool of N workers consuming jobs, or a clear justification that the current thread-per-task model is the pool. |
| 8 | Configurable worker limit | ✅ | `limite_tasks` works. Missing CLI override and tests proving the limit is never exceeded. |
| 9 | Logging of starts and ends | ✅ | Implemented with timestamp, level, PID, thread, task, start/end, return code. Missing: run/session id, per-task duration, structured/JSON logs, thread-safe file writes. |
| 10 | Task failure handling | 🟡 | Failure is recorded, and `exit_on_first_error` stops new scheduling. But dependent tasks are not explicitly cancelled or marked. |
| 11 | Cancel tasks depending on a failed task | ❌ | With `exit_on_first_error=false`, `engine.rs` calls `release_dependents` even after a failure, so dependent tasks **run anyway**. Need transitive cancellation and a `Skipped` outcome with reason. |
| 12 | Compute work and critical path | ❌ | No durations, weights, critical-path calculation, or output. Need a metrics module, per-task timings, DAG longest-path DP, work = sum of durations, and critical-path task list. |
| 13 | Resource constraints (extension) | ❌ | No licenses, task-type limits, or simulated memory. This is the optional extension, but it is valuable for originality. |

### Key code-level observations

- `TaskOptions` only has `cmd` and `deps`. There is no `timeout`, `weight`, or `resources`.
- `ProcInfo` has `cmd`, `status`, `err`, `out`, `never_run`. It has no `task_id`, `state`, `reason`, or `duration`.
- `engine.rs` returns only completed tasks in `results`; skipped tasks are absent.
- `logs.rs` already contains `log_timeout()` and `log_interrupt()`, but **nothing calls them**.
- `process.rs` uses `wait_with_output()`, which blocks forever. There is no timeout, no kill, no cancellation.
- `process.rs` splits commands with `split(' ')`; quoted arguments and escapes are not supported.
- `kahn::commands()` and `process::run_multi_chained()` are only used in tests, not by the engine. `PROMPT.md` describes a level-batch execution model that the actual engine does not use.
- `Cargo.toml` lists `petgraph` and `itertools`, but neither is used in `src/` or `tests/`.

---

## 3. Compliance with PROJECT.md

### 3.1 Concurrent architecture

| Requirement | Status | Missing |
|---|---|---|
| At least two concurrent activities | ✅ | Multiple tasks/processes and the scheduler thread. |
| Justified choice: processes, threads, or hybrid | 🟡 | The code is hybrid (threads supervise child processes), but there is no written justification. Must go in the report. |
| At least one precedence/synchronization constraint | ✅ | `deps`, ready set, `mpsc` result channel. |
| Precise identification of shared data | ❌ | Not documented. The report must identify scheduler state, result channel, global logs, and future cancellation flags. |
| Clean termination mechanism | 🟡 | Normal completion is clean. Missing: SIGINT handling, child killing, timeout termination, partial report, exit code 130. |

### 3.2 Error handling

| Required error | Status | Missing |
|---|---|---|
| Process or thread creation error | ✅ | Process spawn failure becomes `never_run`; thread spawn failure is handled in the engine. A fixed pool will need its own worker-spawn failure handling. |
| Incorrect user input | 🟡 | Invalid JSON and missing files are handled. CLI has no flags or argument validation; Python CLI is a stub. |
| Unavailable resource or file | 🟡 | Missing files are handled. Resource constraints do not exist yet. |
| Activity ends with an error | ✅ | Exit status is captured and reported. |
| Timeout exceeded | ❌ | No timeout enforcement. |
| User interruption | ❌ | No SIGINT handler. |
| No bare `except: pass` | ✅ / N/A | Rust uses `Result`; Python has no error handling yet. If a Python CLI is added, it must map exceptions properly. |

### 3.3 Logging

| Required field | Status |
|---|---|
| Date and time | ✅ |
| Level | ✅ |
| PID | ✅ |
| Thread id | ✅ |
| Task | ✅ |
| Start and end | ✅ |
| Errors | ✅ |
| Return code | ✅ |

Missing enhancements:

- run/session id;
- per-task duration;
- timeout, skip, cancel, and interrupt events actually emitted;
- structured JSONL output for experiments;
- a global mutex around console/file writes to avoid interleaving;
- log level filtering.

---

## 4. Missing deliverables

| Deliverable | Status | What is missing |
|---|---|---|
| Complete source code | 🟡 | Core exists, but mandatory theme features are missing. |
| `README.md` | 🟡 | Exists and is good for the current features, but outdated: mentions `run.sh` instead of `nizam.sh`, no new fields, no metrics, no experiments, no Python CLI, no error-handling matrix. |
| `requirements.txt` | ❌ | Missing. Needed for Python tooling and `matplotlib` experiments. |
| Test sets | 🟡 | 48 tests exist, but none cover cancellation, timeout, interruption, sequential mode, critical path, resources, CLI flags, or Python API. |
| Experimental data | ❌ | No generated graphs or workloads. |
| Raw results | ❌ | No CSV/JSON measurement output. |
| Graphs and tables | ❌ | No plots or LaTeX tables. |
| LaTeX report | ❌ | No `report/` directory, no 12–15 page report. |
| Beamer presentation | ❌ | No `slides/` directory. |
| Functional demo | 🟡 | Templates exist for normal, parallel, diamond, platform, chained, and failure cases. Missing timeout, interruption, cancellation, performance, and resource demos. `demo/` is gitignored and contains an unrelated `rdn` project. |
| References and AI declaration | ❌ | No report yet; `PROJECT.md` requires declaring AI assistance and citing libraries. |

---

## 5. Rust vs Python: what each layer needs

### Rust layer

The Rust layer is the right place for the engine, and it already has the correct separation:

- `json` = parsing/model;
- `kahn` = scheduling;
- `process` = OS execution;
- `engine` = orchestration;
- `logs` = traces;
- `main` = CLI;
- `lib` = Python bindings.

What it needs:

1. Extend the model with `timeout`, `weight`, `resources`, `cancel_dependents_on_failure`, and global `limits`.
2. Add task states (`Succeeded`, `Failed`, `TimedOut`, `Skipped`, `Cancelled`).
3. Add a fixed worker pool (`src/executor.rs` or inside `engine.rs`).
4. Add cancellation propagation, timeout enforcement, and SIGINT handling.
5. Add `src/metrics.rs` for work and critical path.
6. Add report export (JSON/CSV) and DOT graph export.
7. Add CLI options with `clap`.
8. Add tests for every required error case.

### Python layer

The Python layer is **not yet a high-level layer**. It is a demo entry point. To make it one:

1. Fix packaging:
   - add `nizam/__init__.py`;
   - rename the extension module to `nizam._core` (or `nizam_core`) to avoid the package/module name conflict;
   - configure `module-name` in `pyproject.toml`;
   - add `[project.scripts] nizam = "nizam.cli:main"`;
   - add dependencies and `requirements.txt`.
2. Replace `nizam/__main__.py` with a real CLI:
   - `nizam init` → create `Nizam.json`;
   - `nizam check [template]` → validate and print schedule;
   - `nizam run [template]` → execute, show progress and summary;
   - `nizam graph [template]` → DOT output;
   - `nizam report [template]` → JSON/CSV export.
3. Implement `nizam/args.py` with `argparse` subcommands and validation.
4. Map Rust errors to clean Python messages and exit codes.
5. Handle `KeyboardInterrupt` and propagate interruption to the engine.
6. Expose from Rust: `Engine.check()`, `Engine.run_with(workers, sequential, timeout, cancel_dependents)`, `Execution.stats`, `TaskResult.state`, `task_id`, `duration_ms`, `reason`.
7. Add Python tests (`pytest`) and a smoke test.
8. Remove the demo `add(1,2)` function from the public API.

Without this, the Python layer does not add value to the project and may even break the demonstration.

---

## 6. Documentation and consistency problems

`PROMPT.md` is partly outdated relative to the code:

- It says `src/logs.rs` is a stub; it is implemented.
- It says the engine divides levels into batches and uses `process::run_multi_chained`; the actual engine dynamically dispatches tasks with one thread per task.
- It says `kahn` converts task IDs to command batches for execution; `kahn::commands` is only used in tests.
- It says `task_manager.rs` handles dependency validation; it only finds unknown dependencies.

Other inconsistencies:

- `README.md` refers to `run.sh`; the repository has `nizam.sh` and `nizam.bat`.
- `nizam.sh` help text says `Usage: ./run.sh ...`.
- `plan.txt` describes modules as stubs; it is outdated and untracked.
- `petgraph` and `itertools` are unused dependencies; either use them or remove them and explain the remaining libraries in the report.
- `demo/` is in `.gitignore`, so a demo placed there will not be delivered. Use `scripts/` or `examples/`.
- `nizam/nizam.abi3.so` is a build artifact; the Python package must be installable from source with Maturin.
- `src/logs.rs` and `src/task_manager.rs` have uncommitted modifications; they should be committed or intentionally kept.

---

## 7. Prioritized backlog

### P0 — Mandatory for THEME 1

1. **Task outcomes and cancellation**
   - Add `TaskState` and extend `ProcInfo` with `task_id`, `state`, `reason`, `duration_ms`.
   - On failure, mark all transitive dependents as `Skipped` with `never_run=true`.
   - Add `cancel_dependents_on_failure`, default `true`.
   - Update `engine.rs`, `logs.rs`, `lib.rs`, tests.
   - Acceptance: a failed task prevents its children and grandchildren from running; results record why.

2. **Timeout**
   - Add global and per-task `timeout` fields.
   - Replace blocking `wait_with_output` with a deadline loop using `try_wait`, pipe readers, and `kill`.
   - Emit `TimedOut`, call `log_timeout`, treat it as a failure for cancellation.
   - Acceptance: `sleep 5` with `timeout: 0.2` is killed and reported in under a second.

3. **User interruption**
   - Add `ctrlc` in the CLI.
   - Use an `AtomicBool` checked by the scheduler and workers.
   - Kill running children, mark pending tasks `Cancelled`, return a partial report, exit 130.
   - Acceptance: Ctrl+C stops the run cleanly and no child process is left behind.

4. **Sequential reference mode**
   - Add `ExecutionMode::Sequential` and `--sequential`.
   - Run the topological order with one worker.
   - Acceptance: same DAG, one task at a time; usable as the performance baseline.

5. **Explicit worker pool**
   - Add a fixed pool of N worker threads consuming jobs from a channel.
   - Keep `limite_tasks` as the pool size and add `--workers`.
   - Acceptance: never more than N tasks run concurrently; no thread per task.

6. **Work and critical path**
   - Add `src/metrics.rs`.
   - Use `weight` for planned metrics and measured durations for actual metrics.
   - Compute `work`, `critical_path`, `critical_path_tasks`, `theoretical_speedup`.
   - Export via `--report-json` and `--report-csv`.
   - Acceptance: correct results on chain, diamond, and parallel graphs.

7. **Resource constraints**
   - Add `resources` per task (`licenses`, `memory_mb`, `kind`) and global `limits`.
   - Track usage in the scheduler; dispatch only when resources are available; release on completion.
   - Acceptance: a license limit of 2 never allows 3 concurrent licensed tasks.

### P1 — Mandatory for PROJECT.md

8. **Logging upgrades**
   - Add `run_id`, duration, events (`start`, `end`, `error`, `timeout`, `skip`, `interrupt`, `summary`), JSONL format, log level, and a mutex around writes.

9. **CLI hardening**
   - Use `clap`; add `--workers`, `--sequential`, `--timeout`, `--cancel-dependents`, `--check`, `--report-json`, `--report-csv`, `--dot`, `--log-file`, `--log-format`, `--log-level`.
   - Validate input and return exit codes 0/1/2/130.

10. **Python high-level layer**
    - Fix packaging and add a real `nizam` console command with `init`, `check`, `run`, `graph`, and `report`.
    - Add options, error mapping, interruption handling, and tests.

11. **Test coverage**
    - Add tests for cancellation, timeout, interruption, sequential mode, pool limit, critical path, resources, CLI errors, and Python API.

12. **README and requirements**
    - Update the README with the final architecture, schema, CLI, error handling, experiments, and Python usage.
    - Fix `run.sh` → `nizam.sh`.
    - Add `requirements.txt`.

### P2 — Deliverables

13. **Experiments**
    - Graph generator, benchmark runner, sequential vs parallel comparison, raw CSV, plots, LaTeX tables, hardware/protocol documentation.

14. **LaTeX report**
    - 12–15 pages with all sections required by `PROJECT.md`, including architecture, process/thread justification, synchronization, error handling, validation, experimental protocol, results, discussion, limitations, references, and AI declaration.

15. **Beamer presentation**
    - 10-minute presentation with architecture, scheduler, failure handling, demo plan, and results.

16. **Demo**
    - Script covering normal operation, concurrency, controlled failure, timeout, clean interruption, performance, and resource limits.

17. **Cleanup**
    - Remove unused dependencies, update `PROMPT.md`/`plan.txt`, fix `nizam.sh` help, and ensure the demo is not in a gitignored directory.

---

## 8. TODO — step-by-step implementation checklist

Work through the phases in order. Each phase should end with `cargo fmt`, `cargo clippy`, and `cargo test`.

### Phase 0 — Preparation

- [X] Commit or stash the current uncommitted changes in `src/logs.rs` and `src/task_manager.rs`.
- [X] Record the baseline: `cargo test` → 48 tests passing.
- [X] Decide whether the Rust CLI or the Python CLI is the primary demo interface. Recommended: Python CLI as the high-level layer, Rust engine underneath.
- [X] Remove or justify unused dependencies `petgraph` and `itertools`.

### Phase 1 — Task outcomes and cancellation

- [X] Add `TaskState` enum in `src/process.rs` or a new `src/task.rs`.
- [X] Extend `ProcInfo` with `task_id`, `state`, `reason`, `duration_ms`, `started_offset_ms`.
- [X] Keep `ProcInfo::is_ok()` compatible.
- [X] Add `cancel_dependents_on_failure: Option<bool>` to `Model` in `src/json.rs` (default `true` in the engine).
- [X] Update `engine.rs`:
  - [X] maintain per-task state;
  - [X] on failure, traverse `dependents` and mark all transitive descendants `Skipped`;
  - [X] record skipped tasks in `results` with `never_run=true` and a reason;
  - [X] keep `exit_on_first_error` as a separate global stop.
- [X] Update `logs.rs` with `log_skip`.
- [X] Update `lib.rs` to expose `state`, `task_id`, `reason`, `duration_ms`.
- [X] Add tests:
  - [X] direct child skipped;
  - [X] grandchild skipped;
  - [X] independent branch still runs;
  - [X] `cancel_dependents_on_failure=false` preserves the old behavior.
- [X] Update `templates/failures/continue_after_failure.json` to set the flag explicitly.
- [X] Add a new cancellation template.

### Phase 2 — Timeout

- [X] Add `timeout: Option<f64>` to `TaskOptions` and `Model` in `src/json.rs`.
- [X] Validate: absent = no timeout; `<= 0` = warning and ignored.
- [X] Replace blocking `wait_with_output` with a timeout-aware wait in `src/process.rs`:
  - [X] take stdout/stderr pipes;
  - [X] spawn reader threads;
  - [X] poll `try_wait` with a deadline;
  - [X] on deadline, call `kill()`, wait, and mark `TimedOut`;
  - [X] join reader threads and reconstruct `Output`.
- [X] Call `log_timeout` on timeout.
- [X] Treat timeout as a failure for cancellation and `exit_on_first_error`.
- [X] Add tests:
  - [X] `sleep 5` with `timeout: 0.2` finishes quickly;
  - [X] state is `TimedOut`;
  - [X] dependents are skipped;
  - [X] stdout/stderr are still captured.
- [X] Document the timeout field in `README.md`.

### Phase 3 — User interruption and clean termination

- [X] Add `ctrlc` to `Cargo.toml`.
- [X] Add an `Arc<AtomicBool>` interrupt flag to the execution options.
- [X] Install the Ctrl+C handler in `src/main.rs`; do not install it in the library.
- [X] In the worker loop, check the flag every ~10 ms; kill the child and return `Cancelled`.
- [X] In the scheduler, stop dispatching on interrupt and mark pending tasks `Cancelled`.
- [X] Call `log_interrupt`.
- [X] Return a partial `Execution` report.
- [X] Exit with code 130 from the CLI.
- [X] Optional: second Ctrl+C exits immediately.
- [X] Add a test that sets the flag programmatically and asserts clean termination.
- [X] Document the limitation: grandchildren may survive unless process groups are used.

### Phase 4 — Sequential reference mode

- [X] Add `ExecutionMode { Parallel, Sequential }`.
- [X] Add `Engine::execute_with(options, ...)` while keeping `Engine::execute(...)`.
- [X] Implement sequential execution with one worker in topological order.
- [X] Add `--sequential` to the Rust CLI.
- [X] Add tests:
  - [X] tasks run one at a time;
  - [X] order matches the topological order;
  - [X] elapsed time is close to the sum of durations.

### Phase 5 — Explicit worker pool

- [X] Create `src/executor.rs` (or refactor inside `engine.rs`).
- [X] Define `Job { task_id, cmd, timeout }` and `JobResult { task_id, ProcInfo }`.
- [X] Spawn exactly N worker threads; N = `limite_tasks` or `--workers`, capped by task count.
- [X] Use an `mpsc` channel for jobs and another for results.
- [X] Handle worker-thread creation failure.
- [X] Ensure the scheduler never dispatches more than N jobs.
- [X] Add tests proving the concurrency limit is respected.
- [X] Update `README.md` and the report architecture section.

### Phase 6 — Work and critical path

- [X] Add `weight: Option<f64>` to `TaskOptions`.
- [X] Add `src/metrics.rs`:
  - [X] `work = Σ duration`;
  - [X] `critical_path = max` path sum over the DAG;
  - [X] `critical_path_tasks`;
  - [X] `theoretical_speedup = work / critical_path`;
  - [X] planned metrics using weights and measured metrics using durations.
- [X] Store per-task start/end/duration in `ProcInfo`.
- [X] Add `ScheduleStats` to `Execution`.
- [X] Add `--report-json` and `--report-csv`.
- [X] Add tests on chain, diamond, parallel, and empty graphs.
- [X] Expose stats through the Python wrapper.

### Phase 7 — Resource constraints (optional extension)

- [X] Add `TaskResources { licenses, memory_mb, kind }` to `TaskOptions`.
- [X] Add `ResourceLimits { licenses, memory_mb, kinds }` to `Model`.
- [X] Validate that a task request does not exceed a global limit.
- [X] Track used licenses, memory, and per-kind counts in the scheduler.
- [X] Dispatch only when resources are available; release on completion.
- [X] Add tests for licenses, memory, and kind limits.
- [X] Add a demo template and a Gantt chart for the report.

### Phase 8 — Logging and CLI

- [X] Add `run_id` to `LogEntry`.
- [X] Add `event` and `duration_ms` to `LogEntry`.
- [X] Add a global `Mutex` around console/file writes.
- [X] Add JSONL output (`--log-format json`).
- [X] Add `--log-level`.
- [X] Keep `NIZAM_LOG_FILE` working.
- [X] Add `clap` and implement all CLI flags from section 7.
- [X] Add `--check`, `--report-json`, `--report-csv`, `--dot`.
- [X] Validate input and use exit codes 0/1/2/130.
- [X] Add CLI tests with `env!("CARGO_BIN_EXE_nizam")`.

### Phase 9 — Python high-level layer

- [X] Add `nizam/__init__.py`.
- [X] Resolve the package/extension name conflict (`nizam._core` or `nizam_core`).
- [X] Configure `module-name` in `pyproject.toml`.
- [X] Add `[project.scripts] nizam = "nizam.cli:main"`.
- [X] Add `nizam/cli.py` with subcommands `init`, `check`, `run`, `graph`, `report`.
- [X] Implement `nizam/args.py` with `argparse`.
- [X] Fix `nizam/init.py` imports.
- [X] Map Rust errors to clean messages and exit codes.
- [X] Handle `KeyboardInterrupt`.
- [X] Add `Engine.check()` and `Engine.run_with(...)` in Rust.
- [X] Expose `Execution.stats`, `TaskResult.state`, `task_id`, `duration_ms`, `reason`.
- [X] Remove the demo `add(1,2)` from the public API.
- [X] Add `pytest` tests and a smoke test.

### Phase 10 — Tests and CI

- [X] Add tests for every mandatory theme feature.
- [X] Add tests for every required error case from `PROJECT.md`.
- [X] Add tests for the Python API.
- [X] Add `cargo fmt --check` and `cargo clippy -- -D warnings` to CI.
- [X] Keep the Ubuntu/Windows matrix.
- [X] Run the full suite and record the test count.

Phase 10 verification: 66 Rust tests and 5 Python tests passed.

### Phase 11 — Experiments

- [X] Create `experiments/gen_graphs.py`.
- [X] Create `experiments/run_benchmarks.py`.
- [X] Create `experiments/plot_results.py`.
- [X] Generate graphs: chain, diamond, independent, random DAG, mixed I/O + CPU.
- [X] Run sequential and parallel with `workers = 1, 2, 4, 8`.
- [X] Use 1 warm-up + 5 repetitions; record median and standard deviation.
- [X] Run failure, timeout, interruption, and resource scenarios.
- [X] Save raw results in `experiments/raw/`.
- [X] Save plots in `experiments/figures/`.
- [X] Save LaTeX tables in `experiments/tables/`.
- [X] Document hardware, software versions, and commands in `experiments/README.md`.

Phase 11 verification: 72 Rust tests and 7 Python tests passed; the full
benchmark and scenario pipeline regenerated `experiments/raw/`,
`experiments/figures/`, and `experiments/tables/`.

### Phase 12 — Report, slides, and demo

- [X] Create `report/main.tex` and `report/sections/`.
- [X] Write the 12–15 page report in English with all required sections.
- [X] Include the requirement compliance matrix, architecture diagram, state machine, error-handling matrix, experimental protocol, results, and discussion.
- [X] Include references and the AI-assistance declaration.
- [X] Compile with `latexmk -pdf`.
- [X] Create `slides/main.tex` (Beamer, 10 minutes).
- [X] Create `scripts/demo.sh` covering normal, concurrent, failure, timeout, interruption, and performance scenarios.
- [ ] Rehearse the 10-minute presentation and 5-minute demo.
- [ ] Record a short backup video if possible.

Phase 12 verification: the report compiled with `latexmk -pdf` to `report/main.pdf`, the Beamer slides compiled to `slides/main.pdf`, and `scripts/demo.sh` ran the full demo sequence successfully. The final rehearsal and backup video remain for the presenter.

### Phase 13 — Cleanup

- [X] Update `README.md` with the final feature set, CLI, Python usage, experiments, and architecture.
- [X] Fix `run.sh` → `nizam.sh` references.
- [X] Fix the `nizam.sh` help text.
- [ ] Update `PROMPT.md` so it matches the final architecture.
- [X] Remove unused dependencies.
- [X] Ensure `requirements.txt` is present.
- [X] Ensure no demo files are in the gitignored `demo/` directory.
- [X] Run `cargo fmt`, `cargo clippy`, `cargo test`, and the Python tests one final time.

Phase 13 verification: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`, and the Python suite all pass after the final cleanup commits; the
demo directory contains no tracked files and `requirements.txt` plus the final
README experiments section are in place.

---

## 9. Definition of done

The project is compliant when:

- [ ] All THEME 1 mandatory features are implemented and tested.
- [ ] A failed task cancels all transitive dependents, and the outcome is visible in results and logs.
- [ ] Timeout and Ctrl+C produce a clean partial report and terminate child processes.
- [ ] A sequential reference mode exists and is used in the performance comparison.
- [ ] A fixed worker pool respects the configured limit.
- [ ] Work and critical path are computed and exported.
- [ ] Resource constraints are implemented (optional but recommended).
- [ ] `PROJECT.md` error cases are all handled and documented.
- [ ] Logs contain timestamp, level, PID, thread id, task, start/end, errors, and return code.
- [ ] The Python layer is installable and provides a real high-level CLI.
- [ ] Experiments include raw data, graphs, and tables.
- [ ] The LaTeX report is 12–15 pages and covers all required sections.
- [ ] The Beamer presentation exists and fits 10 minutes.
- [ ] The demo covers normal operation, concurrency, controlled failure, clean termination, and performance.
- [ ] `cargo test`, `cargo clippy`, and `cargo fmt --check` pass.
