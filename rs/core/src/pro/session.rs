use crate::model::{
    Completion, Message, ModelConfig, Protocol, Request, Role, Segment, Status, ToolResult, Turn,
    Usage,
};
use crate::recovery::append_text;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    CommunicationMode, CoordinatorAction, CoordinatorConfig, ProCoordinator, PromptLocale, RouteId,
    RoutePhase, TurnStage,
};

const MAX_ROUTE_ROUNDS: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Job {
    Route(RouteId, u32, u32),
    Summary(u32),
    Synthesis,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Session {
    #[serde(skip)]
    pub readback: super::readback::Readback,
    pub coord: ProCoordinator,
    pub elapsed: f64,
    system: String,
    summary_prompt: String,
    summary_usage: Usage,
    synthesis_usage: Usage,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub incomplete_reasoning_usage: bool,
}

fn question(text: String) -> Turn {
    Turn {
        text,
        ..Turn::default()
    }
}

fn adapter(model: &ModelConfig) -> Result<&'static str, String> {
    let mut name = model.model.to_ascii_lowercase();
    if name.starts_with("accounts/fireworks/models/") {
        name = name.replace("v4p1", "v4.1");
    }
    let mut name = name.rsplit('/').next().unwrap_or_default();
    for suffix in [":free", "(free)", ":cloud"] {
        name = name.strip_suffix(suffix).unwrap_or(name);
    }
    if model.effort.as_deref() == Some("pro")
        || ((name.starts_with("gpt-") || name.starts_with("o3-"))
            && (name.ends_with("-pro") || name.contains("-pro-")))
    {
        return Err("模型自身的 Pro 与协同推理不能同时使用".into());
    }
    if !model.tools {
        return Ok("draft");
    }
    let deepseek = name == "deepseek-flash"
        || name == "deepseek-v4-pro"
        || name
            .strip_prefix("deepseek-v4-pro-")
            .is_some_and(|v| v.parse::<u64>().is_ok())
        || ["deepseek-v4.1-flash-", "deepseek-v4-1-flash-"]
            .iter()
            .any(|prefix| matches!(name.strip_prefix(prefix), Some("1017" | "20261017")));
    Ok(if deepseek { "inline" } else { "tools" })
}

impl Session {
    pub fn load(req: &Request, msg: &Message) -> Result<Self, String> {
        let mode = adapter(&req.model)?;
        if let Some(model) = msg.model.as_ref()
            && model != &req.model
        {
            return Err("协同推理必须沿用原模型和路由".into());
        }
        if let Some(saved) = msg.pro.as_ref().filter(|v| {
            !v.is_null()
                && v.as_object()
                    .is_none_or(|v| v.keys().any(|key| key != "summaryModel"))
        }) {
            let mut session: Self = serde_json::from_value(saved["state"].clone())
                .map_err(|_| "协同推理检查点无法恢复，请重新生成")?;
            let coord = &mut session.coord;
            if coord.stage == TurnStage::Finished && coord.all_routes_failed_without_progress() {
                coord.stage = TurnStage::Exploring;
                coord.started_at_ms = Some(session.elapsed);
                for r in &mut coord.ws.routes {
                    r.phase = RoutePhase::RunningStep;
                    r.step_started_at_ms = session.elapsed;
                    r.last_error = None;
                }
            }
            for r in &mut coord.ws.routes {
                if r.phase == RoutePhase::RunningStep {
                    // Interrupted requests restart after the last complete tool exchange.
                    if coord.cfg.communication_mode != CommunicationMode::Draft {
                        r.scanner = Default::default();
                    }
                    if !r.partial.trim().is_empty() {
                        if coord.cfg.communication_mode != CommunicationMode::Draft {
                            r.answer_prefix.push_str(&r.partial);
                        }
                        r.history.push(Turn {
                            role: Role::Assistant,
                            text: std::mem::take(&mut r.partial),
                            ..Default::default()
                        });
                        r.history.push(question(continue_prompt(coord.cfg.locale)));
                    }
                }
            }
            return Ok(session);
        }
        let question = req
            .turns
            .iter()
            .rev()
            .find(|t| t.role == Role::User)
            .ok_or("协同推理缺少原始问题")?;
        let coord = ProCoordinator::new(CoordinatorConfig {
            user_question: question.text.clone(),
            communication_mode: Some(mode.into()),
            ..Default::default()
        });
        Ok(Self {
            readback: Default::default(),
            system: coord.shared_system_prompt(),
            coord,
            elapsed: 0.,
            summary_prompt: String::new(),
            summary_usage: Usage::default(),
            synthesis_usage: Usage::default(),
            estimated_tokens: 0,
            incomplete_reasoning_usage: false,
        })
    }

