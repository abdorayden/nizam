/// this file has engine functionalities
/// plugs with:
///  json.rs
///  kahn.rs
///  logs.rs
///  process.rs
///  task_manager.rs
///

use super::json::{EngineTemplate, Model, Tasks};
use super::kahn::{self, KahnResult};
use super::logs::{log_end, log_interrupt, log_skip, log_start, log_task_error, log_timeout};
use super::process::{self, ProcInfo, TaskState};
use super::task_manager::find_missing_dep;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub type LogingError = fn (msg: String);
pub type LogingWarning = fn (msg: String);
pub type LogingNote = fn (msg: String);
pub type Quit = fn ();

pub struct Engine {
    pub template: EngineTemplate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionMode {
    #[default]
    Parallel,
    Sequential,
}

/// Options shared with an executing engine run.
#[derive(Clone, Debug)]
pub struct ExecutionOptions {
    pub interrupt: Arc<AtomicBool>,
    pub mode: ExecutionMode,
}

impl Default for ExecutionOptions {
    fn default() -> Self {
        Self {
            interrupt: Arc::new(AtomicBool::new(false)),
            mode: ExecutionMode::Parallel,
        }
    }
}

/// everything a successful engine run produced
#[derive(Debug)]
pub struct Execution {
    /// the parsed template (bindings already substituted)
    /// saved it it might be used for reports
    pub model: Model,
    /// the schedule produced by kahn's algorithm
    /// kahn result too
    pub schedule: KahnResult,
    /// process results in the order the tasks were executed
    pub results: Vec<ProcInfo>,
    /// whether the run stopped because an interrupt was requested
    pub interrupted: bool,
}

fn release_dependents(
    task_id: &str,
    dependents: &HashMap<String, Vec<String>>,
    remaining_deps: &mut HashMap<String, usize>,
    ready: &mut BTreeSet<String>,
) {
    if let Some(children) = dependents.get(task_id) {
        for child in children {
            if let Some(count) = remaining_deps.get_mut(child) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(child.clone());
                }
            }
        }
    }
}

fn skip_descendants(
    failed_task: &str,
    dependents: &HashMap<String, Vec<String>>,
    tasks: &Tasks,
    task_states: &mut HashMap<String, TaskState>,
    completed_results: &mut HashMap<String, ProcInfo>,
    ready: &mut BTreeSet<String>,
) {
    let mut pending = dependents
        .get(failed_task)
        .cloned()
        .unwrap_or_default();
    let mut visited = BTreeSet::new();

    while let Some(task_id) = pending.pop() {
        if !visited.insert(task_id.clone()) {
            continue;
        }

        if let Some(children) = dependents.get(&task_id) {
            pending.extend(children.iter().cloned());
        }

        if task_states.contains_key(&task_id) {
            continue;
        }

        ready.remove(&task_id);
        let cmd = tasks
            .get(&task_id)
            .and_then(|task| task.cmd.as_str())
            .unwrap_or_default()
            .to_string();
        let reason = format!("dependency `{failed_task}` failed");
        log_skip(&task_id, &reason);
        task_states.insert(task_id.clone(), TaskState::Skipped);
        completed_results.insert(
            task_id.clone(),
            ProcInfo::skipped(task_id, cmd, reason),
        );
    }
}

fn cancel_pending_tasks(
    tasks: &Tasks,
    task_states: &mut HashMap<String, TaskState>,
    running_tasks: &BTreeSet<String>,
    completed_results: &mut HashMap<String, ProcInfo>,
    ready: &mut BTreeSet<String>,
) {
    let mut pending_ids: Vec<String> = tasks
        .keys()
        .filter(|task_id| {
            !task_states.contains_key(*task_id) && !running_tasks.contains(*task_id)
        })
        .cloned()
        .collect();
    pending_ids.sort();

    for task_id in pending_ids {
        ready.remove(&task_id);
        let cmd = tasks[&task_id].cmd.as_str().unwrap_or_default().to_string();
        let info = ProcInfo::cancelled(
            task_id.clone(),
            cmd,
            "interrupted before task started".to_string(),
            true,
        );
        task_states.insert(task_id.clone(), TaskState::Cancelled);
        completed_results.insert(task_id, info);
    }
}

