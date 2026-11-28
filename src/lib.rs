/// Python bindings for the Nizam task runner.
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

static PY_INTERRUPT: OnceLock<Arc<AtomicBool>> = OnceLock::new();

pub mod engine;
pub mod executor;
pub mod json;
pub mod kahn;
pub mod logs;
pub mod metrics;
pub mod process;
pub mod task_manager;

use crate::engine::{Engine, Execution, ExecutionMode, ExecutionOptions};
use crate::json::EngineTemplate;
use crate::logs::{log_error, log_note, log_warning};
use crate::process::{ProcInfo, TaskState};

#[pyclass(name = "Engine")]
struct EngineWrapper {
    engine: Engine,
}

#[pymethods]
impl EngineWrapper {
    #[new]
    fn new(template: String) -> Self {
        Self {
            engine: Engine::new(&template),
        }
    }

    /// Load, validate, and execute the template, returning its report.
    fn run(&self, py: Python<'_>) -> PyResult<Py<ExecutionWrapper>> {
        self.run_with(py, None, false, None, None)
    }

    #[pyo3(signature = (workers=None, sequential=false, timeout=None, cancel_dependents=None))]
    fn run_with(
        &self,
        py: Python<'_>,
        workers: Option<usize>,
        sequential: bool,
        timeout: Option<f64>,
        cancel_dependents: Option<bool>,
    ) -> PyResult<Py<ExecutionWrapper>> {
        if let Some(error) = self.engine.template.get_error() {
            return Err(PyRuntimeError::new_err(format!(
                "cannot load template: {error}"
            )));
        }
        let mut model = self.engine.template.parse();
        if let Some(value) = timeout {
            model.timeout = Some(value);
        }
        if let Some(value) = cancel_dependents {
            model.cancel_dependents_on_failure = Some(value);
        }
        let engine = Engine {
            template: EngineTemplate { model: Ok(model) },
        };
        let interrupt = PY_INTERRUPT
            .get_or_init(|| Arc::new(AtomicBool::new(false)))
            .clone();
        interrupt.store(false, std::sync::atomic::Ordering::SeqCst);
        let options = ExecutionOptions {
            interrupt,
            mode: if sequential {
                ExecutionMode::Sequential
            } else {
                ExecutionMode::Parallel
            },
            workers,
        };
        let execution = py.allow_threads(|| {
            engine.execute_with_options(options, log_error, log_warning, log_note)
        });
        match execution {
            Some(execution) => Py::new(py, ExecutionWrapper { execution }),
            None => Err(PyRuntimeError::new_err(
                "template could not be loaded or scheduled; check the template and dependencies",
            )),
        }
    }

    fn check(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        if let Some(error) = self.engine.template.get_error() {
            return Err(PyRuntimeError::new_err(format!(
                "cannot load template: {error}"
            )));
        }
        let schedule = self.engine.check(log_error).ok_or_else(|| {
            PyRuntimeError::new_err(
                "template could not be loaded or scheduled; check the template and dependencies",
            )
        })?;
        let result = PyDict::new(py);
        result.set_item("order", schedule.order)?;
        result.set_item("levels", schedule.levels)?;
        Ok(result.unbind())
    }

    fn graph(&self) -> PyResult<String> {
        if let Some(error) = self.engine.template.get_error() {
            return Err(PyRuntimeError::new_err(format!(
                "cannot load template: {error}"
            )));
        }
        let schedule = self.engine.check(log_error).ok_or_else(|| {
            PyRuntimeError::new_err(
                "template could not be loaded or scheduled; check the template and dependencies",
            )
        })?;
        let model = self.engine.template.parse();
        let mut dot = String::from("digraph tasks {\n");
        for id in schedule.order {
            dot.push_str(&format!("  \"{id}\";\n"));
            for dep in &model.tasks[&id].deps {
                dot.push_str(&format!("  \"{dep}\" -> \"{id}\";\n"));
            }
        }
        dot.push_str("}\n");
        Ok(dot)
    }
}

#[pyclass(name = "Execution")]
struct ExecutionWrapper {
    execution: Execution,
}

#[pymethods]
impl ExecutionWrapper {
    #[getter]
    fn interrupted(&self) -> bool {
        self.execution.interrupted
    }

    /// Task ids in topological execution order.
    #[getter]
    fn order(&self) -> Vec<String> {
        self.execution.schedule.order.clone()
    }