    pub fn snapshot(&self, msg: &mut Message, stopped: bool) {
        let mut routes = Vec::with_capacity(self.coord.ws.route_count());
        for r in &self.coord.ws.routes {
            let status = match r.phase {
                RoutePhase::CandidateSubmitted
                    if r.candidate.as_ref().is_some_and(|c| c.step == r.step_index) =>
                {
                    "done"
                }
                RoutePhase::CandidateSubmitted => "stopped",
                RoutePhase::Failed => "failed",
                _ if stopped => "stopped",
                RoutePhase::WaitingForPeers => "waiting",
                _ => "running",
            };
            let mut view = json!({"id":r.route.as_str(),"step":r.step_index+1,"usage":r.usage,"status":status});
            if let Some(candidate) = &r.candidate {
                view["answer"] = json!(candidate.answer);
                view["evidence"] = json!(candidate.evidence);
            }
            if let Some(error) = &r.last_error {
                view["error"] = json!(error);
            } else if status == "stopped" && r.candidate.is_some() {
                view["error"] = json!("本次复核未完成。下方保留上一步的候选结论。");
            }
            routes.push(view);
        }
        let mut view = json!({"routes":routes,"summaryUsage":self.summary_usage,"synthesisUsage":self.synthesis_usage});
        let reported = msg
            .usage
            .reasoning
            .saturating_sub(self.summary_usage.reasoning);
        let final_count =
            self.coord.stage == TurnStage::Finished && !self.incomplete_reasoning_usage;
        if (final_count && reported > 0) || self.estimated_tokens > 0 {
            let count = if final_count {
                reported
            } else {
                self.estimated_tokens
            };
            view["thinkingTokens"] = json!({"count":count,"estimated":!final_count});
        }
        if self.coord.stage != TurnStage::Finished
            || self.coord.all_routes_failed_without_progress()
        {
            if let Some(model) = msg.pro.as_mut().and_then(|pro| pro.get_mut("summaryModel")) {
                view["summaryModel"] = model.take();
            }
            view["state"] = json!(self);
        }
        msg.pro = Some(view);
    }

    pub fn jobs(&self) -> Vec<Job> {
        let mut jobs: Vec<_> = self
            .coord
            .ws
            .routes
            .iter()
            .filter(|r| r.phase == RoutePhase::RunningStep)
            .map(|r| Job::Route(r.route, r.step_index, r.round))
            .collect();
        if let Some(summary) = &self.coord.active_summary {
            jobs.push(Job::Summary(summary.seq));
        }
        if self.coord.stage == TurnStage::Synthesizing {
            jobs.push(Job::Synthesis);
        }
        jobs
    }

    pub fn request(&self, base: &Request, msg: &Message, job: Job) -> Result<Request, String> {
        let mut req = Request {
            model: base.model.clone(),
            ..Default::default()
        };
        if self.coord.cfg.communication_mode == CommunicationMode::Inline
            && req.model.protocol == Protocol::DeepSeek
            && req.model.effort.is_none()
        {
            req.model.effort = Some("max".into());
        }
        match job {
            Job::Route(id, ..) => {
                let route = &self.coord.ws.routes[id.0];
                req.system = if base.system.is_empty() {
                    self.system.clone()
                } else {
                    format!("{}\n\n{}", base.system, self.system)
                };
                req.tools = self.coord.tools();
                if self.readback.available() && route.round + 1 < MAX_ROUTE_ROUNDS {
                    req.tools.push(super::readback::Readback::tool());
                }
                req.turns.clone_from(&base.turns);
                req.turns.extend_from_slice(&route.history);
            }
            Job::Summary(_) => {
                // Older checkpoints used the main model. A null target explicitly disables summaries.
                if let Some(target) = msg.pro.as_ref().and_then(|pro| pro.get("summaryModel")) {
                    req.model = serde_json::from_value::<Option<ModelConfig>>(target.clone())
                        .map_err(|_| "无法读取摘要模型")?
                        .ok_or("未设置可用的摘要模型")?;
                }
                req.non_streaming = true;
                req.model.max_tokens = Some(req.model.max_tokens.unwrap_or(480).min(480));
                if req.model.effort.is_some() || req.model.protocol == Protocol::DeepSeek {
                    req.model.effort = Some("none".into());
                }
                req.model.tools = false;
                req.model.max_tool_rounds = 0;
                req.model.retries = 0;
                req.turns.push(question(self.summary_prompt.clone()));
            }
            Job::Synthesis => {
                req.system.clone_from(&base.system);
                req.turns.clone_from(&base.turns);
                req.turns
                    .push(question(self.coord.build_synthesis_prompt()));
                let partial = msg.text();
                if !partial.is_empty() {
                    req.turns.push(Turn {
                        role: Role::Assistant,
                        text: partial,
                        ..Default::default()
                    });
                    req.turns
                        .push(question(continue_prompt(self.coord.cfg.locale)));
                }
            }
        }
        let question = if matches!(job, Job::Summary(_)) {
            0
        } else {
            base.turns
                .iter()
                .rposition(|turn| turn.role == Role::User)
                .ok_or("协同推理缺少原始问题")?
        };
        crate::recovery::compact_pro(&mut req, question)?;
        Ok(req)
    }

