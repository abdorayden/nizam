//! Engine orchestration across JSON templates, scheduling, processes and task state.

use super::executor::{Executor, Job};
use super::json::{EngineTemplate, Model, ResourceLimits, TaskOptions, TaskResources, Tasks};
use super::kahn::{self, KahnResult};
use super::logs::{log_interrupt, log_skip, log_task_error};
use super::metrics::{self, ScheduleStats};
use super::process::{self, ProcInfo, TaskState};
use super::task_manager::find_missing_dep;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[derive(Default)]
struct ResourceUsage {
    licenses: u64,
    memory_mb: u64,
    kinds: HashMap<String, usize>,
}

fn task_resources(task: &TaskOptions) -> TaskResources {
    task.resources.clone().unwrap_or_default()
}

fn resource_request_error(tasks: &Tasks, limits: Option<&ResourceLimits>) -> Option<String> {
    for (task_id, task) in tasks {
        let request = task_resources(task);
        let Some(limits) = limits else { continue };
        if limits
            .licenses
            .is_some_and(|limit| request.licenses > limit)
        {
            return Some(format!(
                "task `{task_id}` requests {} license(s), above the global limit",
                request.licenses
            ));
        }
        if limits
            .memory_mb
            .is_some_and(|limit| request.memory_mb > limit)
        {
            return Some(format!(
                "task `{task_id}` requests {} MB, above the global memory limit",
                request.memory_mb
            ));
        }
        if let Some(kind) = request.kind
            && limits
                .kinds
                .as_ref()
                .and_then(|kinds| kinds.get(&kind))
                .is_some_and(|limit| *limit == 0)
        {
            return Some(format!(
                "task `{task_id}` requests kind `{kind}`, whose global limit is zero"
            ));
        }
    }
    None
}

fn resources_available(
    task: &TaskOptions,
    limits: Option<&ResourceLimits>,
    used: &ResourceUsage,
) -> bool {
    let request = task_resources(task);
    let limits = limits.cloned().unwrap_or_default();
    if limits
        .licenses
        .is_some_and(|limit| used.licenses.saturating_add(request.licenses) > limit)
        || limits
            .memory_mb
            .is_some_and(|limit| used.memory_mb.saturating_add(request.memory_mb) > limit)
    {
        return false;
    }
    if let Some(kind) = request.kind
        && let Some(limit) = limits.kinds.as_ref().and_then(|kinds| kinds.get(&kind))
        && used.kinds.get(&kind).copied().unwrap_or(0) >= *limit
    {
        return false;
    }
    true
}

fn reserve_resources(task: &TaskOptions, used: &mut ResourceUsage) {
    let request = task_resources(task);
    used.licenses = used.licenses.saturating_add(request.licenses);
    used.memory_mb = used.memory_mb.saturating_add(request.memory_mb);
    if let Some(kind) = request.kind {
        *used.kinds.entry(kind).or_default() += 1;
    }
}

fn release_resources(task: &TaskOptions, used: &mut ResourceUsage) {
    let request = task_resources(task);
    used.licenses = used.licenses.saturating_sub(request.licenses);
    used.memory_mb = used.memory_mb.saturating_sub(request.memory_mb);
    if let Some(kind) = request.kind
        && let Some(count) = used.kinds.get_mut(&kind)
    {
        *count -= 1;
        if *count == 0 {
            used.kinds.remove(&kind);
        }
    }
}

pub type LogingError = fn(msg: String);
pub type LogingWarning = fn(msg: String);
pub type LogingNote = fn(msg: String);
pub type Quit = fn();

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
    pub workers: Option<usize>,
}

impl Default for ExecutionOptions {
    fn default() -> Self {
        Self {
            interrupt: Arc::new(AtomicBool::new(false)),
            mode: ExecutionMode::Parallel,
            workers: None,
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
    pub stats: ScheduleStats,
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
    let mut pending = dependents.get(failed_task).cloned().unwrap_or_default();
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
        completed_results.insert(task_id.clone(), ProcInfo::skipped(task_id, cmd, reason));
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
        .filter(|task_id| !task_states.contains_key(*task_id) && !running_tasks.contains(*task_id))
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
            template: EngineTemplate::new(template),
        }
    }

