use nizam::engine::{Engine, Execution};
use nizam::process::TaskState;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn noop(_: String) {}

fn temp_dir(label: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("nizam_resources_{}_{}", std::process::id(), label));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_template(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("template.json");
    fs::write(&path, body).unwrap();
    path
}

#[cfg(target_os = "linux")]
fn execute_resource_template(label: &str, body: &str) -> (Execution, Duration) {
    let dir = temp_dir(label);
    let path = write_template(&dir, body);
    let start = Instant::now();
    let execution = Engine::new(path.to_str().unwrap())
        .execute(noop, noop, noop)
        .expect("resource template should be schedulable");
    (execution, start.elapsed())
}

#[cfg(target_os = "linux")]
fn assert_tasks_do_not_overlap(execution: &Execution) {
    let mut intervals: Vec<(u64, u64)> = execution
        .results
        .iter()
        .filter(|task| task.state == TaskState::Succeeded)
        .map(|task| {
            (
                task.started_offset_ms,
                task.started_offset_ms + task.duration_ms,
            )
        })
        .collect();
    intervals.sort_unstable();
    for pair in intervals.windows(2) {
        assert!(
            pair[0].1 <= pair[1].0 + 20,
            "resource users overlapped: {pair:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn license_limit_serializes_tasks_and_releases_on_completion() {
    let (report, elapsed) = execute_resource_template(
        "licenses",
        r#"{
            "limite_tasks": 3,
            "resource_limits": {"licenses": 1},
            "tasks": {
                "a": {"cmd": "sleep 0.2", "resources": {"licenses": 1}},
                "b": {"cmd": "sleep 0.2", "resources": {"licenses": 1}},
                "c": {"cmd": "sleep 0.2", "resources": {"licenses": 1}}
            }
        }"#,
    );
    assert!(report.results.iter().all(|task| task.is_ok()));
    assert_tasks_do_not_overlap(&report);
    assert!(elapsed >= Duration::from_millis(500));
}

#[cfg(target_os = "linux")]
#[test]
fn memory_limit_serializes_tasks() {
    let (report, _) = execute_resource_template(
        "memory",
        r#"{
            "resource_limits": {"memory_mb": 512},
            "tasks": {
                "a": {"cmd": "sleep 0.15", "resources": {"memory_mb": 512}},
                "b": {"cmd": "sleep 0.15", "resources": {"memory_mb": 512}}
            }
        }"#,
    );
    assert!(report.results.iter().all(|task| task.is_ok()));
    assert_tasks_do_not_overlap(&report);
}

#[cfg(target_os = "linux")]
#[test]
fn per_kind_limit_serializes_same_kind_but_allows_other_kinds() {
    let (report, _) = execute_resource_template(
        "kinds",
        r#"{
            "resource_limits": {"kinds": {"compile": 1}},
            "tasks": {
                "compile_a": {"cmd": "sleep 0.2", "resources": {"kind": "compile"}},
                "compile_b": {"cmd": "sleep 0.2", "resources": {"kind": "compile"}},
                "link": {"cmd": "sleep 0.2", "resources": {"kind": "link"}}
            }
        }"#,
    );
    assert!(report.results.iter().all(|task| task.is_ok()));
    let compile: Vec<_> = report
        .results
        .iter()
        .filter(|task| task.task_id.starts_with("compile"))
        .collect();
    assert!(
        compile[0].started_offset_ms + compile[0].duration_ms <= compile[1].started_offset_ms + 20
            || compile[1].started_offset_ms + compile[1].duration_ms
                <= compile[0].started_offset_ms + 20
    );
    let link = report
        .results
        .iter()
        .find(|task| task.task_id == "link")
        .unwrap();
    assert!(
        compile.iter().any(|task| {
            task.started_offset_ms < link.started_offset_ms + link.duration_ms
                && link.started_offset_ms < task.started_offset_ms + task.duration_ms
        }),
        "unlimited `link` kind should run beside a compile task"
    );
}

#[test]
fn task_request_above_global_limit_is_rejected_before_execution() {
    let dir = temp_dir("validation");
    let path = write_template(
        &dir,
        r#"{"resource_limits":{"licenses":1},"tasks":{"too_many":{"cmd":"true","resources":{"licenses":2}}}}"#,
    );
    assert!(Engine::new(path.to_str().unwrap()).check(noop).is_none());
}

#[test]
fn memory_and_zero_kind_limits_reject_oversized_requests() {
    let dir = temp_dir("validation_dimensions");
    let memory = write_template(
        &dir,
        r#"{"resource_limits":{"memory_mb":128},"tasks":{"large":{"cmd":"true","resources":{"memory_mb":129}}}}"#,
    );
    assert!(Engine::new(memory.to_str().unwrap()).check(noop).is_none());

    let kind = write_template(
        &dir,
        r#"{"resource_limits":{"kinds":{"compile":0}},"tasks":{"compile":{"cmd":"true","resources":{"kind":"compile"}}}}"#,
    );
    assert!(Engine::new(kind.to_str().unwrap()).check(noop).is_none());
}

#[test]
fn resource_demo_template_validates() {
    assert!(
        Engine::new("templates/resources.json")
            .check(noop)
            .is_some()
    );
}
