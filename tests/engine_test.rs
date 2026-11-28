/// tests for the engine orchestration (json -> kahn -> process)
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nizam::engine::{Engine, ExecutionMode, ExecutionOptions};
use nizam::process::TaskState;

// helpers

fn tmp_dir(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("pyrust_engine_{}_{}", name, std::process::id()));
    fs::create_dir_all(&p).unwrap();
    p
}

fn write_template(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path
}

fn json_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}

fn noop_error(_: String) {}
fn noop_warning(_: String) {}
fn noop_note(_: String) {}

#[cfg(target_os = "linux")]
fn mkdir_cmd(path: &Path) -> String {
    format!("mkdir -p {}", json_path(path))
}

#[cfg(target_os = "windows")]
fn mkdir_cmd(path: &Path) -> String {
    format!("cmd /C mkdir {}", json_path(path))
}

#[cfg(target_os = "linux")]
fn touch_cmd(path: &Path) -> String {
    format!("touch {}", json_path(path))
}

#[cfg(target_os = "windows")]
fn touch_cmd(path: &Path) -> String {
    format!("cmd /C copy /Y NUL {}", json_path(path))
}

#[cfg(target_os = "linux")]
fn fail_cmd() -> String {
    "false".to_string()
}

#[cfg(target_os = "windows")]
fn fail_cmd() -> String {
    "cmd /C exit 1".to_string()
}

#[cfg(target_os = "linux")]
fn timeout_script(dir: &Path) -> PathBuf {
    let path = dir.join("timeout.sh");
    fs::write(
        &path,
        "#!/bin/sh\nprintf 'captured stdout\\n'\nprintf 'captured stderr\\n' >&2\nexec sleep 5\n",
    )
    .unwrap();
    path
}

// execution