    pub fn actions(&mut self, actions: Vec<CoordinatorAction>) -> Result<(), String> {
        for action in actions {
            match action.kind.as_str() {
                "start_step" => {
                    let id = RouteId::parse(
                        action.route_id.as_deref().unwrap_or_default(),
                        self.coord.ws.route_count(),
                    )
                    .ok_or("无法识别协同推理路径")?;
                    let route = &mut self.coord.ws.routes[id.0];
                    route.round = 0;
                    route.partial.clear();
                    route.answer_prefix.clear();
                    if let Some(prompt) = action.prompt {
                        route.history.push(question(prompt));
                    }
                }
                "run_summary" => self.summary_prompt = action.prompt.unwrap_or_default(),
                "start_synthesis" => {
                    // No later call can return to private exploration at this point.
                    for r in &mut self.coord.ws.routes {
                        r.history.clear();
                        r.partial.clear();
                        r.answer_prefix.clear();
                    }
                }
                "fail" => {
                    return Err(action
                        .reason
                        .unwrap_or_else(|| "所有协同推理路径均失败".to_owned()));
                }
                _ => {} // Running jobs follow the coordinator's committed phases.
            }
        }
        Ok(())
    }

    pub fn usage_mut(&mut self, job: Job) -> &mut Usage {
        match job {
            Job::Route(id, ..) => &mut self.coord.ws.routes[id.0].usage,
            Job::Summary(_) => &mut self.summary_usage,
            Job::Synthesis => &mut self.synthesis_usage,
        }
    }

    pub fn charge(&mut self, usage: Usage, model: &str) {
        self.coord.ledger.record_usage(
            model,
            super::ProUsage {
                input_tokens: usage.input,
                output_tokens: usage.output,
                reasoning_tokens: usage.reasoning,
                cache_read_input_tokens: usage.cached,
                cache_creation_input_tokens: usage.cache_written.unwrap_or_default(),
            },
        );
    }

    pub fn scan(&mut self, id: RouteId, step: u32, delta: String) -> Result<bool, String> {
        let actions =
            self.coord
                .push_reasoning_batch(id.as_str().into(), step, delta, self.elapsed);
        let changed = !actions.is_empty();
        self.actions(actions)?;
        Ok(changed)
    }

    pub fn draft(&self) -> bool {
        self.coord.cfg.communication_mode == CommunicationMode::Draft
    }