fn timeout_duration(seconds: f64) -> Duration {
    if seconds >= u64::MAX as f64 {
        Duration::MAX
    } else {
        Duration::from_secs_f64(seconds)
    }
}

impl Engine {
    pub fn new(template: &str) -> Self {
        Self {
            template : EngineTemplate::new(template),
        }
    }

    /// validates the template and computes the schedule without running anything.
    /// reports through `error` and returns `None` when the template is not runnable.
    fn prepare(&self, error: LogingError) -> Option<(Model, KahnResult)> {
        if let Some(err) = self.template.get_error() {
            error(err);
            return None;
        }

        let model = self.template.parse();

        if let Some((task, dep)) = find_missing_dep(&model.tasks) {
            error(format!("task `{task}` depends on unknown task `{dep}`"));
            return None;
        }

        let schedule = kahn::sort(&model.tasks);

        if schedule.has_cycle {
            let mut blocked: Vec<String> = model
                .tasks
                .keys()
                .filter(|id| !schedule.order.contains(id))
                .cloned()
                .collect();
            blocked.sort();
            error(format!(
                "dependency cycle detected between tasks: {}",
                blocked.join(", ")
            ));
            return None;
        }

        Some((model, schedule))
    }

    /// runs the template and returns the execution report.
    ///
    /// logging goes through the callbacks; `None` means the template could not
    /// be executed (load error, unknown dependency or cycle).
    pub fn execute(
        &self,
        error: LogingError,
        warning: LogingWarning,
        note: LogingNote,
    ) -> Option<Execution> {
        self.execute_with_options(ExecutionOptions::default(), error, warning, note)
    }

    pub fn execute_with_options(
        &self,
        options: ExecutionOptions,
        error: LogingError,
        warning: LogingWarning,
        note: LogingNote,
    ) -> Option<Execution> {
        self.execute_with(options, error, warning, note)
    }