    pub fn check(&self, error: LogingError) -> Option<KahnResult> {
        self.prepare(error).map(|(_, schedule)| schedule)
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

        if let Some(reason) = resource_request_error(&model.tasks, model.resource_limits.as_ref()) {
            error(reason);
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
        let worker_override = options.workers;
        let (mut model, schedule) = self.prepare(error)?;

        if model.timeout.is_some_and(|timeout| timeout <= 0.0) {
            warning("timeout must be greater than zero, ignoring global timeout".to_string());
            model.timeout = None;
        }

        let mut task_ids: Vec<String> = model.tasks.keys().cloned().collect();
        task_ids.sort();
        for task_id in task_ids {
            let task = model
                .tasks
                .get_mut(&task_id)
                .expect("task id came from the map");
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

        let worker_override = match worker_override {
            Some(workers) if workers > 0 => Some(workers),
            Some(_) => {
                warning("workers must be a positive number, ignoring the override".to_string());
                None
            }
            None => None,
        };
        let requested_workers = if mode == ExecutionMode::Sequential {
            1
        } else {
            worker_override
                .or(limit)
                .unwrap_or_else(|| model.tasks.len().max(1))
        };
        let desired_workers = requested_workers.min(model.tasks.len());
        let (executor, worker_errors) = Executor::new(desired_workers);
        for worker_error in worker_errors {
            warning(format!("could not create a worker thread: {worker_error}"));
        }
        if !model.tasks.is_empty() && executor.worker_count() == 0 {
            error("could not create any task worker threads".to_string());
            return None;
        }
        let max_running = executor.worker_count();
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
        let mut completed_results: HashMap<String, ProcInfo> = HashMap::new();
        let mut task_states: HashMap<String, TaskState> = HashMap::new();
        let mut running_tasks: BTreeSet<String> = BTreeSet::new();
        let mut resource_usage = ResourceUsage::default();
        let mut running = 0usize;
        let mut stop_scheduling = false;
        let mut interrupted = false;
        let mut sequential_next = 0usize;
        let execution_started_at = Instant::now();

        note(format!(
            "running {} task(s) with a concurrency limit of {}",
            model.tasks.len(),
            max_running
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
                    ExecutionMode::Parallel => ready
                        .iter()
                        .find(|task_id| {
                            resources_available(
                                &model.tasks[*task_id],
                                model.resource_limits.as_ref(),
                                &resource_usage,
                            )
                        })
                        .cloned()
                        .and_then(|task_id| ready.remove(&task_id).then_some(task_id)),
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

                let task_started_offset_ms = execution_started_at
                    .elapsed()
                    .as_millis()
                    .min(u64::MAX as u128) as u64;
                let job = Job {
                    task_id: task_id.clone(),
                    cmd,
                    timeout: task_timeout,
                    started_offset_ms: task_started_offset_ms,
                    execution_started_at,
                    interrupt: Arc::clone(&interrupt),
                };

                match executor.dispatch(job) {
                    Ok(_) => {
                        reserve_resources(&model.tasks[&task_id], &mut resource_usage);
                        running += 1;
                        running_tasks.insert(task_id.clone());
                    }
                    Err(send_error) => {
                        let job = send_error.0;
                        let thread_error = std::io::Error::new(
                            std::io::ErrorKind::BrokenPipe,
                            "all task workers have stopped",
                        );
                        log_task_error(
                            &task_id,
                            &format!("cannot dispatch task to workers: {thread_error}"),
                        );
                        let mut info = process::spawn_failure(job.cmd, thread_error);
                        info.task_id = task_id.clone();
                        info.started_offset_ms = job.started_offset_ms;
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
                            release_dependents(
                                &task_id,
                                &dependents,
                                &mut remaining_deps,
                                &mut ready,
                            );
                        }
                    }
                }
            }

            if running == 0 {
                break;
            }

            let result = executor
                .receive()
                .expect("task waiter thread should report its result");
            let task_id = result.task_id;
            let info = result.info;
            running -= 1;
            running_tasks.remove(&task_id);
            release_resources(&model.tasks[&task_id], &mut resource_usage);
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
            .collect::<Vec<_>>();
        let stats = metrics::calculate(&model.tasks, &schedule.order, &results);

        Some(Execution {
            model,
            schedule,
            results,
            interrupted,
            stats,
        })
    }

    pub fn run(&self, error: LogingError, warning: LogingWarning, note: LogingNote, quit: Quit) {
        match self.execute(error, warning, note) {
            Some(exec) => {
                if exec.schedule.has_cycle {
                    quit()
                }
            }
            None => quit(),
        }
    }
}
