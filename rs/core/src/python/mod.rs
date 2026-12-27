//! One FIFO per interpreter. Waiting for the slot and loading Pyodide share the script deadline.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Deserialize)]
struct Request {
    code: String,
    #[serde(default)]
    context: Map<String, Value>,
    timeout: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PythonOutput {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub failed: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorkerEvent {
    Start {
        id: String,
        code: String,
        context: Map<String, Value>,
    },
    Stop {
        id: String,
    },
}

type Dispatch = Box<dyn Fn(WorkerEvent) -> Result<(), String> + Send + Sync>;

struct Job {
    id: String,
    reply: oneshot::Sender<PythonOutput>,
    cancel: CancellationToken,
    deadline: Instant,
}

struct Session {
    dispatch: Dispatch,
    reloaded: CancellationToken,
    active: Mutex<Option<Job>>,
    queue: AsyncMutex<()>,
}

#[derive(Default, Clone)]
pub struct PythonScheduler {
    session: Arc<Mutex<Option<Arc<Session>>>>,
    manual: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl PythonScheduler {
    pub fn attach(&self, dispatch: Dispatch) {
        let mut state = self.session.lock().unwrap();
        if let Some(old) = state.take() {
            old.reloaded.cancel();
        }
        *state = Some(Arc::new(Session {
            dispatch,
            reloaded: CancellationToken::new(),
            active: Mutex::default(),
            queue: AsyncMutex::default(),
        }));
    }

    pub fn finish(&self, id: &str, output: PythonOutput) {
        let state = self.session.lock().unwrap();
        let Some(session) = state.as_ref() else {
            return;
        };
        let mut active = session.active.lock().unwrap();
        if let Some(job) = active.take_if(|job| {
            job.id == id && !job.cancel.is_cancelled() && Instant::now() < job.deadline
        }) {
            let _ = job.reply.send(output);
        }
    }

    pub async fn execute(
        &self,
        args: Value,
        cancel: CancellationToken,
    ) -> Result<PythonOutput, String> {
        self.run(args, cancel, 600_000.).await
    }

    async fn run(
        &self,
        args: Value,
        cancel: CancellationToken,
        max_timeout: f64,
    ) -> Result<PythonOutput, String> {
        let request: Request =
            serde_json::from_value(args).map_err(|e| format!("Python 参数错误：{e}"))?;
        if request.code.trim().is_empty() {
            return Err("请提供 Python 代码".into());
        }
        let timeout = request
            .timeout
            .unwrap_or(60_000.)
            .clamp(1_000., max_timeout) as u64;
        let session = self
            .session
            .lock()
            .unwrap()
            .clone()
            .ok_or("Python 执行窗口未就绪")?;
        let deadline = Instant::now() + Duration::from_millis(timeout);
        let (reply, mut result) = oneshot::channel();
        let job = Job {
            id: Uuid::new_v4().to_string(),
            reply,
            cancel: cancel.clone(),
            deadline,
        };
        let reason = tokio::select! {
            biased;
            _ = cancel.cancelled() => "Python 执行已取消".into(),
            _ = session.reloaded.cancelled() => "Python 执行窗口已重载".into(),
            _ = tokio::time::sleep_until(deadline) => format!("Python 执行超时（含排队和启动，共 {timeout} 毫秒）"),
            output = session.run(request, job, &mut result) => return output,
        };
        // finish() may have accepted the result before cancellation woke this task.
        result.try_recv().map_err(|_| reason)
    }

    pub async fn execute_manual(&self, id: String, args: Value) -> Result<PythonOutput, String> {
        let token = CancellationToken::new();
        {
            let mut manual = self.manual.lock().unwrap();
            if manual.contains_key(&id) {
                return Err("此代码块正在运行".into());
            }
            manual.insert(id.clone(), token.clone());
        }
        let _registration = ManualRegistration(self, id);
        // CodeBlockView accepts up to 60 minutes, while the MCP tool is limited to 10.
        self.run(args, token, 3_600_000.).await
    }

    pub fn cancel_manual(&self, id: &str) {
        if let Some(token) = self.manual.lock().unwrap().get(id) {
            token.cancel();
        }
    }
}

impl Session {
    async fn run(
        &self,
        request: Request,
        job: Job,
        result: &mut oneshot::Receiver<PythonOutput>,
    ) -> Result<PythonOutput, String> {
        let _slot = self.queue.lock().await;
        let id = job.id.clone();
        *self.active.lock().unwrap() = Some(job);
        let _cleanup = Interrupt(self);
        (self.dispatch)(WorkerEvent::Start {
            id,
            code: request.code,
            context: request.context,
        })?;
        result.await.map_err(|_| "Python 执行窗口已关闭".into())
    }
}

struct ManualRegistration<'a>(&'a PythonScheduler, String);

impl Drop for ManualRegistration<'_> {
    fn drop(&mut self) {
        self.0.manual.lock().unwrap().remove(&self.1);
    }
}

// A cancelled or dropped future must interrupt the running worker before releasing the FIFO slot.
struct Interrupt<'a>(&'a Session);

