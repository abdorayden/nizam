// Copyright (c) 2026 Computer Science Security Team . All Rights Reserved.

// NOTE: for windows processes you might be add cmd /C prefix

//! Process management.

use std::process::{Child, Command, ExitStatus, Output, Stdio};

use std::io::{Read, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Final outcome of a task execution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskState {
    Succeeded,
    #[default]
    Failed,
    TimedOut,
    Skipped,
    Cancelled,
}

///
/// ProcInfo is struct that holds the informations of the process that is already ran and finished
///
#[derive(Debug, PartialEq, Default)]
pub struct ProcInfo {
    pub task_id: String,
    pub cmd: String,
    pub state: TaskState,
    pub reason: Option<String>,
    pub duration_ms: u64,
    pub started_offset_ms: u64,
    pub ended_offset_ms: u64,
    pub status: ExitStatus,
    pub err: Option<String>,
    pub out: Option<Output>,
    pub never_run: bool,
}

impl ProcInfo {
    fn new(
        cmd: String,
        status: ExitStatus,
        err: Option<String>,
        out: Option<Output>,
        never_run: bool,
    ) -> Self {
        let state = if never_run || !status.success() {
            TaskState::Failed
        } else {
            TaskState::Succeeded
        };
        Self {
            task_id: String::new(),
            cmd,
            state,
            reason: if never_run { err.clone() } else { None },
            duration_ms: 0,
            started_offset_ms: 0,
            ended_offset_ms: 0,
            status,
            err,
            out,
            never_run,
        }
    }

    /// Creates a result for a task that was skipped before its process started.
    pub fn skipped(task_id: String, cmd: String, reason: String) -> Self {
        Self {
            task_id,
            cmd,
            state: TaskState::Skipped,
            reason: Some(reason),
            duration_ms: 0,
            started_offset_ms: 0,
            ended_offset_ms: 0,
            status: ExitStatus::default(),
            err: None,
            out: None,
            never_run: true,
        }
    }

    /// Creates a result for a task cancelled before a child process started.
    pub fn cancelled(task_id: String, cmd: String, reason: String, never_run: bool) -> Self {
        Self {
            task_id,
            cmd,
            state: TaskState::Cancelled,
            reason: Some(reason),
            duration_ms: 0,
            started_offset_ms: 0,
            ended_offset_ms: 0,
            status: ExitStatus::default(),
            err: None,
            out: None,
            never_run,
        }
    }

    /// Returns whether the process exited successfully, preserving the
    /// method's existing exit-status-based behavior.
    pub fn is_ok(&self) -> bool {
        self.status.success()
    }
}

/// Waits for a spawned command and captures its output as a `ProcInfo`.
/// This can be called from a waiter thread so the engine can react as soon as
/// any task completes instead of waiting for a whole batch.
pub fn wait_child(cmd: String, child: Child) -> ProcInfo {
    wait_child_with_timeout(cmd, child, None)
}

/// Waits for a child until it exits or its timeout expires, capturing both
/// output streams without allowing either pipe to fill and block the child.
pub fn wait_child_with_timeout(cmd: String, child: Child, timeout: Option<Duration>) -> ProcInfo {
    wait_child_with_timeout_and_interrupt(cmd, child, timeout, None)
}

/// Waits for a child while also watching the shared interrupt flag.
pub fn wait_child_with_timeout_and_interrupt(
    cmd: String,
    child: Child,
    timeout: Option<Duration>,
    interrupt: Option<Arc<AtomicBool>>,
) -> ProcInfo {
    wait_child_with_control(cmd, child, timeout, interrupt)
}

fn wait_child_with_control(
    cmd: String,
    mut child: Child,
    timeout: Option<Duration>,
    interrupt: Option<Arc<AtomicBool>>,
) -> ProcInfo {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = thread::spawn(move || read_pipe(stdout));
    let stderr_reader = thread::spawn(move || read_pipe(stderr));

    let deadline = timeout.and_then(|duration| Instant::now().checked_add(duration));
    let mut timed_out = false;
    let mut cancelled = false;
    let mut wait_error = None;

    let status = loop {
        if interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            cancelled = true;
            if let Err(error) = child.kill() {
                wait_error = Some(error.to_string());
            }
            match child.wait() {
                Ok(status) => break status,
                Err(error) => {
                    wait_error.get_or_insert_with(|| error.to_string());
                    break ExitStatus::default();
                }
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    timed_out = true;
                    if let Err(error) = child.kill() {
                        wait_error = Some(error.to_string());
                    }
                    match child.wait() {
                        Ok(status) => break status,
                        Err(error) => {
                            wait_error.get_or_insert_with(|| error.to_string());
                            break ExitStatus::default();
                        }
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                wait_error = Some(error.to_string());
                let _ = child.kill();
                break child.wait().unwrap_or_default();
            }
        }
    };

    let (stdout, stdout_error) = join_pipe(stdout_reader);
    let (stderr, stderr_error) = join_pipe(stderr_reader);
    let output = Output {
        status,
        stdout,
        stderr,
    };
    let mut errors = Vec::new();
    if let Some(error) = wait_error {
        errors.push(error);
    }
    if let Some(error) = stdout_error {
        errors.push(error);
    }
    if let Some(error) = stderr_error {
        errors.push(error);
    }
    let err = if !output.stderr.is_empty() {
        Some(String::from_utf8_lossy(&output.stderr).to_string())
    } else if !errors.is_empty() {
        Some(errors.join("; "))
    } else {
        None
    };
    let mut info = ProcInfo::new(cmd, output.status, err, Some(output), false);

    if timed_out {
        info.state = TaskState::TimedOut;
        info.reason = timeout.map(|duration| {
            format!(
                "task exceeded timeout of {:.3} seconds",
                duration.as_secs_f64()
            )
        });
    } else if cancelled {
        info.state = TaskState::Cancelled;
        info.reason = Some("interrupted by user".to_string());
    }

    info
}

fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> std::io::Result<Vec<u8>> {
    let Some(mut pipe) = pipe else {
        return Ok(Vec::new());
    };
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn join_pipe(reader: thread::JoinHandle<std::io::Result<Vec<u8>>>) -> (Vec<u8>, Option<String>) {
    match reader.join() {
        Ok(Ok(bytes)) => (bytes, None),
        Ok(Err(error)) => (Vec::new(), Some(error.to_string())),
        Err(_) => (
            Vec::new(),
            Some("output reader thread panicked".to_string()),
        ),
    }
}

/// Creates the result for a command that could not be spawned.
pub fn spawn_failure(cmd: String, error: std::io::Error) -> ProcInfo {
    ProcInfo::new(
        cmd,
        ExitStatus::default(),
        Some(error.to_string()),
        None,
        true,
    )
}

/// CommandMultiChainedList is type that represent list of chained deps list of commands
/// {
///     {
///         "gcc foo.c -c -o foo.o",
///         "gcc main.c -o main foo.o"
///     },
///     {
///         "gcc bar.c -c -o bar.o",
///         "gcc another_main.c -o another_main bar.o"
///     },
/// }
///
pub type CommandChainedList = Vec<String>;
pub type CommandMultiChainedList = Vec<CommandChainedList>;
pub type ProcInfoChainedList = Vec<Vec<ProcInfo>>;

pub fn run_cmd(cmd: String) -> Result<Command> {
    let splitted: Vec<&str> = cmd.split(' ').collect();
    let mut command = Command::new(splitted[0]);
    for argument in splitted.iter().skip(1) {
        command.arg(argument);
    }
    Ok(command)
}

pub fn run_cmd_async(cmd: String) -> Result<Child> {
    let splitted: Vec<&str> = cmd.split(' ').collect();
    let mut command = Command::new(splitted[0]);
    for argument in splitted.iter().skip(1) {
        command.arg(argument);
    }
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

///run_chained must be a single proc because it's chained and each command has a dep
pub fn run_chained(chained_commands: CommandChainedList) -> Vec<ProcInfo> {
    let mut list_of_chained_commands: Vec<ProcInfo> = Vec::new();

    for cmd_str in &chained_commands {
        let cmd_str_owned = cmd_str.clone();
        match run_cmd(cmd_str_owned.clone()) {
            Ok(mut command) => match command.output() {
                Ok(output) => {
                    let status = output.status;
                    let err = if output.stderr.is_empty() {
                        None
                    } else {
                        Some(String::from_utf8_lossy(&output.stderr).to_string())
                    };
                    let out = Some(output);
                    let info = ProcInfo::new(cmd_str_owned, status, err, out, false);
                    list_of_chained_commands.push(info);
                }
                Err(e) => {
                    let info = ProcInfo::new(
                        cmd_str_owned,
                        ExitStatus::default(),
                        Some(e.to_string()),
                        None,
                        true,
                    );
                    list_of_chained_commands.push(info);
                }
            },
            Err(e) => {
                let info = ProcInfo::new(
                    cmd_str_owned,
                    ExitStatus::default(),
                    Some(e.to_string()),
                    None,
                    true,
                );
                list_of_chained_commands.push(info);
            }
        }
    }
    list_of_chained_commands
}

// NOTE: steps (round based, one child process per chain command)
// round 0: spawn "gcc foo.c -c -o foo.o" and "gcc bar.c -c -o bar.o" (each in its own child), wait for them all
// round 1: spawn "gcc main.c -o main foo.o" and "gcc another_main.c -o another_main bar.o", wait for them all
// repeat until every chain has no commands left
// helper function
fn run_chained_child(
    chained_commands: &CommandChainedList,
    index: usize,
) -> Result<(Option<Child>, bool)> {
    if index >= chained_commands.len() {
        return Ok((None, true));
    }
    let child_proc = run_cmd_async(chained_commands[index].clone())?;
    Ok((Some(child_proc), index + 1 == chained_commands.len()))
}

/// run_multi_chained runs every inner chain (deps are sequential inside a chain).
/// `separate_proc: false` -> chains run one after another in this proc, otherwise every
/// command of a chain runs in its own child process and all chains advance round by round
pub fn run_multi_chained(
    multi_chained: CommandMultiChainedList,
    separate_proc: bool,
) -> ProcInfoChainedList {
    if !separate_proc {
        let mut ret: ProcInfoChainedList = Vec::new();
        for chain in &multi_chained {
            let info_chain = run_chained(chain.clone());
            ret.push(info_chain);
        }
        return ret;
    }

    let mut handles: ProcInfoChainedList = multi_chained
        .iter()
        .map(|chain| Vec::with_capacity(chain.len()))
        .collect();
    let mut indices: Vec<usize> = vec![0; multi_chained.len()];

    loop {
        let mut pending: Vec<(usize, String, Child)> = Vec::new();
        let mut any_active = false;

        for (chain_idx, chain) in multi_chained.iter().enumerate() {
            let index = indices[chain_idx];
            if index >= chain.len() {
                continue;
            }
            any_active = true;
            let cmd = chain[index].clone();
            match run_chained_child(chain, index) {
                Ok((Some(child), _)) => pending.push((chain_idx, cmd, child)),
                Ok((None, _)) => {}
                Err(e) => {
                    handles[chain_idx].push(ProcInfo::new(
                        cmd,
                        ExitStatus::default(),
                        Some(e.to_string()),
                        None,
                        true,
                    ));
                    indices[chain_idx] += 1;
                }
            }
        }

        if !any_active {
            break;
        }

        for (chain_idx, cmd, child) in pending {
            handles[chain_idx].push(wait_child_with_timeout(cmd, child, None));
            indices[chain_idx] += 1;
        }
    }
    handles
}
