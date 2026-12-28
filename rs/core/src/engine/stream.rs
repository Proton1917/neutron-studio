use super::{Control, Engine, id, timing, tools};
use crate::{
    attachments, mcp,
    model::*,
    pro, provider, recovery, responses, settings,
    transport::{self, TransportError},
};
use std::{
    collections::BTreeMap,
    future::poll_fn,
    sync::Mutex,
    task::{Poll, ready},
    time::Duration,
};
use tokio::time::{Instant, sleep};

#[derive(Default)]
struct Argument {
    id: String,
    name: String,
    partial: String,
}

// Partial JSON is display-only. Approval is impossible until the entire response has been decoded.
#[derive(Default)]
struct Attempt {
    clock: timing::Invocation,
    thought: timing::Thought,
    arguments: BTreeMap<usize, Argument>,
    usage_before: Option<Usage>,
    emitted_text: String,
    emitted_thinking: String,
    saved: Option<(u64, Instant)>,
    emitted: Option<(u64, Instant)>,
}

fn thinking(answer: &mut Message, delta: &str) {
    if !delta.is_empty() {
        match answer.segments.last_mut() {
            Some(Segment::Thinking { text }) => text.push_str(delta),
            _ => answer
                .segments
                .push(Segment::Thinking { text: delta.into() }),
        }
    }
}

impl Attempt {
    // Providers send cumulative receipts. Replacing this attempt from its original total
    // avoids both lost checkpoints and repeated floating-point subtraction of costs.
    fn receipt(&mut self, answer: &mut Message, usage: Usage) {
        if let Some(before) = self.usage_before {
            answer.usage = before;
            *answer.round_usage.last_mut().unwrap() = usage;
        } else {
            self.usage_before = Some(answer.usage);
            answer.round_usage.push(usage);
        }
        answer.usage += usage;
    }

    fn receive(
        &mut self,
        engine: &Engine,
        answer: &mut Message,
        delta: Delta,
    ) -> Result<(), String> {
        self.clock.observe(&delta, Instant::now());
        match delta {
            Delta::Text(text) => {
                if !text.is_empty() {
                    self.thought.stop(answer);
                }
                self.emitted_text.push_str(&text);
                recovery::append_text(answer, &text);
            }
            Delta::Thinking(text) => {
                self.emitted_thinking.push_str(&text);
                thinking(answer, &text);
                if !text.is_empty() {
                    self.thought.start(answer);
                }
            }
            Delta::Tool {
                index,
                id,
                name,
                arguments,
            } => {
                self.thought.stop(answer);
                let part = self.arguments.entry(index).or_default();
                if let Some(id) = id {
                    part.id = id;
                }
                if let Some(name) = name {
                    part.name = name;
                }
                part.partial.push_str(&arguments);
            }
            Delta::Usage(u) => self.receipt(answer, u),
        }
        answer.sequence += 1;
        self.flush(engine, answer, Instant::now())
    }

    fn next_flush(&self, sequence: u64) -> Option<Instant> {
        [self.saved, self.emitted]
            .into_iter()
            .flatten()
            .filter_map(|(seen, deadline)| (seen != sequence).then_some(deadline))
            .min()
    }

    fn flush(&mut self, engine: &Engine, answer: &mut Message, now: Instant) -> Result<(), String> {
        let sequence = answer.sequence;
        let due = |(seen, deadline)| seen != sequence && now >= deadline;
        if self.saved.is_none_or(due) {
            engine.store.save(answer)?;
            self.saved = Some((answer.sequence, now + Duration::from_millis(200)));
        }
        if self.emitted.is_none_or(due) {
            let n = answer.segments.len();
            for args in self.arguments.values() {
                answer.segments.push(Segment::Tool {
                    call: ToolCall {
                        id: args.id.clone(),
                        name: args.name.clone(),
                        arguments: serde_json::Value::String(args.partial.clone()),
                    },
                    status: ToolStatus::Pending,
                    approved: None,
                    result: None,
                    image: None,
                    progress: Some("正在接收参数…".into()),
                });
            }
            (engine.emit)(answer);
            answer.segments.truncate(n);
            self.emitted = Some((answer.sequence, now + Duration::from_millis(40)));
        }
        Ok(())
    }