    /// Task ids grouped by dependency level.
    #[getter]
    fn levels(&self) -> Vec<Vec<String>> {
        self.execution.schedule.levels.clone()
    }

    /// Results in the order tasks were executed.
    #[getter]
    fn results(&self) -> Vec<ProcInfoWrapper> {
        self.execution
            .results
            .iter()
            .map(ProcInfoWrapper::from)
            .collect()
    }

    #[getter]
    fn succeeded(&self) -> bool {
        self.execution
            .results
            .iter()
            .all(|info| info.state == TaskState::Succeeded)
    }

    #[getter]
    fn stats(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        let d = PyDict::new(py);
        let s = &self.execution.stats;
        d.set_item("work_ms", s.work_ms)?;
        d.set_item("critical_path_ms", s.critical_path_ms)?;
        d.set_item("critical_path_tasks", s.critical_path_tasks.clone())?;
        d.set_item("theoretical_speedup", s.theoretical_speedup)?;
        d.set_item("planned_work", s.planned_work)?;
        d.set_item("planned_critical_path", s.planned_critical_path)?;
        d.set_item(
            "planned_critical_path_tasks",
            s.planned_critical_path_tasks.clone(),
        )?;
        d.set_item("planned_theoretical_speedup", s.planned_theoretical_speedup)?;
        Ok(d.unbind())
    }
}

#[pyclass(name = "TaskResult")]
struct ProcInfoWrapper {
    task_id: String,
    state: TaskState,
    reason: Option<String>,
    duration_ms: u64,
    started_offset_ms: u64,
    ended_offset_ms: u64,
    cmd: String,
    status: Option<i32>,
    err: Option<String>,
    out: Option<String>,
    never_run: bool,
    succeeded: bool,
}

impl From<&ProcInfo> for ProcInfoWrapper {
    fn from(info: &ProcInfo) -> Self {
        Self {
            task_id: info.task_id.clone(),
            state: info.state,
            reason: info.reason.clone(),
            duration_ms: info.duration_ms,
            started_offset_ms: info.started_offset_ms,
            ended_offset_ms: info.ended_offset_ms,
            cmd: info.cmd.clone(),
            status: info.status.code(),
            err: info.err.clone(),
            out: info
                .out
                .as_ref()
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned()),
            never_run: info.never_run,
            succeeded: info.state == TaskState::Succeeded,
        }
    }
}

#[pymethods]
impl ProcInfoWrapper {
    #[getter]
    fn task_id(&self) -> &str {
        &self.task_id
    }

    #[getter]
    fn state(&self) -> &'static str {
        match self.state {
            TaskState::Succeeded => "succeeded",
            TaskState::Failed => "failed",
            TaskState::TimedOut => "timed_out",
            TaskState::Skipped => "skipped",
            TaskState::Cancelled => "cancelled",
        }
    }

    #[getter]
    fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    #[getter]
    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    #[getter]
    fn started_offset_ms(&self) -> u64 {
        self.started_offset_ms
    }

    #[getter]
    fn ended_offset_ms(&self) -> u64 {
        self.ended_offset_ms
    }

    #[getter]
    fn cmd(&self) -> &str {
        &self.cmd
    }

    #[getter]
    fn status(&self) -> Option<i32> {
        self.status
    }

    #[getter]
    fn err(&self) -> Option<&str> {
        self.err.as_deref()
    }

    #[getter]
    fn out(&self) -> Option<&str> {
        self.out.as_deref()
    }

    #[getter]
    fn never_run(&self) -> bool {
        self.never_run
    }

    #[getter]
    fn succeeded(&self) -> bool {
        self.succeeded
    }
}

/// Configure the Rust logging sink used by the engine.
#[pyfunction]
#[pyo3(signature = (json=false, level="info", file=None))]
fn configure_logging(json: bool, level: &str, file: Option<&str>) {
    crate::logs::configure(json, level, file);
}

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let interrupt = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&interrupt);
    ctrlc::set_handler(move || signal_flag.store(true, std::sync::atomic::Ordering::SeqCst))
        .map_err(|error| {
            PyRuntimeError::new_err(format!("cannot install interrupt handler: {error}"))
        })?;
    let _ = PY_INTERRUPT.set(interrupt);
    m.add_function(wrap_pyfunction!(configure_logging, m)?)?;
    m.add_class::<EngineWrapper>()?;
    m.add_class::<ExecutionWrapper>()?;
    m.add_class::<ProcInfoWrapper>()?;
    Ok(())
}