    fn finish_route(
        &mut self,
        id: RouteId,
        step: u32,
        round: u32,
        result: Completion,
    ) -> Result<(), String> {
        let mut actions = Vec::new();
        let mut accepted = false;
        let mut results = Vec::new();
        let label = id.as_str();
        for call in &result.calls {
            if call.name == "fs_read" && self.readback.available() && round + 1 < MAX_ROUTE_ROUNDS {
                let page = self.readback.read(&call.arguments);
                results.push(ToolResult {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    failed: page["kind"] == "error",
                    content: page.to_string(),
                });
                continue;
            }
            let (content, ok) =
                self.coord
                    .internal_call(label, step, call, self.elapsed, &mut actions)?;
            self.actions(std::mem::take(&mut actions))?;
            if !self.coord.is_active_step(label.into(), step) {
                return Ok(());
            }
            accepted |= ok;
            results.push(ToolResult {
                id: call.id.clone(),
                name: call.name.clone(),
                content,
                failed: false,
            });
        }
        let route = &mut self.coord.ws.routes[id.0];
        route.partial.clear();
        let has_tools = !result.calls.is_empty();
        let mut text = std::mem::take(&mut route.answer_prefix);
        text.push_str(&result.text);
        route.history.push(Turn {
            role: Role::Assistant,
            text: result.text,
            calls: result.calls,
            thinking: result.thinking,
            raw: result.raw,
            results,
            ..Default::default()
        });
        if has_tools && !accepted && round + 1 < MAX_ROUTE_ROUNDS {
            route.round += 1;
            let actions = self.coord.poll_next_actions(self.elapsed);
            self.actions(actions)?;
        } else {
            let actions = self
                .coord
                .complete_route_step(label.into(), step, text, self.elapsed);
            self.actions(actions)?;
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        job: Job,
        result: Result<Completion, String>,
        msg: &mut Message,
        streamed_bytes: usize,
    ) -> Result<(), String> {
        let result = result.and_then(|v| {
            if v.finish_reason.is_empty() || v.finish_reason == "error" {
                Err("模型没有返回有效的结束信号".into())
            } else {
                Ok(v)
            }
        });
        match job {
            Job::Route(id, step, round) => {
                let result = result.and_then(|v| {
                    if v.truncated {
                        return Err(format!("路径达到输出上限（{}）", v.finish_reason));
                    }
                    if v.text.trim().is_empty()
                        && v.calls.is_empty()
                        && v.thinking.trim().is_empty()
                    {
                        return Err(format!("路径未返回内容（{}）", v.finish_reason));
                    }
                    self.finish_route(id, step, round, v)
                });
                if let Err(error) = result {
                    let actions =
                        self.coord
                            .fail_route_step(id.as_str().into(), step, error, self.elapsed);
                    self.actions(actions)?;
                }
            }
            Job::Summary(seq) => {
                self.summary_prompt.clear();
                let raw = result
                    .ok()
                    .filter(|v| !v.truncated && v.calls.is_empty())
                    .map(|v| v.text)
                    .unwrap_or_default();
                let summary = self.coord.complete_summary(seq, raw, self.elapsed);
                let section = summary.markdown.or_else(|| {
                    summary.unavailable_interaction_kind?;
                    let fallback = match self.coord.cfg.locale {
                        PromptLocale::Zh => "本次交流的消息已送达，摘要生成失败。",
                        PromptLocale::En => {
                            "The message was delivered, but its summary could not be generated."
                        }
                    };
                    Some(fallback.into())
                });
                if let Some(text) = section {
                    match msg.segments.last_mut() {
                        Some(Segment::Thinking { text: current }) => {
                            current.push_str("\n\n");
                            current.push_str(&text);
                        }
                        _ => msg.segments.push(Segment::Thinking { text }),
                    }
                }
                let actions = self.coord.poll_next_actions(self.elapsed);
                self.actions(actions)?;
            }
            Job::Synthesis => {
                let v = result?;
                let text = msg.text();
                let emitted = &text[text.len() - streamed_bytes..];
                let tail = v
                    .text
                    .strip_prefix(emitted)
                    .ok_or("汇总的流式正文与结束事件不一致，已保留收到的内容")?;
                append_text(msg, tail);
                msg.finish_reason = Some(v.finish_reason.clone());
                if v.truncated {
                    msg.status = Status::Length;
                    return Err(format!(
                        "汇总达到输出上限（{}），可继续生成",
                        v.finish_reason
                    ));
                }
                if v.text.trim().is_empty() || !v.calls.is_empty() {
                    return Err(format!(
                        "汇总没有返回最终正文（{}），可继续生成",
                        v.finish_reason
                    ));
                }
                msg.rounds = vec![Turn {
                    role: Role::Assistant,
                    text: msg.text(),
                    ..Default::default()
                }];
                self.coord.complete_synthesis();
            }
        }
        Ok(())
    }
}

fn continue_prompt(locale: PromptLocale) -> String {
    match locale {
        PromptLocale::Zh => "请从上次中断处接着写，直接补全剩余内容，不要重复已有文字。".into(),
        PromptLocale::En => "Continue exactly where the previous response stopped. Complete the remainder without repeating earlier text.".into(),
    }
}
