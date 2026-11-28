use nizam::json::{Cmd, TaskOptions, Tasks};
use nizam::metrics::calculate;
use nizam::process::ProcInfo;

fn task(deps: &[&str], weight: f64) -> TaskOptions {
    TaskOptions {
        cmd: Cmd::SimplCmd("true".into()),
        deps: deps.iter().map(|s| s.to_string()).collect(),
        timeout: None,
        weight: Some(weight),
        resources: None,
    }
}
fn result(id: &str, duration: u64) -> ProcInfo {
    ProcInfo {
        task_id: id.into(),
        duration_ms: duration,
        ..Default::default()
    }
}

#[test]
fn chain_critical_path_is_all_tasks() {
    let tasks: Tasks = [("a".into(), task(&[], 2.)), ("b".into(), task(&["a"], 3.))].into();
    let stats = calculate(
        &tasks,
        &["a".into(), "b".into()],
        &[result("a", 20), result("b", 30)],
    );
    assert_eq!(stats.work_ms, 50);
    assert_eq!(stats.critical_path_ms, 50);
    assert_eq!(stats.critical_path_tasks, vec!["a", "b"]);
}

#[test]
fn diamond_chooses_longer_branch() {
    let tasks: Tasks = [
        ("a".into(), task(&[], 1.)),
        ("b".into(), task(&["a"], 1.)),
        ("c".into(), task(&["a"], 1.)),
        ("d".into(), task(&["b", "c"], 1.)),
    ]
    .into();
    let order: Vec<String> = ["a", "b", "c", "d"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let stats = calculate(
        &tasks,
        &order,
        &[
            result("a", 2),
            result("b", 8),
            result("c", 3),
            result("d", 4),
        ],
    );
    assert_eq!(stats.critical_path_ms, 14);
    assert_eq!(stats.critical_path_tasks, vec!["a", "b", "d"]);
}

#[test]
fn parallel_critical_path_is_longest_task() {
    let tasks: Tasks = [("a".into(), task(&[], 1.)), ("b".into(), task(&[], 2.))].into();
    let stats = calculate(
        &tasks,
        &["a".into(), "b".into()],
        &[result("a", 5), result("b", 9)],
    );
    assert_eq!(stats.work_ms, 14);
    assert_eq!(stats.critical_path_ms, 9);
    assert_eq!(stats.critical_path_tasks, vec!["b"]);
}

#[test]
fn empty_graph_has_zero_metrics() {
    let stats = calculate(&Tasks::new(), &[], &[]);
    assert_eq!(stats.work_ms, 0);
    assert_eq!(stats.critical_path_ms, 0);
    assert_eq!(stats.theoretical_speedup, 0.0);
}