#[test]
fn runs_dependency_levels_in_order() {
    let dir = tmp_dir("deps");
    let out = dir.join("out");
    let done = out.join("done");

    let body = format!(
        r#"{{
            "tasks": {{
                "create": {{ "cmd": "{}" }},
                "use": {{ "cmd": "{}", "deps": ["create"] }}
            }}
        }}"#,
        mkdir_cmd(&out),
        touch_cmd(&done),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results.len(), 2);
    assert!(report.results.iter().all(|info| info.is_ok()));
    assert!(done.exists());
    assert!(!report.schedule.has_cycle);
    assert_eq!(report.schedule.levels.len(), 2);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn substitutes_bindings_before_running() {
    let dir = tmp_dir("bindings");
    let body = r#"{
        "bind": { "word": "hello" },
        "tasks": { "1": { "cmd": "echo ^word^" } }
    }"#;
    let path = write_template(&dir, "template.json", body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.model.tasks["1"].cmd.as_str(), Some("echo hello"));
    assert_eq!(report.results.len(), 1);
    assert!(report.results[0].is_ok());

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_template_runs_nothing() {
    let dir = tmp_dir("empty");
    let path = write_template(&dir, "template.json", r#"{ "tasks": {} }"#);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert!(report.results.is_empty());
    assert!(report.schedule.levels.is_empty());
    assert!(!report.schedule.has_cycle);

    fs::remove_dir_all(&dir).ok();
}

// failures

#[test]
fn records_failed_tasks() {
    let dir = tmp_dir("failure");
    let body = format!(
        r#"{{ "tasks": {{ "bad": {{ "cmd": "{}" }} }} }}"#,
        fail_cmd()
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results.len(), 1);
    assert!(!report.results[0].is_ok());

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn per_task_timeout_kills_process_captures_output_and_skips_dependents() {
    let dir = tmp_dir("per_task_timeout");
    let script = timeout_script(&dir);
    let body = format!(
        r#"{{
            "tasks": {{
                "slow": {{ "cmd": "sh {}", "timeout": 0.2 }},
                "after": {{ "cmd": "echo should not run", "deps": ["slow"] }}
            }}
        }}"#,
        json_path(&script),
    );
    let path = write_template(&dir, "template.json", &body);
    let started = Instant::now();

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    let slow = report
        .results
        .iter()
        .find(|info| info.task_id == "slow")
        .unwrap();
    let after = report
        .results
        .iter()
        .find(|info| info.task_id == "after")
        .unwrap();
    assert!(started.elapsed().as_secs_f64() < 2.0);
    assert_eq!(slow.state, TaskState::TimedOut);
    assert!(!slow.never_run);
    assert!(
        slow.out
            .as_ref()
            .unwrap()
            .stdout
            .starts_with(b"captured stdout")
    );
    assert!(slow.err.as_deref().unwrap().contains("captured stderr"));
    assert_eq!(after.state, TaskState::Skipped);

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn global_timeout_applies_when_task_timeout_is_absent() {
    let dir = tmp_dir("global_timeout");
    let script = timeout_script(&dir);
    let body = format!(
        r#"{{
            "timeout": 0.2,
            "tasks": {{
                "slow": {{ "cmd": "sh {}" }}
            }}
        }}"#,
        json_path(&script),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results[0].state, TaskState::TimedOut);

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn programmatic_interrupt_stops_child_and_returns_cancelled_pending_tasks() {
    let dir = tmp_dir("interrupt");
    let script = dir.join("interrupt.sh");
    let started_file = dir.join("started");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\n: > {}\nexec sleep 5\n",
            json_path(&started_file)
        ),
    )
    .unwrap();
    let body = format!(
        r#"{{
            "limite_tasks": 1,
            "tasks": {{
                "slow": {{ "cmd": "sh {}" }},
                "after": {{ "cmd": "echo should not run", "deps": ["slow"] }}
            }}
        }}"#,
        json_path(&script),
    );
    let path = write_template(&dir, "template.json", &body);
    let interrupt = Arc::new(AtomicBool::new(false));
    let engine_interrupt = Arc::clone(&interrupt);
    let template_path = path.to_string_lossy().into_owned();
    let runner = thread::spawn(move || {
        Engine::new(&template_path).execute_with_options(
            ExecutionOptions {
                interrupt: engine_interrupt,
                mode: ExecutionMode::Parallel,
                workers: None,
            },
            noop_error,
            noop_warning,
            noop_note,
        )
    });

    let startup_deadline = Instant::now() + Duration::from_secs(2);
    while !started_file.exists() && Instant::now() < startup_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(started_file.exists(), "the child process should start");

    let interrupt_started = Instant::now();
    interrupt.store(true, Ordering::SeqCst);
    let report = runner
        .join()
        .expect("engine thread should join")
        .expect("engine should return a partial report");

    assert!(interrupt_started.elapsed() < Duration::from_secs(2));
    assert!(report.interrupted);
    let slow = report
        .results
        .iter()
        .find(|info| info.task_id == "slow")
        .unwrap();
    let after = report
        .results
        .iter()
        .find(|info| info.task_id == "after")
        .unwrap();
    assert_eq!(slow.state, TaskState::Cancelled);
    assert!(!slow.never_run);
    assert_eq!(after.state, TaskState::Cancelled);
    assert!(after.never_run);

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
fn execute_sequential(path: &Path) -> nizam::engine::Execution {
    Engine::new(path.to_str().unwrap())
        .execute_with(
            ExecutionOptions {
                interrupt: Arc::new(AtomicBool::new(false)),
                mode: ExecutionMode::Sequential,
                workers: None,
            },
            noop_error,
            noop_warning,
            noop_note,
        )
        .expect("sequential engine should run")
}