    async fn invoke(
        &mut self,
        engine: &Engine,
        answer: &mut Message,
        control: &Control,
        client: &reqwest::Client,
        auth: &settings::ProviderAuth,
        request: &Request,
    ) -> Result<Completion, TransportError> {
        // The provider holds its callback until completion. Both users of the answer run on this task.
        let state = Mutex::new((self, answer));
        let invoke =
            provider::invoke_with_auth(client, auth, request, control.cancel.clone(), |event| {
                let (attempt, answer) = &mut *state.lock().unwrap();
                attempt.receive(engine, answer, event)
            });
        tokio::pin!(invoke);
        let timer = sleep(Duration::ZERO);
        tokio::pin!(timer);
        poll_fn(|cx| {
            if let Poll::Ready(result) = invoke.as_mut().poll(cx) {
                return Poll::Ready(result);
            }
            // A burst may be followed by silence. Arm only the earliest outstanding update.
            let (attempt, answer) = &mut *state.lock().unwrap();
            while let Some(deadline) = attempt.next_flush(answer.sequence) {
                if timer.deadline() != deadline {
                    timer.as_mut().reset(deadline);
                }
                ready!(timer.as_mut().poll(cx));
                attempt
                    .flush(engine, answer, Instant::now().max(deadline))
                    .map_err(TransportError::Protocol)?;
            }
            Poll::Pending
        })
        .await
    }

    fn finish(
        mut self,
        answer: &mut Message,
        completion: Option<&Completion>,
    ) -> Result<(), String> {
        let end = Instant::now();
        self.thought.stop(answer);
        if let Some(done) = completion {
            self.receipt(answer, done.usage);
        }
        if self.usage_before.is_some() {
            self.clock.record(answer, answer.round_usage.len() - 1, end);
        }
        if let Some(done) = completion {
            answer.finish_reason = Some(done.finish_reason.clone());
            // Some endpoints emit the last text only on the terminal event.
            if let Some(delta) = done.thinking.strip_prefix(&self.emitted_thinking) {
                thinking(answer, delta);
            }
            let delta = done
                .text
                .strip_prefix(&self.emitted_text)
                .ok_or("供应商的流式正文与结束事件不一致，已保留收到的内容")?;
            recovery::append_text(answer, delta);
            recovery::commit_round(answer, done)?;
        }
        Ok(())
    }
}

// Dropping the join handle must never dispatch a request after cancellation.
async fn provider_setup<T: Send + 'static>(
    control: &Control,
    setup: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let mut task = tokio::task::spawn_blocking(setup);
    tokio::select! {
        biased;
        _=control.cancel.cancelled()=>{
            task.abort();
            Err("已停止".into())
        }
        result=&mut task=>result.map_err(|_|"加载供应商设置中断")?,
        _=sleep(Duration::from_secs(30))=>{
            task.abort();
            Err("读取供应商设置或钥匙串超时，尚未发送请求。请检查钥匙串是否已解锁。".into())
        }
    }
}

pub(super) struct PreparedHistory {
    pub turns: Vec<Turn>,
    pub first: Option<(Request, usize)>,
}

impl Engine {
    fn request_for(
        &self,
        answer: &Message,
        model: &ModelConfig,
        mut turns: Vec<Turn>,
        continuation: bool,
    ) -> Result<(Request, usize), String> {
        let mut tools = Vec::new();
        if answer.pro.is_none() {
            if model.tools
                && model.max_tool_rounds > 0
                && answer
                    .tool_names
                    .as_ref()
                    .is_none_or(|names| !names.is_empty())
                && (answer.remaining_rounds > 0 || responses::is_persistent(model))
            {
                tools = tools::catalog(&mcp::load(&self.dir)?);
                if let Some(names) = &answer.tool_names {
                    tools.retain(|tool| names.contains(&tool.name));
                }
            }
            if answer.remaining_rounds > 0 || responses::is_persistent(model) {
                crate::web::extend(&mut tools, model);
            }
            recovery::append_history(&mut turns, answer, model, true)?;
        }
        let mut request = Request {
            model: model.clone(),
            system: answer.system.clone(),
            turns,
            tools,
            continuation,
            non_streaming: false,
        };
        let compacted = recovery::compact(&mut request)?;
        Ok((request, compacted))
    }

