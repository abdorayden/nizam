use crate::json::Tasks;
use crate::process::ProcInfo;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ScheduleStats {
    pub work_ms: u64,
    pub critical_path_ms: u64,
    pub critical_path_tasks: Vec<String>,
    pub theoretical_speedup: f64,
    pub planned_work: f64,
    pub planned_critical_path: f64,
    pub planned_critical_path_tasks: Vec<String>,
    pub planned_theoretical_speedup: f64,
}

fn longest_path<F>(tasks: &Tasks, order: &[String], mut weight: F) -> (f64, Vec<String>)
where
    F: FnMut(&str) -> f64,
{
    let mut totals: HashMap<&str, f64> = HashMap::new();
    let mut previous: HashMap<&str, Option<&str>> = HashMap::new();
    for id in order {
        let task = &tasks[id];
        let (prior, parent) = task
            .deps
            .iter()
            .filter_map(|dep| totals.get(dep.as_str()).map(|v| (*v, dep.as_str())))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((0.0, ""));
        totals.insert(id, prior + weight(id));
        previous.insert(
            id,
            if parent.is_empty() {
                None
            } else {
                Some(parent)
            },
        );
    }
    let Some((end, value)) = totals.iter().max_by(|a, b| a.1.total_cmp(b.1)) else {
        return (0.0, Vec::new());
    };
    let mut path = Vec::new();
    let mut current = Some(*end);
    while let Some(id) = current {
        path.push(id.to_string());
        current = previous[id];
    }
    path.reverse();
    (*value, path)
}

pub fn calculate(tasks: &Tasks, order: &[String], results: &[ProcInfo]) -> ScheduleStats {
    let durations: HashMap<&str, u64> = results
        .iter()
        .map(|r| (r.task_id.as_str(), r.duration_ms))
        .collect();
    let work_ms = results.iter().map(|r| r.duration_ms).sum();
    let (critical, path) = longest_path(tasks, order, |id| *durations.get(id).unwrap_or(&0) as f64);
    let (planned, planned_path) = longest_path(tasks, order, |id| tasks[id].weight.unwrap_or(0.0));
    let critical_path_ms = critical as u64;
    let planned_work: f64 = tasks.values().map(|t| t.weight.unwrap_or(0.0)).sum();
    ScheduleStats {
        work_ms,
        critical_path_ms,
        critical_path_tasks: path,
        theoretical_speedup: if critical_path_ms == 0 {
            0.0
        } else {
            work_ms as f64 / critical_path_ms as f64
        },
        planned_work,
        planned_critical_path: planned,
        planned_critical_path_tasks: planned_path,
        planned_theoretical_speedup: if planned == 0.0 {
            0.0
        } else {
            planned_work / planned
        },
    }
}