#[cfg(target_os = "linux")]
#[test]
fn sequential_tasks_do_not_overlap() {
    let dir = tmp_dir("sequential_no_overlap");
    let path = write_template(
        &dir,
        "template.json",
        r#"{
            "limite_tasks": 3,
            "tasks": {
                "a": { "cmd": "sleep 0.12" },
                "b": { "cmd": "sleep 0.12" },
                "c": { "cmd": "sleep 0.12" }
            }
        }"#,
    );
    let report = execute_sequential(&path);

    for pair in report.results.windows(2) {
        let previous_end = pair[0].started_offset_ms + pair[0].duration_ms;
        assert!(pair[1].started_offset_ms + 10 >= previous_end);
    }

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn sequential_task_start_order_matches_kahn_order() {
    let dir = tmp_dir("sequential_order");
    let path = write_template(
        &dir,
        "template.json",
        r#"{
            "tasks": {
                "a_root": { "cmd": "sleep 0.05" },
                "b_root": { "cmd": "sleep 0.05" },
                "c_after_a": { "cmd": "sleep 0.05", "deps": ["a_root"] }
            }
        }"#,
    );
    let report = execute_sequential(&path);
    let mut started_order: Vec<&str> = report
        .results
        .iter()
        .map(|info| (info.started_offset_ms, info.task_id.as_str()))
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(_, task_id)| task_id)
        .collect();
    started_order.sort_by_key(|task_id| {
        report
            .results
            .iter()
            .find(|info| info.task_id == **task_id)
            .unwrap()
            .started_offset_ms
    });
    let expected: Vec<&str> = report.schedule.order.iter().map(String::as_str).collect();
    assert_eq!(started_order, expected);

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn sequential_elapsed_time_is_close_to_sum_of_task_durations() {
    let dir = tmp_dir("sequential_elapsed");
    let path = write_template(
        &dir,
        "template.json",
        r#"{
            "tasks": {
                "a": { "cmd": "sleep 0.08" },
                "b": { "cmd": "sleep 0.08" },
                "c": { "cmd": "sleep 0.08" }
            }
        }"#,
    );
    let started = Instant::now();
    let report = execute_sequential(&path);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let duration_sum_ms: u64 = report.results.iter().map(|info| info.duration_ms).sum();
    assert!(elapsed_ms.abs_diff(duration_sum_ms) < 100);

    fs::remove_dir_all(&dir).ok();
}

