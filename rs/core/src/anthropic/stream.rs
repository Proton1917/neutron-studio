use crate::model::{Completion, Delta, Request, ToolCall, Usage};
use crate::transport::SseFrame;
use serde_json::Value;

#[derive(Default)]
pub struct Decoder {
    started: bool,
    stopped: bool,
    blocks: Vec<Value>,
    active: Option<usize>,
    reason: Option<String>,
    usage: Usage,
    error_usage: Option<Usage>,
    uncached: u64,
}

impl Decoder {
    pub fn new(_: &Request) -> Self {
        Self::default()
    }

    pub(crate) fn take_error_usage(&mut self) -> Option<Usage> {
        self.error_usage.take()
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.stopped
    }

    pub(crate) fn rejected(&self) -> bool {
        matches!(
            self.reason.as_deref(),
            Some("refusal" | "schema_enforcement_failed")
        )
    }

    pub fn push(&mut self, frame: SseFrame) -> Result<Vec<Delta>, String> {
        if self.stopped || frame.event.as_deref() == Some("ping") {
            return Ok(Vec::new());
        }
        let mut event: Value =
            serde_json::from_str(&frame.data).map_err(|_| "Anthropic 流事件不是完整的 JSON")?;
        let mut out = Vec::new();
        let index = || {
            event["index"]
                .as_u64()
                .map(|n| n as usize)
                .ok_or("Anthropic 缺少内容块索引")
        };
        let kind = event["type"].as_str().or(frame.event.as_deref());
        if kind == Some("error")
            || frame.event.as_deref() == Some("error")
            || !event["error"].is_null()
        {
            if let Some(usage) = [&event["usage"], &event["error"]["usage"]]
                .into_iter()
                .find(|v| v.is_object())
            {
                self.update_usage(usage, &mut out);
                self.error_usage = Some(self.usage);
            }
            return Err(stream_error(event.get("error").unwrap_or(&event)));
        }
        let kind = kind.ok_or("Anthropic 缺少事件类型")?;
        match kind {
            "ping" => {}
            "message_start" => {
                if self.started {
                    return Err("Anthropic 重复开始消息".into());
                }
                self.started = true;
                self.update_usage(&event["message"]["usage"], &mut out);
            }
            _ if !self.started => return Err("Anthropic 缺少 message_start".into()),
            "content_block_start" => {
                let i = index()?;
                if self.active.is_some() || i != self.blocks.len() {
                    return Err("Anthropic 内容块顺序异常".into());
                }
                let block = event["content_block"].take();
                match required(&block, "type")? {
                    "text" => emit_text(&mut out, &block["text"], false),
                    "thinking" => emit_text(&mut out, &block["thinking"], true),
                    "tool_use" => out.push(Delta::Tool {
                        index: i,
                        id: Some(required(&block, "id")?.into()),
                        name: Some(required(&block, "name")?.into()),
                        arguments: String::new(),
                    }),
                    _ => {}
                }
                self.blocks.push(block);
                self.active = Some(i);
            }
            "content_block_delta" => {
                let i = index()?;
                if self.active != Some(i) {
                    return Err("Anthropic 收到未对应到内容块的增量".into());
                }
                let delta = &event["delta"];
                let block = &mut self.blocks[i];
                match (required(block, "type")?, required(delta, "type")?) {
                    ("text", "text_delta") => {
                        append(block, "text", &delta["text"])?;
                        emit_text(&mut out, &delta["text"], false);
                    }
                    ("thinking", "thinking_delta") => {
                        append(block, "thinking", &delta["thinking"])?;
                        emit_text(&mut out, &delta["thinking"], true);
                    }
                    ("thinking", "signature_delta") => {
                        append(block, "signature", &delta["signature"])?
                    }
                    // Token estimates carry no replayable text or billable usage.
                    ("redacted_thinking", "thinking_delta")
                        if delta.get("estimated_tokens").is_some() => {}
                    ("tool_use" | "server_tool_use", "input_json_delta") => {
                        let fragment = delta["partial_json"]
                            .as_str()
                            .ok_or("Anthropic 工具参数增量无效")?;
                        if !fragment.is_empty() {
                            if block["input"].as_object().is_some_and(|obj| obj.is_empty()) {
                                block["input"] = Value::Null;
                            }
                            append(block, "input", &delta["partial_json"])?;
                            if block["type"] == "tool_use" {
                                out.push(Delta::Tool {
                                    index: i,
                                    id: None,
                                    name: None,
                                    arguments: fragment.into(),
                                });
                            }
                        }
                    }
                    (
                        _,
                        "input_json_delta" | "text_delta" | "thinking_delta" | "signature_delta",
                    ) => return Err("Anthropic 增量与内容块类型不匹配".into()),
                    _ => {}
                }
            }
            "content_block_stop" => {
                if self.active.take() != Some(index()?) || event["incomplete"] == true {
                    return Err("Anthropic 内容块结束异常".into());
                }
            }
            "message_delta" | "message_stop" => {
                if !self.rejected()
                    && let Some(reason) = event["delta"]["stop_reason"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                    && (self.reason.is_none()
                        || !matches!(reason, "end_turn" | "stop_sequence" | "tool_use"))
                {
                    self.reason = Some(reason.into());
                }
                self.update_usage(&event["usage"], &mut out);
                self.stopped = kind == "message_stop";
            }
            _ => {}
        }
        Ok(out)
    }

    pub(crate) fn load_message(&mut self, mut body: Value) -> Result<Vec<Delta>, String> {
        let mut out = Vec::new();
        self.update_usage(&body["usage"], &mut out);
        if body["type"] != "message" || !body["error"].is_null() {
            self.error_usage = body["usage"].is_object().then_some(self.usage);
            return Err(stream_error(&body["error"]));
        }
        self.blocks = body["content"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        self.reason = body["stop_reason"].as_str().map(String::from);
        self.stopped = true;
        Ok(out)
    }

    fn update_usage(&mut self, data: &Value, out: &mut Vec<Delta>) {
        if !data.is_object() {
            return;
        }
        let update = |dst: &mut u64, src: &Value| {
            if let Some(value) = src.as_u64() {
                *dst = value;
            }
        };
        update(&mut self.uncached, &data["input_tokens"]);
        self.usage.cache_written = data["cache_creation_input_tokens"]
            .as_u64()
            .or(self.usage.cache_written);
        update(&mut self.usage.cached, &data["cache_read_input_tokens"]);
        self.usage.input = self
            .uncached
            .saturating_add(self.usage.cache_written.unwrap_or_default())
            .saturating_add(self.usage.cached);
        update(&mut self.usage.output, &data["output_tokens"]);
        update(
            &mut self.usage.reasoning,
            &data["output_tokens_details"]["thinking_tokens"],
        );
        out.push(Delta::Usage(self.usage));
    }

    pub fn finish(mut self) -> Result<Completion, String> {
        if !self.stopped && !self.rejected() {
            return Err("Anthropic 连接中断，缺少 message_stop".into());
        }
        let reason = self.reason.ok_or("Anthropic 缺少 stop_reason")?;
        let truncated = match reason.as_str() {
            "max_tokens" | "model_context_window_exceeded" | "pause_turn" => true,
            "end_turn" | "stop_sequence" | "tool_use" => false,
            "refusal" => return Err("Anthropic 拒绝回答（refusal）".into()),
            "schema_enforcement_failed" => {
                return Err("Anthropic 输出不符合指定结构（schema_enforcement_failed）".into());
            }
            _ => return Err("Anthropic 返回无法识别的结束原因".into()),
        };
        if let Some(i) = self.active
            && !(truncated || reason == "tool_use" && self.blocks[i]["type"] == "tool_use")
        {
            return Err("Anthropic 消息中有未结束的内容块".into());
        }
        let mut text = String::new();
        let mut thinking = String::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        if truncated {
            self.blocks.retain(|b| b["type"] != "tool_use");
        }
        for block in &mut self.blocks {
            match block["type"].as_str() {
                Some("text") => text.push_str(block["text"].as_str().unwrap_or_default()),
                Some("thinking") => {
                    if reason == "tool_use" && block["signature"].as_str().is_none_or(str::is_empty)
                    {
                        return Err("Anthropic 工具轮缺少思考签名，无法回传工具结果".into());
                    }
                    thinking.push_str(block["thinking"].as_str().unwrap_or_default())
                }
                Some("redacted_thinking") if reason == "tool_use" => {
                    required(block, "data")?;
                }
                Some("server_tool_use") => {
                    if let Some(s) = block["input"].as_str() {
                        block["input"] = serde_json::from_str(s)
                            .map_err(|_| "Anthropic 服务端工具参数不是完整的 JSON")?;
                    }
                }
                Some("tool_use") => {
                    if reason != "tool_use" {
                        return Err("Anthropic 工具调用与结束原因不符".into());
                    }
                    if let Some(s) = block["input"].as_str() {
                        block["input"] = serde_json::from_str(s)
                            .map_err(|_| "Anthropic 工具参数不是完整的 JSON")?;
                    }
                    let id = required(block, "id")?;
                    if !block["input"].is_object() || calls.iter().any(|c| c.id == id) {
                        return Err("Anthropic 工具参数无效或调用 ID 重复".into());
                    }
                    calls.push(ToolCall {
                        id: id.into(),
                        name: required(block, "name")?.into(),
                        arguments: block["input"].clone(),
                    });
                }
                _ => {}
            }
        }
        if reason == "tool_use" && calls.is_empty() {
            return Err("Anthropic 已请求工具但未提供调用".into());
        }
        Ok(Completion {
            text,
            thinking,
            calls,
            usage: self.usage,
            reasoning_reported: false,
            finish_reason: reason,
            truncated,
            raw: Value::Array(self.blocks),
        })
    }
}

fn required<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Anthropic 内容块缺少 {key}"))
}

fn append(block: &mut Value, key: &str, delta: &Value) -> Result<(), String> {
    let part = delta.as_str().ok_or("Anthropic 增量内容无效")?;
    match &mut block[key] {
        Value::String(s) => s.push_str(part),
        Value::Null => block[key] = Value::String(part.into()),
        _ => return Err("Anthropic 内容块字段类型无效".into()),
    }
    Ok(())
}

fn emit_text(out: &mut Vec<Delta>, value: &Value, thinking: bool) {
    if let Some(text) = value.as_str().filter(|s| !s.is_empty()) {
        out.push(if thinking {
            Delta::Thinking(text.into())
        } else {
            Delta::Text(text.into())
        });
    }
}

fn stream_error(error: &Value) -> String {
    match error["type"].as_str() {
        Some("overloaded_error") => "Anthropic 服务过载（overloaded_error）",
        Some("rate_limit_error") => "Anthropic 请求过于频繁（rate_limit_error）",
        Some("authentication_error") => "Anthropic 认证失败（authentication_error）",
        Some("permission_error") => "Anthropic 没有访问权限（permission_error）",
        Some("invalid_request_error") => "Anthropic 请求参数无效（invalid_request_error）",
        Some("api_error") => "Anthropic 服务内部错误（api_error）",
        _ => "Anthropic 返回流式错误",
    }
    .into()
}
