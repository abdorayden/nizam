// hada el fichier ykhoss les logs ta3 l'engine
//
// kol ligne fiha:
// - date w wa9t (UTC)
// - niveau: INFO / WARNING / ERROR
// - PID
// - thread id
// - la tâche (ila kayna)
// - message: start / end / error / code de retour ...
//
// les logs yrouhou l console. ila bghit yrouhou l fichier,
// dir variable d'environnement NIZAM_LOG_FILE=/path/to/file.log
//
// l'engine yest3mel des callbacks: fn(String).
// 3lach wrappers? khatarch l'engine yched ghi fonction, machi struct.

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::process;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::engine::Execution;
use crate::process::TaskState;

static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static LOG_JSON: AtomicBool = AtomicBool::new(false);
static MIN_LEVEL: AtomicU8 = AtomicU8::new(0);
static RUN_ID: OnceLock<String> = OnceLock::new();
static LOG_FILE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

pub fn configure(json: bool, level: &str, file: Option<&str>) {
    LOG_JSON.store(json, Ordering::Relaxed);
    MIN_LEVEL.store(
        match level.to_ascii_lowercase().as_str() {
            "warning" => 1,
            "error" => 2,
            _ => 0,
        },
        Ordering::Relaxed,
    );
    if let Some(file) = file {
        *LOG_FILE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(file.to_string());
    }
}

// les niveaux ta3 log
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
}

// nsemmiw niveau kima yban f log
fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Info => "INFO",
        LogLevel::Warning => "WARNING",
        LogLevel::Error => "ERROR",
    }
}

// hadi t7awwel seconds men 1970 l date w wa9t (UTC)
fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;

    let hour = rest / 3_600;
    let minute = (rest % 3_600) / 60;
    let second = rest % 60;

    let (year, month, day) = date_from_days(days);

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

// hadi t7awwel 3adad les jours men 1970 l (year, month, day)
fn date_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    (year, month as u32, day as u32)
}

// NOTE: NIZAM_LOG_FILE environnement variable mensioned

// nketbou ligne f console, w ila NIZAM_LOG_FILE mawjoud nzidouha f fichier
fn write_line(line: &str, level: LogLevel) {
    let rank = match level {
        LogLevel::Info => 0,
        LogLevel::Warning => 1,
        LogLevel::Error => 2,
    };
    if rank < MIN_LEVEL.load(Ordering::Relaxed) {
        return;
    }
    let _guard = LOG_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match level {
        LogLevel::Error | LogLevel::Warning => eprintln!("{line}"),
        LogLevel::Info => println!("{line}"),
    }

    let configured = LOG_FILE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(path) = configured.or_else(|| env::var("NIZAM_LOG_FILE").ok()) {
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = writeln!(file, "{line}") {
                    eprintln!("  [error] cannot write log file `{path}`: {error}");
                }
            }
            Err(error) => {
                eprintln!("  [error] cannot open log file `{path}`: {error}");
            }
        }
    }
}

// hada struct yemtel trace wa7da kamla
// n9edrou nrj3ouh men make_entry w n'affichiwouh b log_entry
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub run_id: String,
    pub timestamp: String,
    pub level: LogLevel,
    pub pid: u32,
    pub thread_id: thread::ThreadId,
    pub task: Option<String>,
    pub message: String,
    pub event: String,
    pub duration_ms: Option<u64>,
}

impl LogEntry {
    pub fn new(level: LogLevel, task: Option<&str>, message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        let event = if lower.starts_with("start") {
            "start"
        } else if lower.starts_with("end") {
            "end"
        } else if lower.contains("timeout") {
            "timeout"
        } else if lower.starts_with("skipped") {
            "skip"
        } else if lower.contains("interrupted") {
            "interrupt"
        } else if lower.contains("failed") || level == LogLevel::Error {
            "error"
        } else if lower.contains("level(s)") {
            "summary"
        } else {
            "message"
        }
        .to_string();
        let duration_ms = message.split_whitespace().find_map(|part| {
            part.strip_prefix("duration_ms=")
                .and_then(|value| value.parse().ok())
        });
        LogEntry {
            run_id: RUN_ID
                .get_or_init(|| {
                    format!(
                        "{}-{}",
                        process::id(),
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos()
                    )
                })
                .clone(),
            timestamp: timestamp(),
            level,
            pid: process::id(),
            thread_id: thread::current().id(),
            task: task.map(str::to_string),
            message: message.to_string(),
            event,
            duration_ms,
        }
    }
    // nwajdo ligne kamla men les champs ta3 struct
    pub fn line(&self) -> String {
        if LOG_JSON.load(Ordering::Relaxed) {
            return serde_json::json!({"run_id":self.run_id,"timestamp":self.timestamp,"level":level_name(self.level),"pid":self.pid,"thread_id":format!("{:?}",self.thread_id),"task":self.task,"message":self.message,"event":self.event,"duration_ms":self.duration_ms}).to_string();
        }
        format!(
            "{} [{:7}] pid={} thread={:?} task={} {}",
            self.timestamp,
            level_name(self.level),
            self.pid,
            self.thread_id,
            self.task.as_deref().unwrap_or("-"),
            self.message
        )
    }
}