#[cfg(target_os = "linux")]
#[test]
fn worker_limit_is_respected_with_cli_override() {
    let dir = tmp_dir("worker_limit");
    let path = write_template(
        &dir,
        "template.json",
        r#"{
            "limite_tasks": 4,
            "tasks": {
                "a": { "cmd": "sleep 0.2" },
                "b": { "cmd": "sleep 0.2" },
                "c": { "cmd": "sleep 0.2" },
                "d": { "cmd": "sleep 0.2" }
            }
        }"#,
    );
    let options = ExecutionOptions {
        workers: Some(2),
        ..Default::default()
    };
    let report = Engine::new(path.to_str().unwrap())
        .execute_with(options, noop_error, noop_warning, noop_note)
        .expect("engine should run");

    let mut events: Vec<(u64, i8)> = report
        .results
        .iter()
        .flat_map(|info| {
            [
                (info.started_offset_ms, 1),
                (info.started_offset_ms + info.duration_ms, -1),
            ]
        })
        .collect();
    events.sort_by_key(|(time, delta)| (*time, *delta));
    let mut running = 0i32;
    let mut maximum_running = 0i32;
    for (_, delta) in events {
        running += i32::from(delta);
        maximum_running = maximum_running.max(running);
    }

    assert_eq!(report.results.len(), 4);
    assert!(report.results.iter().all(|info| info.is_ok()));
    assert_eq!(maximum_running, 2);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn skips_direct_child_after_dependency_failure() {
    let dir = tmp_dir("skip_direct_child");
    let child_done = dir.join("child_done");
    let body = format!(
        r#"{{
            "tasks": {{
                "bad": {{ "cmd": "{}" }},
                "child": {{ "cmd": "{}", "deps": ["bad"] }}
            }}
        }}"#,
        fail_cmd(),
        touch_cmd(&child_done),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");
    let child = report
        .results
        .iter()
        .find(|info| info.task_id == "child")
        .unwrap();

    assert_eq!(child.state, TaskState::Skipped);
    assert!(child.never_run);
    assert!(child.reason.as_deref().unwrap().contains("bad"));
    assert!(!child_done.exists());

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn skips_grandchild_after_dependency_failure() {
    let dir = tmp_dir("skip_grandchild");
    let body = format!(
        r#"{{
            "tasks": {{
                "bad": {{ "cmd": "{}" }},
                "child": {{ "cmd": "echo child", "deps": ["bad"] }},
                "grandchild": {{ "cmd": "echo grandchild", "deps": ["child"] }}
            }}
        }}"#,
        fail_cmd(),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");
    let child = report
        .results
        .iter()
        .find(|info| info.task_id == "child")
        .unwrap();
    let grandchild = report
        .results
        .iter()
        .find(|info| info.task_id == "grandchild")
        .unwrap();

    assert_eq!(child.state, TaskState::Skipped);
    assert_eq!(grandchild.state, TaskState::Skipped);
    assert!(child.never_run && grandchild.never_run);
    assert!(grandchild.reason.as_deref().unwrap().contains("bad"));

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn failure_does_not_skip_independent_branch() {
    let dir = tmp_dir("skip_independent");
    let independent_done = dir.join("independent_done");
    let body = format!(
        r#"{{
            "tasks": {{
                "bad": {{ "cmd": "{}" }},
                "child": {{ "cmd": "echo child", "deps": ["bad"] }},
                "independent": {{ "cmd": "{}" }}
            }}
        }}"#,
        fail_cmd(),
        touch_cmd(&independent_done),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");
    let child = report
        .results
        .iter()
        .find(|info| info.task_id == "child")
        .unwrap();
    let independent = report
        .results
        .iter()
        .find(|info| info.task_id == "independent")
        .unwrap();

    assert_eq!(child.state, TaskState::Skipped);
    assert!(independent.is_ok());
    assert!(independent_done.exists());

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn exit_on_first_error_stops_later_levels() {
    let dir = tmp_dir("exit_on_error");
    let done = dir.join("should_not_exist");

    let body = format!(
        r#"{{
            "exit_on_first_error": true,
            "tasks": {{
                "bad": {{ "cmd": "{}" }},
                "after": {{ "cmd": "{}", "deps": ["bad"] }}
            }}
        }}"#,
        fail_cmd(),
        touch_cmd(&done),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results.len(), 2);
    assert!(
        !report
            .results
            .iter()
            .find(|info| info.task_id == "bad")
            .unwrap()
            .is_ok()
    );
    let after = report
        .results
        .iter()
        .find(|info| info.task_id == "after")
        .unwrap();
    assert_eq!(after.state, TaskState::Skipped);
    assert!(after.never_run);
    assert!(!done.exists());

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn continues_after_failure_when_cancellation_is_disabled() {
    let dir = tmp_dir("continue_on_error");
    let done = dir.join("done");

    let body = format!(
        r#"{{
            "exit_on_first_error": false,
            "cancel_dependents_on_failure": false,
            "tasks": {{
                "bad": {{ "cmd": "{}" }},
                "after": {{ "cmd": "{}", "deps": ["bad"] }}
            }}
        }}"#,
        fail_cmd(),
        touch_cmd(&done),
    );
    let path = write_template(&dir, "template.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results.len(), 2);
    assert!(!report.results[0].is_ok());
    assert!(report.results[1].is_ok());
    assert!(done.exists());

    fs::remove_dir_all(&dir).ok();
}

// validation errors

static CYCLE_ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn cycle_error(msg: String) {
    CYCLE_ERRORS.lock().unwrap().push(msg);
}

#[test]
fn detects_cycle_before_running() {
    CYCLE_ERRORS.lock().unwrap().clear();

    let dir = tmp_dir("cycle");
    let body = r#"{
        "tasks": {
            "a": { "cmd": "echo a", "deps": ["b"] },
            "b": { "cmd": "echo b", "deps": ["a"] }
        }
    }"#;
    let path = write_template(&dir, "template.json", body);

    let report = Engine::new(path.to_str().unwrap()).execute(cycle_error, noop_warning, noop_note);

    assert!(report.is_none());

    let errors = CYCLE_ERRORS.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("cycle"));
    assert!(errors[0].contains("a"));
    assert!(errors[0].contains("b"));

    drop(errors);
    fs::remove_dir_all(&dir).ok();
}

static MISSING_ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn missing_error(msg: String) {
    MISSING_ERRORS.lock().unwrap().push(msg);
}

