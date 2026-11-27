//! Fixed worker pool for running task processes.

use crate::logs::{log_end_with_duration, log_start, log_task_error, log_timeout};
use crate::process::{self, ProcInfo, TaskState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct Job {
    pub task_id: String,
    pub cmd: String,
    pub timeout: Option<Duration>,
    pub started_offset_ms: u64,
    pub execution_started_at: Instant,
    pub interrupt: Arc<AtomicBool>,
}

pub struct JobResult {
    pub task_id: String,
    pub info: ProcInfo,
}

pub struct Executor {
    job_sender: Option<Sender<Job>>,
    result_receiver: Receiver<JobResult>,
    workers: Vec<JoinHandle<()>>,
}

impl Executor {
    /// Starts up to `worker_count` workers and returns any thread creation errors.
    pub fn new(worker_count: usize) -> (Self, Vec<String>) {
        let (job_sender, job_receiver) = mpsc::channel::<Job>();
        let (result_sender, result_receiver) = mpsc::channel::<JobResult>();
        let shared_job_receiver = Arc::new(Mutex::new(job_receiver));
        let mut workers = Vec::with_capacity(worker_count);
        let mut errors = Vec::new();

        for worker_index in 0..worker_count {
            let jobs = Arc::clone(&shared_job_receiver);
            let results = result_sender.clone();
            let spawn_result = thread::Builder::new()
                .name(format!("nizam-worker-{worker_index}"))
                .spawn(move || {
                    loop {
                        let next_job = {
                            let receiver = match jobs.lock() {
                                Ok(receiver) => receiver,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                            receiver.recv()
                        };

                        let Ok(job) = next_job else {
                            break;
                        };
                        let result = run_job(job);
                        if results.send(result).is_err() {
                            break;
                        }
                    }
                });

            match spawn_result {
                Ok(worker) => workers.push(worker),
                Err(error) => errors.push(error.to_string()),
            }
        }

        (
            Self {
                job_sender: Some(job_sender),
                result_receiver,
                workers,
            },
            errors,
        )
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    pub fn dispatch(&self, job: Job) -> Result<(), SendError<Job>> {
        self.job_sender
            .as_ref()
            .expect("executor job sender is available until drop")
            .send(job)
    }

    pub fn receive(&self) -> Result<JobResult, mpsc::RecvError> {
        self.result_receiver.recv()
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.job_sender.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn run_job(job: Job) -> JobResult {
    let started_at = Instant::now();
    let worker_started_offset_ms = job
        .execution_started_at
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64;
    log_start(&job.task_id, &job.cmd);

    let mut info = if job.interrupt.load(Ordering::SeqCst) {
        ProcInfo::cancelled(
            job.task_id.clone(),
            job.cmd.clone(),
            "interrupted by user".to_string(),
            true,
        )
    } else {
        match process::run_cmd_async(job.cmd.clone()) {
            Ok(child) => process::wait_child_with_timeout_and_interrupt(
                job.cmd.clone(),
                child,
                job.timeout,
                Some(Arc::clone(&job.interrupt)),
            ),
            Err(error) => process::spawn_failure(job.cmd.clone(), error),
        }
    };

    info.task_id = job.task_id.clone();
    info.started_offset_ms = worker_started_offset_ms;
    info.duration_ms = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
    info.ended_offset_ms = job
        .execution_started_at
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64;

    match info.state {
        TaskState::TimedOut => log_timeout(&job.task_id),
        TaskState::Cancelled | TaskState::Succeeded => {}
        TaskState::Failed | TaskState::Skipped => {
            let detail = info.err.as_deref().unwrap_or("task failed");
            log_task_error(&job.task_id, detail);
        }
    }

    let code = if info.never_run || info.state == TaskState::Cancelled {
        None
    } else {
        info.status.code()
    };
    log_end_with_duration(&job.task_id, code, Some(info.duration_ms));

    JobResult {
        task_id: job.task_id,
        info,
    }
}