// hadi traj3 struct LogEntry, ma t'affichich walou
pub fn make_entry(level: LogLevel, task: Option<&str>, message: &str) -> LogEntry {
    LogEntry::new(level, task, message)
}

// nketbou LogEntry f console/fichier
pub fn log_entry(entry: LogEntry) {
    write_line(&entry.line(), entry.level);
}

// hadi la fonction li tketb log kamel
pub fn log(level: LogLevel, task: Option<&str>, message: &str) {
    log_entry(make_entry(level, task, message));
}

// callbacks ta3 l'engine
pub fn log_error(message: String) {
    log(LogLevel::Error, None, &message);
}

pub fn log_warning(message: String) {
    log(LogLevel::Warning, None, &message);
}

pub fn log_note(message: String) {
    log(LogLevel::Info, None, &message);
}

// nloggiw début ta3 tâche m3a la commande
pub fn log_start(task: &str, cmd: &str) {
    log(LogLevel::Info, Some(task), &format!("start cmd={cmd}"));
}

// nloggiw fin ta3 tâche m3a code de retour
pub fn log_end(task: &str, code: Option<i32>) {
    log_end_with_duration(task, code, None);
}

pub fn log_end_with_duration(task: &str, code: Option<i32>, duration_ms: Option<u64>) {
    let level = match code {
        Some(0) | None => LogLevel::Info,
        Some(_) => LogLevel::Error,
    };

    match code {
        Some(code) => log(
            level,
            Some(task),
            &format!(
                "end code={code} duration_ms={}",
                duration_ms.unwrap_or_default()
            ),
        ),
        None => log(
            level,
            Some(task),
            &format!("end duration_ms={}", duration_ms.unwrap_or_default()),
        ),
    }
}

// error m3a la tâche
pub fn log_task_error(task: &str, message: &str) {
    log(LogLevel::Error, Some(task), message);
}

/// Logs that a task was skipped because one of its dependencies failed.
pub fn log_skip(task: &str, reason: &str) {
    log(LogLevel::Warning, Some(task), &format!("skipped: {reason}"));
}

// timeout ta3 tâche
pub fn log_timeout(task: &str) {
    log(LogLevel::Error, Some(task), "timeout");
}

// l'utilisateur 7abes l'exécution
pub fn log_interrupt() {
    log(LogLevel::Warning, None, "interrupted by user");
}

// résumé ta3 l'exécution.
// les start/end/errors ta3 kol tâche ytketbou déjà f engine,
// donc hna nketbou ghi le résumé bach ma n3awdouch nafs les lignes.
pub fn log_report(report: &Execution, elapsed: Duration) {
    let failed = report
        .results
        .iter()
        .filter(|info| info.state == TaskState::Failed || info.state == TaskState::TimedOut)
        .count();
    let skipped_results = report
        .results
        .iter()
        .filter(|info| info.state == TaskState::Skipped)
        .count();
    let cancelled = report
        .results
        .iter()
        .filter(|info| info.state == TaskState::Cancelled)
        .count();
    let ok = report.results.len() - failed - skipped_results - cancelled;
    let skipped = skipped_results + report.schedule.order.len() - report.results.len();

    let summary = format!(
        "{} level(s), {ok} ok, {failed} failed, {skipped} skipped, {cancelled} cancelled, {:.2?}",
        report.schedule.levels.len(),
        elapsed
    );
    log(LogLevel::Info, None, &summary);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_entry_returns_a_trace_struct() {
        let entry = make_entry(LogLevel::Info, Some("build"), "start");

        assert_eq!(entry.level, LogLevel::Info);
        assert_eq!(entry.pid, process::id());
        assert_eq!(entry.task.as_deref(), Some("build"));
        assert_eq!(entry.message, "start");
        assert!(!entry.timestamp.is_empty());
        assert!(entry.line().contains("task=build"));
    }
}