#[test]
fn reports_unknown_dependency() {
    MISSING_ERRORS.lock().unwrap().clear();

    let dir = tmp_dir("missing_dep");
    let body = r#"{
        "tasks": {
            "a": { "cmd": "echo a", "deps": ["does_not_exist"] }
        }
    }"#;
    let path = write_template(&dir, "template.json", body);

    let report =
        Engine::new(path.to_str().unwrap()).execute(missing_error, noop_warning, noop_note);

    assert!(report.is_none());

    let errors = MISSING_ERRORS.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("does_not_exist"));
    assert!(errors[0].contains("a"));

    drop(errors);
    fs::remove_dir_all(&dir).ok();
}

// callbacks / Spec::run

static INVALID_ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static INVALID_QUITS: AtomicUsize = AtomicUsize::new(0);

fn invalid_error(msg: String) {
    INVALID_ERRORS.lock().unwrap().push(msg);
}

fn invalid_quit() {
    INVALID_QUITS.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn invalid_template_reports_and_quits() {
    INVALID_ERRORS.lock().unwrap().clear();
    INVALID_QUITS.store(0, Ordering::SeqCst);

    let dir = tmp_dir("invalid");
    let path = dir.join("does_not_exist.json");
    let engine = Engine::new(path.to_str().unwrap());

    engine.run(invalid_error, noop_warning, noop_note, invalid_quit);

    assert_eq!(INVALID_QUITS.load(Ordering::SeqCst), 1);
    assert_eq!(INVALID_ERRORS.lock().unwrap().len(), 1);

    fs::remove_dir_all(&dir).ok();
}

static SUCCESS_QUITS: AtomicUsize = AtomicUsize::new(0);

fn success_quit() {
    SUCCESS_QUITS.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn successful_run_does_not_quit() {
    SUCCESS_QUITS.store(0, Ordering::SeqCst);

    let dir = tmp_dir("success_quit");
    let path = write_template(
        &dir,
        "template.json",
        r#"{ "tasks": { "1": { "cmd": "echo ok" } } }"#,
    );
    let engine = Engine::new(path.to_str().unwrap());

    engine.run(noop_error, noop_warning, noop_note, success_quit);

    assert_eq!(SUCCESS_QUITS.load(Ordering::SeqCst), 0);

    fs::remove_dir_all(&dir).ok();
}

static LIMIT_WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn limit_warning(msg: String) {
    LIMIT_WARNINGS.lock().unwrap().push(msg);
}

#[test]
fn invalid_task_limit_warns_and_still_runs() {
    LIMIT_WARNINGS.lock().unwrap().clear();

    let dir = tmp_dir("limit");
    let path = write_template(
        &dir,
        "template.json",
        r#"{
            "limite_tasks": 0,
            "tasks": { "1": { "cmd": "echo ok" } }
        }"#,
    );

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, limit_warning, noop_note)
        .expect("engine should still run");

    assert_eq!(report.results.len(), 1);
    assert!(report.results[0].is_ok());

    let warnings = LIMIT_WARNINGS.lock().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("limite_tasks"));

    drop(warnings);
    fs::remove_dir_all(&dir).ok();
}

// uses

#[test]
fn runs_tasks_inherited_through_uses() {
    let dir = tmp_dir("uses");
    let base_done = dir.join("base.done");
    let main_done = dir.join("main.done");

    write_template(
        &dir,
        "base.json",
        &format!(
            r#"{{ "tasks": {{ "base": {{ "cmd": "{}" }} }} }}"#,
            touch_cmd(&base_done)
        ),
    );

    let body = format!(
        r#"{{
            "uses": ["base.json"],
            "tasks": {{
                "main": {{ "cmd": "{}", "deps": ["base"] }}
            }}
        }}"#,
        touch_cmd(&main_done)
    );
    let path = write_template(&dir, "main.json", &body);

    let report = Engine::new(path.to_str().unwrap())
        .execute(noop_error, noop_warning, noop_note)
        .expect("engine should run");

    assert_eq!(report.results.len(), 2);
    assert!(report.results.iter().all(|info| info.is_ok()));
    assert!(base_done.exists());
    assert!(main_done.exists());

    fs::remove_dir_all(&dir).ok();
}
