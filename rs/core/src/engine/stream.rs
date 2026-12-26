use super::{Control, Engine, id, tools};
use crate::{
    mcp,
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
        match delta {
            Delta::Text(text) => {
                self.emitted_text.push_str(&text);
                recovery::append_text(answer, &text);
            }
            Delta::Thinking(text) => {
                self.emitted_thinking.push_str(&text);
                thinking(answer, &text);
            }
            Delta::Tool {
                index,
                id,
                name,
                arguments,
            } => {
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
        key: &str,
        request: &Request,
    ) -> Result<Completion, TransportError> {
        // The provider holds its callback until completion. Both users of the answer run on this task.
        let state = Mutex::new((self, answer));
        let invoke = provider::invoke(client, key, request, control.cancel.clone(), |event| {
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
        if let Some(done) = completion {
            self.receipt(answer, done.usage);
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

impl Engine {
    pub(super) async fn run(
        &self,
        answer: &mut Message,
        control: &Control,
        mut continuation: bool,
    ) -> Result<(), String> {
        let model = answer.model.clone().ok_or("回答缺少模型信息")?;
        let dir = self.dir.clone();
        let route = model.clone();
        let (client, key) = tokio::task::spawn_blocking(move || {
            let proxy = settings::load(&dir)?.proxy;
            let client = transport::client(proxy.as_deref()).map_err(|e| e.to_string())?;
            let key = settings::api_key(&dir, &route)?;
            Ok::<_, String>((client, key))
        })
        .await
        .map_err(|_| "加载供应商设置中断")??;
        let history = self
            .store
            .history(answer.parent_id.as_deref().ok_or("找不到原问题")?, &model)?;
        if answer.pro.is_some() {
            let mut base = Request {
                model: model.clone(),
                system: answer.system.clone(),
                turns: history,
                ..Default::default()
            };
            let count = recovery::compact(&mut base)?;
            note_compression(answer, count);
            return pro::run_streamed(
                base,
                answer,
                control.cancel.clone(),
                |req, token, sink| {
                    let client = &client;
                    let key = &key;
                    async move { provider::invoke(client, key, &req, token, sink).await }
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
            if !first {
                answer.attempt_id = id();
            }
            first = false;
            answer.status = Status::Streaming;
            answer.finish_reason = None;
            let list = if model.tools
                && (answer.remaining_rounds > 0 || responses::is_persistent(&model))
            {
                tools::catalog(&mcp::load(&self.dir)?)
            } else {
                Vec::new()
            };
            let mut turns = history.clone();
            recovery::append_history(&mut turns, answer, &model, true)?;
            let mut request = Request {
                model: model.clone(),
                system: answer.system.clone(),
                turns,
                tools: list,
                continuation,
            };
            let compacted = recovery::compact(&mut request)?;
            note_compression(answer, compacted);
            self.checkpoint(answer)?;
            let mut attempt = Attempt::default();
            let result = attempt
                .invoke(self, answer, control, &client, &key, &request)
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
