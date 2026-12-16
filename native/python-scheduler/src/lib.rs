use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Error, Result, Status};
use napi_derive::napi;

struct Job {
    id: String,
    deadline: Instant,
}

enum Command {
    Submit(Job),
    Finish(String),
    Cancel(String),
}

#[napi(object, object_from_js = false)]
pub struct Change {
    pub id: String,
    pub kind: &'static str,
    pub interrupt: bool,
}

type Notify = ThreadsafeFunction<Vec<Change>, (), Vec<Change>, Status, false, true>;

// 每个渲染窗口有自己的解释器，排队和执行共用同一截止时间。
#[derive(Default)]
struct Queue {
    active: Option<Job>,
    waiting: VecDeque<Job>,
}

impl Queue {
    fn step(&mut self, command: Option<Command>, now: Instant) -> Vec<Change> {
        let mut changes = Vec::new();
        // 已终止的 Worker 仍可能有在途回复，只有当前任务能释放解释器。
        if let Some(active) = &self.active {
            let terminal = match &command {
                _ if active.deadline <= now => Some(("timeout", true)),
                Some(Command::Cancel(id)) if *id == active.id => Some(("cancelled", true)),
                Some(Command::Finish(id)) if *id == active.id => Some(("finished", false)),
                _ => None,
            };
            if let Some((kind, interrupt)) = terminal {
                changes.push(Change {
                    id: active.id.clone(),
                    kind,
                    interrupt,
                });
                self.active = None;
            }
        }
        let cancelled = match command {
            Some(Command::Submit(job)) => {
                self.waiting.push_back(job);
                None
            }
            Some(Command::Cancel(id)) => Some(id),
            _ => None,
        };
        self.waiting.retain(|job| {
            let kind = if job.deadline <= now {
                "timeout"
            } else if cancelled.as_ref() == Some(&job.id) {
                "cancelled"
            } else {
                return true;
            };
            changes.push(Change {
                id: job.id.clone(),
                kind,
                interrupt: false,
            });
            false
        });
        if self.active.is_none()
            && let Some(job) = self.waiting.pop_front()
        {
            changes.push(Change {
                id: job.id.clone(),
                kind: "start",
                interrupt: false,
            });
            self.active = Some(job);
        }
        changes
    }

    fn run(mut self, receiver: Receiver<Command>, notify: Notify) {
        loop {
            let next = self
                .active
                .iter()
                .chain(&self.waiting)
                .map(|job| job.deadline)
                .min();
            let command = match next {
                Some(deadline) => match receiver
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match receiver.recv() {
                    Ok(command) => Some(command),
                    Err(_) => return,
                },
            };
            let changes = self.step(command, Instant::now());
            // 先终止上一条再启动下一条，同批交给 Electron，保证消息顺序。
            if !changes.is_empty()
                && notify.call(changes, ThreadsafeFunctionCallMode::NonBlocking) != Status::Ok
            {
                return;
            }
        }
    }
}

#[napi]
pub struct PythonScheduler {
    sender: Option<Sender<Command>>,
}

#[napi]
impl PythonScheduler {
    #[napi(constructor)]
    pub fn new(notify: Notify) -> Result<Self> {
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("python-scheduler".into())
            .spawn(move || Queue::default().run(receiver, notify))?;
        Ok(Self {
            sender: Some(sender),
        })
    }

    #[napi]
    pub fn submit(&self, id: String, timeout_ms: u32) -> Result<()> {
        self.send(Command::Submit(Job {
            id,
            deadline: Instant::now() + Duration::from_millis(timeout_ms.into()),
        }))
    }

    #[napi]
    pub fn finish(&self, id: String) -> Result<()> {
        self.send(Command::Finish(id))
    }

    #[napi]
    pub fn cancel(&self, id: String) -> Result<()> {
        self.send(Command::Cancel(id))
    }

    #[napi]
    pub fn close(&mut self) {
        self.sender.take();
    }
}

impl PythonScheduler {
    fn send(&self, command: Command) -> Result<()> {
        let closed = || Error::from_reason("Python scheduler closed");
        self.sender
            .as_ref()
            .ok_or_else(closed)?
            .send(command)
            .map_err(|_| closed())
    }
}