impl Drop for Interrupt<'_> {
    fn drop(&mut self) {
        let running = self.0.active.lock().unwrap().take();
        if let Some(job) = running {
            let _ = (self.0.dispatch)(WorkerEvent::Stop { id: job.id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::poll;
    use serde_json::json;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    fn attach(scheduler: &PythonScheduler) -> UnboundedReceiver<WorkerEvent> {
        let (tx, rx) = unbounded_channel();
        scheduler.attach(Box::new(move |e| tx.send(e).map_err(|e| e.to_string())));
        rx
    }

    fn start(rx: &mut UnboundedReceiver<WorkerEvent>, expected: &str) -> String {
        let WorkerEvent::Start { id, code, .. } = rx.try_recv().unwrap() else {
            panic!("expected start")
        };
        assert_eq!(code, expected);
        id
    }

    fn reply(text: &str) -> PythonOutput {
        PythonOutput {
            text: text.into(),
            image: None,
            failed: false,
        }
    }

    #[tokio::test]
    async fn manual_and_mcp_deadlines_follow_their_respective_settings() {
        let queue = PythonScheduler::default();
        let _events = attach(&queue);
        let session = queue.session.lock().unwrap().clone().unwrap();
        let deadline = || session.active.lock().unwrap().as_ref().unwrap().deadline;
        let args = json!({"code":"6*7","timeout":3_600_000});
        let before = Instant::now();
        let mut manual = Box::pin(queue.execute_manual("block".into(), args.clone()));
        assert!(poll!(&mut manual).is_pending());
        assert!(deadline() >= before + Duration::from_secs(3600));
        drop(manual);
        let mut tool = Box::pin(queue.execute(args, CancellationToken::new()));
        assert!(poll!(&mut tool).is_pending());
        assert!(deadline() <= Instant::now() + Duration::from_secs(600));
    }

    #[tokio::test]
    async fn manual_and_tool_share_fifo_and_ignore_late_replies() {
        let queue = PythonScheduler::default();
        let mut events = attach(&queue);
        let mut manual =
            Box::pin(queue.execute_manual("manual".into(), json!({"code":"while True: pass"})));
        assert!(poll!(&mut manual).is_pending());
        let old = start(&mut events, "while True: pass");
        let mut tool = Box::pin(queue.execute(
            json!({"code":"item","context":{"item":42}}),
            CancellationToken::new(),
        ));
        assert!(poll!(&mut tool).is_pending());
        assert!(events.is_empty());
        queue.cancel_manual("manual");
        assert!(manual.await.unwrap_err().contains("取消"));
        assert!(matches!(events.try_recv().unwrap(),WorkerEvent::Stop{id} if id==old));
        assert!(poll!(&mut tool).is_pending());
        let WorkerEvent::Start { id, context, .. } = events.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(context["item"], 42);
        queue.finish(&old, reply("stale"));
        assert!(poll!(&mut tool).is_pending());
        queue.finish(&id, reply("42"));
        assert_eq!(tool.await.unwrap().text, "42");
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn dropping_a_manual_run_releases_its_slot_and_id() {
        let queue = PythonScheduler::default();
        let mut events = attach(&queue);
        let mut run = Box::pin(queue.execute_manual("block".into(), json!({"code":"first"})));
        assert!(poll!(&mut run).is_pending());
        let first = start(&mut events, "first");
        drop(run);
        assert!(matches!(events.try_recv().unwrap(),WorkerEvent::Stop{id} if id==first));
        let mut next = Box::pin(queue.execute_manual("block".into(), json!({"code":"6*7"})));
        assert!(poll!(&mut next).is_pending());
        let id = start(&mut events, "6*7");
        queue.finish(&id, reply("42"));
        assert_eq!(next.await.unwrap().text, "42");
    }

    #[tokio::test]
    async fn first_completion_or_cancellation_wins_before_the_next_poll() {
        let queue = PythonScheduler::default();
        let mut events = attach(&queue);
        let cancel = CancellationToken::new();
        let mut run = Box::pin(queue.execute(json!({"code":"6*7"}), cancel.clone()));
        assert!(poll!(&mut run).is_pending());
        let id = start(&mut events, "6*7");
        queue.finish(&id, reply("42"));
        cancel.cancel();
        assert_eq!(run.await.unwrap().text, "42");
        assert!(events.is_empty());

        let cancel = CancellationToken::new();
        let mut run = Box::pin(queue.execute(json!({"code":"6*8"}), cancel.clone()));
        assert!(poll!(&mut run).is_pending());
        let id = start(&mut events, "6*8");
        cancel.cancel();
        queue.finish(&id, reply("late"));
        assert!(run.await.unwrap_err().contains("取消"));
    }

    #[tokio::test]
    async fn queue_cancellation_and_deadline_do_not_cancel_the_running_tool() {
        let queue = PythonScheduler::default();
        let mut events = attach(&queue);
        let cancel = CancellationToken::new();
        let mut tool =
            Box::pin(queue.execute(json!({"code":"long","timeout":120000}), cancel.clone()));
        assert!(poll!(&mut tool).is_pending());
        let running = start(&mut events, "long");
        let mut queued = Box::pin(queue.execute_manual("block".into(), json!({"code":"waiting"})));
        assert!(poll!(&mut queued).is_pending());
        queue.cancel_manual("block");
        assert!(queued.await.unwrap_err().contains("取消"));
        assert!(events.is_empty());
        let timed_out = queue
            .execute_manual("block".into(), json!({"code":"short","timeout":1000}))
            .await;
        assert!(timed_out.unwrap_err().contains("超时"));
        assert!(events.is_empty());
        cancel.cancel();
        assert!(tool.await.unwrap_err().contains("取消"));
        assert!(matches!(events.try_recv().unwrap(),WorkerEvent::Stop{id} if id==running));
    }

    #[tokio::test]
    async fn timeout_and_reload_leave_a_working_interpreter() {
        let queue = PythonScheduler::default();
        let mut events = attach(&queue);
        let timed_out = queue
            .execute(
                json!({"code":"loop","timeout":1000}),
                CancellationToken::new(),
            )
            .await;
        assert!(timed_out.unwrap_err().contains("超时"));
        let running = start(&mut events, "loop");
        assert!(matches!(events.try_recv().unwrap(),WorkerEvent::Stop{id} if id==running));
        let mut manual = Box::pin(queue.execute_manual("manual".into(), json!({"code":"next"})));
        let mut tool = Box::pin(queue.execute(json!({"code":"waiting"}), CancellationToken::new()));
        assert!(poll!(&mut manual).is_pending());
        assert!(poll!(&mut tool).is_pending());
        let old = start(&mut events, "next");
        let mut new_events = attach(&queue);
        assert!(tool.await.unwrap_err().contains("重载"));
        assert!(manual.await.unwrap_err().contains("重载"));
        let mut fresh = Box::pin(queue.execute_manual("manual".into(), json!({"code":"6*7"})));
        assert!(poll!(&mut fresh).is_pending());
        let id = start(&mut new_events, "6*7");
        queue.finish(&old, reply("stale"));
        queue.finish(&id, reply("42"));
        assert_eq!(fresh.await.unwrap().text, "42");
    }
}
