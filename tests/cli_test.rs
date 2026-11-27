use std::fs;
use std::process::Command;

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nizam_cli_{}_{}", std::process::id(), name));
    fs::create_dir_all(&dir).unwrap();
    dir
}
fn template(dir: &std::path::Path, cmd: &str) -> std::path::PathBuf {
    let p = dir.join("template.json");
    fs::write(&p, format!(r#"{{"tasks":{{"one":{{"cmd":"{cmd}"}}}}}}"#)).unwrap();
    p
}
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nizam"))
}
#[cfg(windows)]
fn success_cmd() -> &'static str {
    "cmd /C exit 0"
}
#[cfg(not(windows))]
fn success_cmd() -> &'static str {
    "true"
}
#[cfg(windows)]
fn failure_cmd() -> &'static str {
    "cmd /C exit 1"
}
#[cfg(not(windows))]
fn failure_cmd() -> &'static str {
    "false"
}

#[test]
fn invalid_input_uses_exit_code_two() {
    let status = cli()
        .arg(temp("missing").join("absent.json"))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}

#[test]
fn check_and_dot_validate_without_running_tasks() {
    let dir = temp("graph");
    let path = template(&dir, failure_cmd());
    let checked = cli().args(["--check"]).arg(&path).output().unwrap();
    assert_eq!(checked.status.code(), Some(0));
    let dot = dir.join("graph.dot");
    let status = cli().arg("--dot").arg(&dot).arg(&path).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(fs::read_to_string(dot).unwrap().contains("digraph tasks"));
}

#[test]
fn report_flags_and_jsonl_logging_write_outputs() {
    let dir = temp("reports");
    let path = template(&dir, success_cmd());
    let json = dir.join("report.json");
    let csv = dir.join("report.csv");
    let log = dir.join("run.jsonl");
    let output = cli()
        .args(["--log-format", "json", "--log-file"])
        .arg(&log)
        .arg("--report-json")
        .arg(&json)
        .arg("--report-csv")
        .arg(&csv)
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(serde_json::from_slice::<serde_json::Value>(&fs::read(json).unwrap()).is_ok());
    assert!(
        fs::read_to_string(csv)
            .unwrap()
            .contains("critical_path_ms")
    );
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .lines()
            .all(|line| serde_json::from_str::<serde_json::Value>(line).is_ok())
    );
}

#[test]
fn task_failure_uses_exit_code_one() {
    let path = template(&temp("failure"), failure_cmd());
    assert_eq!(cli().arg(path).status().unwrap().code(), Some(1));
}