    pub fn execute_with(
        &self,
        options: ExecutionOptions,
        error: LogingError,
        warning: LogingWarning,
        note: LogingNote,
    ) -> Option<Execution> {
        let interrupt = options.interrupt;
        let mode = options.mode;
        let (mut model, schedule) = self.prepare(error)?;

        if model.timeout.is_some_and(|timeout| timeout <= 0.0) {
            warning("timeout must be greater than zero, ignoring global timeout".to_string());
            model.timeout = None;
        }

        let mut task_ids: Vec<String> = model.tasks.keys().cloned().collect();
        task_ids.sort();
        for task_id in task_ids {
            let task = model.tasks.get_mut(&task_id).expect("task id came from the map");
            if task.timeout.is_some_and(|timeout| timeout <= 0.0) {
                warning(format!(
                    "timeout for task `{task_id}` must be greater than zero, ignoring it"
                ));
                task.timeout = None;
            }
        }

        let exit_on_first_error = model.exit_on_first_error.unwrap_or(false);
        let cancel_dependents_on_failure = model.cancel_dependents_on_failure.unwrap_or(true);

        let limit = match model.limite_tasks {
            Some(n) if n > 0 => Some(n as usize),
            Some(_) => {
                warning("limite_tasks must be a positive number, ignoring it".to_string());
                None
            }
            None => None,
        };

        let max_running = if mode == ExecutionMode::Sequential {
            1
        } else {
            limit.unwrap_or_else(|| model.tasks.len().max(1))
        };
        let mut remaining_deps: HashMap<String, usize> = model
            .tasks
            .iter()
            .map(|(id, task)| (id.clone(), task.deps.len()))
            .collect();
        let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
        for (id, task) in &model.tasks {
            for dependency in &task.deps {
                dependents
                    .entry(dependency.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        for children in dependents.values_mut() {
            children.sort();
        }

        // A sorted ready set keeps dispatch deterministic while allowing tasks
        // to start as soon as their own dependencies finish.
        let mut ready: BTreeSet<String> = remaining_deps
            .iter()
            .filter_map(|(id, count)| (*count == 0).then_some(id.clone()))
            .collect();
        let (completed_tx, completed_rx) = mpsc::channel::<(String, ProcInfo)>();
        let mut completed_results: HashMap<String, ProcInfo> = HashMap::new();
        let mut task_states: HashMap<String, TaskState> = HashMap::new();
        let mut running_tasks: BTreeSet<String> = BTreeSet::new();
        let mut running = 0usize;
        let mut stop_scheduling = false;
        let mut interrupted = false;
        let mut sequential_next = 0usize;
        let execution_started_at = Instant::now();

        note(format!(
            "running {} task(s) with a concurrency limit of {}",
            model.tasks.len(), max_running
        ));

        while !ready.is_empty() || running > 0 {
            if !interrupted && interrupt.load(std::sync::atomic::Ordering::SeqCst) {
                interrupted = true;
                stop_scheduling = true;
                log_interrupt();
                cancel_pending_tasks(
                    &model.tasks,
                    &mut task_states,
                    &running_tasks,
                    &mut completed_results,
                    &mut ready,
                );
            }

            while !stop_scheduling && running < max_running {
                if interrupt.load(std::sync::atomic::Ordering::SeqCst) {
                    if !interrupted {
                        interrupted = true;
                        log_interrupt();
                    }
                    stop_scheduling = true;
                    cancel_pending_tasks(
                        &model.tasks,
                        &mut task_states,
                        &running_tasks,
                        &mut completed_results,
                        &mut ready,
                    );
                    break;
                }

                let task_id = match mode {
                    ExecutionMode::Parallel => ready.pop_first(),
                    ExecutionMode::Sequential => {
                        while schedule
                            .order
                            .get(sequential_next)
                            .is_some_and(|task_id| task_states.contains_key(task_id))
                        {
                            sequential_next += 1;
                        }
                        match schedule.order.get(sequential_next) {
                            Some(task_id) if ready.remove(task_id) => {
                                sequential_next += 1;
                                Some(task_id.clone())
                            }
                            _ => None,
                        }
                    }
                };
                let Some(task_id) = task_id else {
                    break;
                };
                let cmd = model.tasks[&task_id]
                    .cmd
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let task_timeout = model.tasks[&task_id]
                    .timeout
                    .or(model.timeout)
                    .map(timeout_duration);

                let sender = completed_tx.clone();
                let thread_task_id = task_id.clone();
                let thread_cmd = cmd.clone();
                let worker_interrupt = Arc::clone(&interrupt);
                let task_started_offset_ms = execution_started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let task_started_at = Instant::now();
                let thread_spawned_at = task_started_at;
                let thread_result = thread::Builder::new()
                    .name(format!("task-{task_id}"))
                    .spawn(move || {
                        log_start(&thread_task_id, &thread_cmd);

                        let mut info = if worker_interrupt.load(std::sync::atomic::Ordering::SeqCst) {
                            process::ProcInfo::cancelled(
                                thread_task_id.clone(),
                                thread_cmd,
                                "interrupted by user".to_string(),
                                true,
                            )
                        } else {
                            match process::run_cmd_async(thread_cmd.clone()) {
                                Ok(child) => process::wait_child_with_timeout_and_interrupt(
                                    thread_cmd,
                                    child,
                                    task_timeout,
                                    Some(worker_interrupt),
                                ),
                                Err(spawn_error) => {
                                    process::spawn_failure(thread_cmd, spawn_error)
                                }
                            }
                        };
                        info.task_id = thread_task_id.clone();
                        info.started_offset_ms = task_started_offset_ms;
                        info.duration_ms = task_started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;

                        match info.state {
                            TaskState::TimedOut => log_timeout(&thread_task_id),
                            TaskState::Cancelled | TaskState::Succeeded => {}
                            TaskState::Failed | TaskState::Skipped => {
                                let detail = info.err.as_deref().unwrap_or("task failed");
                                log_task_error(&thread_task_id, detail);
                            }
                        }

                        let code = if info.never_run || info.state == TaskState::Cancelled {
                            None
                        } else {
                            info.status.code()
                        };
                        log_end(&thread_task_id, code);

                        let _ = sender.send((thread_task_id, info));
                    });

                match thread_result {
                    Ok(_) => {
                        running += 1;
                        running_tasks.insert(task_id);
                    }
                    Err(thread_error) => {
                        log_task_error(
                            &task_id,
                            &format!("cannot create thread: {thread_error}"),
                        );
                        log_end(&task_id, None);
                        let mut info = process::spawn_failure(cmd, thread_error);
                        info.task_id = task_id.clone();
                        info.started_offset_ms = task_started_offset_ms;
                        info.duration_ms = thread_spawned_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        task_states.insert(task_id.clone(), info.state);
                        completed_results.insert(task_id.clone(), info);

                        if exit_on_first_error {
                            stop_scheduling = true;
                            note("exit_on_first_error is set, stopping new tasks".to_string());
                        }
                        if cancel_dependents_on_failure {
                            skip_descendants(
                                &task_id,
                                &dependents,
                                &model.tasks,
                                &mut task_states,
                                &mut completed_results,
                                &mut ready,
                            );
                        } else if !exit_on_first_error {
                            release_dependents(&task_id, &dependents, &mut remaining_deps, &mut ready);
                        }
                    }
                }
            }

            if running == 0 {
                break;
            }

            let (task_id, info) = completed_rx
                .recv()
                .expect("task waiter thread should report its result");
            running -= 1;
            running_tasks.remove(&task_id);
            if info.state == TaskState::Cancelled {
                if !interrupted {
                    interrupted = true;
                    log_interrupt();
                }
                stop_scheduling = true;
                task_states.insert(task_id.clone(), TaskState::Cancelled);
                completed_results.insert(task_id, info);
                cancel_pending_tasks(
                    &model.tasks,
                    &mut task_states,
                    &running_tasks,
                    &mut completed_results,
                    &mut ready,
                );
                continue;
            }

            let failed = info.state != TaskState::Succeeded || info.never_run;
            task_states.insert(task_id.clone(), info.state);
            completed_results.insert(task_id.clone(), info);

            if failed {
                if exit_on_first_error && !stop_scheduling {
                    stop_scheduling = true;
                    note("exit_on_first_error is set, stopping new tasks".to_string());
                }
                if cancel_dependents_on_failure {
                    skip_descendants(
                        &task_id,
                        &dependents,
                        &model.tasks,
                        &mut task_states,
                        &mut completed_results,
                        &mut ready,
                    );
                } else if !exit_on_first_error {
                    release_dependents(&task_id, &dependents, &mut remaining_deps, &mut ready);
                }
            } else {
                release_dependents(&task_id, &dependents, &mut remaining_deps, &mut ready);
            }
        }

        // Preserve stable result ordering for callers even though tasks now
        // finish in completion order.
        let results = schedule
            .order
            .iter()
            .filter_map(|task_id| completed_results.remove(task_id))
            .collect();

        Some(Execution {
            model,
            schedule,
            results,
            interrupted,
        })
    }

    pub fn run (&self, 
        error: LogingError,
        warning: LogingWarning,
        note: LogingNote,
        quit: Quit
        ) {
        match self.execute(error, warning, note) {
            Some(exec) => {
                if exec.schedule.has_cycle {
                    quit()
                }
            }
            None => {
                quit()
            }
        }
    }
}