    // A summary can replace older images or PDFs. Only reject attachments retained on the wire.
    pub(super) fn check_history(
        &self,
        answer: &Message,
        history: &mut PreparedHistory,
    ) -> Result<(), String> {
        let model = answer.model.as_ref().ok_or("回答缺少模型信息")?;
        let (request, count) = self.request_for(answer, model, history.turns.clone(), false)?;
        for turn in &request.turns {
            attachments::validate_model(model, &turn.attachments)?;
        }
        history.first = Some((request, count));
        Ok(())
    }

    pub(super) async fn run(
        &self,
        answer: &mut Message,
        control: &Control,
        mut continuation: bool,
        prepared: Option<PreparedHistory>,
    ) -> Result<(), String> {
        let model = answer.model.clone().ok_or("回答缺少模型信息")?;
        let connect = |route: &ModelConfig| {
            let dir = self.dir.clone();
            let route = route.clone();
            let preferences = self.preferences.clone();
            let settings = self.settings.clone();
            provider_setup(control, move || {
                let current = settings.load(&dir)?;
                let rules = preferences.record("preferences", "app.proxy.bypass_rules")?;
                let (client, _) = transport::client_for(
                    current.proxy.as_deref(),
                    rules.as_ref().and_then(|v| v.as_str()).unwrap_or_default(),
                    &route.endpoint,
                )
                .map_err(|e| e.to_string())?;
                let auth = settings::provider_auth(&dir, &route, None)?;
                Ok::<_, String>((client, auth))
            })
        };
        let (client, auth) = connect(&model).await?;
        let (history, mut initial) = match prepared {
            Some(previous) => (previous.turns, previous.first),
            None => (
                self.store.history_window(
                    answer.parent_id.as_deref().ok_or("找不到原问题")?,
                    &model,
                    answer.max_messages,
                    true,
                )?,
                None,
            ),
        };
        if answer.pro.is_some() {
            let (base, count) = match initial {
                Some(prepared) => prepared,
                None => self.request_for(answer, &model, history, false)?,
            };
            note_compression(answer, count);
            let secondary = tokio::sync::OnceCell::new();
            return pro::run_streamed(
                base,
                answer,
                control.cancel.clone(),
                |req, token, sink| {
                    let primary = (&client, &auth);
                    let same_account = req.model.id == model.id
                        && req.model.endpoint == model.endpoint
                        && req.model.protocol == model.protocol;
                    let secondary = &secondary;
                    async move {
                        let (client, auth) = if same_account {
                            primary
                        } else {
                            let (client, auth) = secondary
                                .get_or_init(|| connect(&req.model))
                                .await
                                .as_ref()
                                .map_err(|e| TransportError::Protocol(e.clone()))?;
                            (client, auth)
                        };
                        provider::invoke_with_auth(client, auth, &req, token, sink).await
                    }
                },
                |msg| self.checkpoint(msg),
            )
            .await;
        }
        let mut retries = 0;
        let mut first = true;
        loop {
            self.finish_tools(answer, control).await?;
            if control.cancel.is_cancelled() {
                return Err("已停止".into());
            }
            if !first
                && self.has_steer(&answer.topic_id)
                && answer
                    .rounds
                    .last()
                    .is_some_and(|r| !r.calls.is_empty() && r.calls.len() == r.results.len())
            {
                answer.finish_reason = Some("steered".into());
                return Ok(());
            }
            if !first {
                answer.attempt_id = id();
            }
            first = false;
            answer.status = Status::Streaming;
            answer.finish_reason = None;
            let (request, compacted) = match initial.take() {
                Some(prepared) => prepared,
                None => self.request_for(answer, &model, history.clone(), continuation)?,
            };
            note_compression(answer, compacted);
            self.checkpoint(answer)?;
            let mut attempt = Attempt::default();
            let result = attempt
                .invoke(self, answer, control, &client, &auth, &request)
                .await;
            attempt.finish(answer, result.as_ref().ok())?;
            match result {
                Ok(done) => {
                    continuation = false;
                    retries = 0;
                    if done.truncated {
                        let deadline = done.finish_reason.contains("deadline");
                        answer.status = if deadline {
                            Status::Interrupted
                        } else {
                            Status::Length
                        };
                        return Err(if deadline {
                            "Astra 持续推理已到期，点击继续生成可申请续期。".into()
                        } else {
                            format!(
                                "供应商提前结束了回答（{}），已保留进度。",
                                done.finish_reason
                            )
                        });
                    }
                    if done.calls.is_empty() {
                        if done.text.trim().is_empty() {
                            answer.status = Status::Interrupted;
                            return Err(format!(
                                "模型未返回最终正文（{}）。已保留思考和工具记录，可以继续生成。",
                                done.finish_reason
                            ));
                        }
                        return Ok(());
                    }
                    self.checkpoint(answer)?;
                }
                Err(TransportError::Deadline) if responses::is_persistent(&model) => {
                    responses::mark_expired(answer);
                    answer.status = Status::Interrupted;
                    answer.finish_reason = Some("reasoning_deadline_exceeded".into());
                    return Err("Astra 持续推理已到期，点击继续生成可申请续期。".into());
                }
                Err(error) => {
                    let delay = error
                        .retryable()
                        .then(|| {
                            recovery::retry_delay(&model, retries, control.cancel.is_cancelled())
                        })
                        .flatten();
                    let Some(delay) = delay else {
                        if error.retryable() || matches!(error, TransportError::Cancelled) {
                            answer.status = Status::Interrupted;
                        }
                        return Err(error.to_string());
                    };
                    retries += 1;
                    continuation = true;
                    answer.segments.push(Segment::Notice {
                        text: format!(
                            "{}，{} 秒后重试（{retries}/{}）",
                            error,
                            delay.as_secs(),
                            model.retries
                        ),
                    });
                    self.checkpoint(answer)?;
                    tokio::select! {
                        biased;
                        _=control.cancel.cancelled()=>return Err("已停止".into()),
                        _=tokio::time::sleep(delay)=>{}
                    }
                }
            }
        }
    }
}

