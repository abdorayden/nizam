//! Task graph validation helpers based on Kahn's scheduling algorithm.

use super::json::Tasks;

/// returns the first dependency (sorted) that does not point to an existing task
pub fn find_missing_dep(tasks: &Tasks) -> Option<(String, String)> {
    let mut missing: Vec<(String, String)> = Vec::new();

    for (id, task) in tasks {
        for dep in &task.deps {
            if !tasks.contains_key(dep) {
                missing.push((id.clone(), dep.clone()));
            }
        }
    }

    missing.sort();
    missing.into_iter().next()
}
