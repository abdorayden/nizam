use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use nizam::engine::{Engine, ExecutionMode, ExecutionOptions};
use nizam::logs::{log_error, log_note, log_report, log_warning};
use nizam::process::TaskState;

fn json_files(dir: &Path) -> Vec<PathBuf> {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn collect_paths(args: &[String]) -> Vec<PathBuf> {
    let targets: Vec<PathBuf> = if args.is_empty() {
        vec![PathBuf::from("templates")]
    } else {
        args.iter().map(PathBuf::from).collect()
    };

    let mut paths: Vec<PathBuf> = Vec::new();

    for target in targets {
        if target.is_dir() {
            paths.extend(json_files(&target));
        } else {
            paths.push(target);
        }
    }

    paths.sort();
    paths.dedup();
    paths
}

fn main() {
    let interrupt = Arc::new(AtomicBool::new(false));
    let interrupt_handler_flag = Arc::clone(&interrupt);
    let interrupt_count = Arc::new(AtomicUsize::new(0));
    let interrupt_handler_count = Arc::clone(&interrupt_count);
    if let Err(error) = ctrlc::set_handler(move || {
        if interrupt_handler_count.fetch_add(1, Ordering::SeqCst) > 0 {
            std::process::exit(130);
        }
        interrupt_handler_flag.store(true, Ordering::SeqCst);
    }) {
        eprintln!("could not install Ctrl+C handler: {error}");
        std::process::exit(1);
    }

    let args: Vec<String> = env::args().skip(1).collect();
    let mut sequential = false;
    let mut workers = None;
    let mut paths_args = Vec::new();
    let mut report_json: Option<PathBuf> = None;
    let mut report_csv: Option<PathBuf> = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--sequential" {
            sequential = true;
        } else if arg == "--workers" {
            let Some(value) = args.next() else {
                eprintln!("--workers requires a positive integer");
                std::process::exit(2);
            };
            match value.parse::<usize>() {
                Ok(count) => workers = Some(count),
                Err(_) => {
                    eprintln!("invalid worker count `{value}`");
                    std::process::exit(2);
                }
            }
        } else if let Some(value) = arg.strip_prefix("--workers=") {
            match value.parse::<usize>() {
                Ok(count) => workers = Some(count),
                Err(_) => {
                    eprintln!("invalid worker count `{value}`");
                    std::process::exit(2);
                }
            }
        } else if arg == "--report-json" || arg == "--report-csv" {
            let Some(value) = args.next() else { eprintln!("{arg} requires an output path"); std::process::exit(2); };
            if arg == "--report-json" { report_json = Some(value.into()); } else { report_csv = Some(value.into()); }
        } else {
            paths_args.push(arg);
        }
    }
    let paths = collect_paths(&paths_args);

    if paths.is_empty() {
        eprintln!("no json templates found (looked in `templates/`)");
        std::process::exit(1);
    }

    let mut failed = 0usize;
    let mut succeeded = 0usize;
    let mut interrupted = false;

    for path in &paths {
        println!("\n== {} ==", path.display());

        let engine = Engine::new(path.to_str().expect("template path must be valid utf-8"));
        let start = Instant::now();

        match engine.execute_with_options(
            ExecutionOptions {
                interrupt: Arc::clone(&interrupt),
                mode: if sequential {
                    ExecutionMode::Sequential
                } else {
                    ExecutionMode::Parallel
                },
                workers,
            },
            log_error,
            log_warning,
            log_note,
        ) {
            Some(report) => {
                log_report(&report, start.elapsed());
                if let Some(path) = &report_json {
                    if let Err(error) = fs::write(path, serde_json::to_vec_pretty(&report.stats).unwrap_or_default()) { eprintln!("could not write report {}: {error}", path.display()); }
                }
                if let Some(path) = &report_csv {
                    let s = &report.stats;
                    let content = format!("work_ms,critical_path_ms,critical_path_tasks,theoretical_speedup,planned_work,planned_critical_path,planned_critical_path_tasks,planned_theoretical_speedup\n{},{},{},{},{},{},{},{}\n",s.work_ms,s.critical_path_ms,s.critical_path_tasks.join(";"),s.theoretical_speedup,s.planned_work,s.planned_critical_path,s.planned_critical_path_tasks.join(";"),s.planned_theoretical_speedup);
                    if let Err(error) = fs::write(path, content) { eprintln!("could not write report {}: {error}", path.display()); }
                }
                // just for test all report will be executed in execute method

                if report.interrupted {
                    interrupted = true;
                    break;
                }

                if report
                    .results
                    .iter()
                    .any(|info| info.never_run || info.state != TaskState::Succeeded)
                {
                    failed += 1;
                } else {
                    succeeded += 1;
                }
            }
            None => {
                println!("  template could not be executed");
                failed += 1;
            }
        }
    }

    println!(
        "\n{}/{} template(s) completed successfully",
        succeeded,
        paths.len()
    );

    if interrupted {
        std::process::exit(130);
    }

    if failed > 0 {
        std::process::exit(1);
    }
}