fn note_compression(answer: &mut Message, count: usize) {
    if count > 0 {
        let note = Segment::Notice {
            text: format!("本次请求已压缩 {count} 条较早记录，完整消息仍保留在话题中。"),
        };
        if !answer.segments.contains(&note) {
            answer.segments.push(note);
        }
    }
}

#[cfg(test)]
#[path = "timing_tests.rs"]
mod timing_tests;

#[cfg(test)]
mod setup_tests {
    use super::*;

    #[test]
    fn astra_distinguishes_disabled_local_tools_from_exhausted_replay() {
        use crate::store::Store;
        use std::{path::Path, sync::Arc};

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(uuid::Uuid::new_v4().to_string());
        let engine = Engine::new(
            Arc::new(Store::open(Path::new(":memory:")).unwrap()),
            dir,
            Default::default(),
            |_| {},
        );
        let mut answer = Message {
            role: Role::Assistant,
            tool_names: Some(vec!["python_execute".into()]),
            ..Default::default()
        };
        let mut model = ModelConfig {
            model: "openai/gpt-6.3-astra".into(),
            protocol: Protocol::OpenRouter,
            effort: Some("pro".into()),
            tools: true,
            max_tool_rounds: 0,
            ..Default::default()
        };
        let tools = |answer: &Message, model: &ModelConfig| {
            let saved = Message {
                model: Some(model.clone()),
                ..answer.clone()
            };
            let (request, _) = engine
                .request_for(&saved, model, Vec::new(), false)
                .unwrap();
            responses::build(&request, "").unwrap().body["tools"].clone()
        };
        let clock = serde_json::json!([{"type":"clock"}]);
        assert_eq!(tools(&answer, &model), clock);
        model.max_tool_rounds = 1;
        answer.remaining_rounds = 1;
        model.tools = false;
        assert_eq!(tools(&answer, &model), clock);
        model.tools = true;
        let original = tools(&answer, &model);
        assert_eq!(original[0]["name"], "python_execute");
        assert_eq!(original[1]["type"], "clock");
        answer.remaining_rounds = 0;
        answer.rounds.push(Turn {
            role: Role::Assistant,
            raw: serde_json::json!({"output":[],"tools":original}),
            ..Default::default()
        });
        assert_eq!(tools(&answer, &model), original);
    }

    #[tokio::test]
    async fn stopping_while_credentials_are_unavailable_does_not_dispatch() {
        let control = Control::default();
        let cancel = control.cancel.clone();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let waiting = provider_setup(&control, move || {
            cancel.cancel();
            blocked
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "test watchdog")?;
            Ok("late result")
        });
        let result = tokio::time::timeout(Duration::from_secs(1), waiting).await;
        release.send(()).unwrap();
        assert_eq!(result.unwrap(), Err("已停止".to_owned()));
    }
}
