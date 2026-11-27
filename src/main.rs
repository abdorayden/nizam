use clap::Parser;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use nizam::engine::{Engine, ExecutionMode, ExecutionOptions};
use nizam::logs::{log_error, log_note, log_report, log_warning};
use nizam::process::TaskState;

#[derive(Parser, Debug)]
#[command(version, about = "DAG based task runner")]
struct Args {
    #[arg(value_name="TEMPLATE", num_args=0..)]
    paths: Vec<PathBuf>,
    #[arg(long)]
    sequential: bool,
    #[arg(long)]
    workers: Option<usize>,
    #[arg(long)]
    timeout: Option<f64>,
    #[arg(long, action=clap::ArgAction::Set)]
    cancel_dependents: Option<bool>,
    #[arg(long)]
    check: bool,
    #[arg(long)]
    report_json: Option<PathBuf>,
    #[arg(long)]
    report_csv: Option<PathBuf>,
    #[arg(long)]
    dot: Option<PathBuf>,
    #[arg(long)]
    log_file: Option<String>,
    #[arg(long, value_parser=["text", "json"], default_value="text")]
    log_format: String,
    #[arg(long, value_parser=["info", "warning", "error"], default_value="info")]
    log_level: String,
}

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
    let args = Args::parse();
    nizam::logs::configure(
        args.log_format == "json",
        &args.log_level,
        args.log_file.as_deref(),
    );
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

    let paths_args = args
        .paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    let paths = collect_paths(&paths_args);

    if paths.is_empty() {
        eprintln!("no json templates found (looked in `templates/`)");
        std::process::exit(2);
    }

    let mut failed = 0usize;
    let mut succeeded = 0usize;
    let mut interrupted = false;

    for path in &paths {
        println!("\n== {} ==", path.display());

        let mut engine = Engine::new(path.to_str().expect("template path must be valid utf-8"));
        if args.workers == Some(0) {
            eprintln!("--workers must be positive");
            std::process::exit(2);
        }
        if let Some(timeout) = args.timeout
            && (!timeout.is_finite() || timeout <= 0.0)
        {
            eprintln!("--timeout must be a positive number");
            std::process::exit(2);
        }
        if let Ok(model) = engine.template.model.as_mut() {
            if let Some(timeout) = args.timeout {
                model.timeout = Some(timeout);
            }
            if let Some(value) = args.cancel_dependents {
                model.cancel_dependents_on_failure = Some(value);
            }
        }
        if args.check {
            match engine.check(log_error) {
                Some(schedule) => {
                    println!(
                        "valid: {} task(s), {} level(s)",
                        schedule.order.len(),
                        schedule.levels.len()
                    );
                    continue;
                }
                None => std::process::exit(2),
            }
        }
        if let Some(dot) = &args.dot {
            let Some(schedule) = engine.check(log_error) else {
                std::process::exit(2)
            };
            let model = engine.template.parse();
            let mut graph = String::from("digraph tasks {\n");
            for id in &schedule.order {
                graph.push_str(&format!("  \"{id}\";\n"));
                for dep in &model.tasks[id].deps {
                    graph.push_str(&format!("  \"{dep}\" -> \"{id}\";\n"));
                }
            }
            if let Err(e) = fs::write(dot, graph + "}\n") {
                eprintln!("cannot write DOT {}: {e}", dot.display());
                std::process::exit(2);
            }
            continue;
        }
        let start = Instant::now();

        match engine.execute_with_options(
            ExecutionOptions {
                interrupt: Arc::clone(&interrupt),
                mode: if args.sequential {
                    ExecutionMode::Sequential
                } else {
                    ExecutionMode::Parallel
                },
                workers: args.workers,
            },
            log_error,
            log_warning,
            log_note,
        ) {
            Some(report) => {
                log_report(&report, start.elapsed());
                if let Some(path) = &args.report_json
                    && let Err(error) = fs::write(
                        path,
                        serde_json::to_vec_pretty(&report.stats).unwrap_or_default(),
                    )
                {
                    eprintln!("could not write report {}: {error}", path.display());
                }
                if let Some(path) = &args.report_csv {
                    let s = &report.stats;
                    let content = format!(
                        "work_ms,critical_path_ms,critical_path_tasks,theoretical_speedup,planned_work,planned_critical_path,planned_critical_path_tasks,planned_theoretical_speedup\n{},{},{},{},{},{},{},{}\n",
                        s.work_ms,
                        s.critical_path_ms,
                        s.critical_path_tasks.join(";"),
                        s.theoretical_speedup,
                        s.planned_work,
                        s.planned_critical_path,
                        s.planned_critical_path_tasks.join(";"),
                        s.planned_theoretical_speedup
                    );
                    if let Err(error) = fs::write(path, content) {
                        eprintln!("could not write report {}: {error}", path.display());
                    }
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
                std::process::exit(2);
            }
        }
    }

    if args.check || args.dot.is_some() {
        return;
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
