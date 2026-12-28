use super::reasoning;
use crate::model::{Completion, Delta, Request, ToolCall, Usage};
use crate::transport::SseFrame;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
struct Pending {
    id: String,
    name: String,
    arguments: String,
}

pub struct Decoder {
    text: String,
    thinking: String,
    details: Vec<Value>,
    calls: BTreeMap<usize, Pending>,
    usage: Usage,
    reasoning_reported: bool,
    pending_usage: Option<Usage>,
    reason: Option<String>,
    done: bool,
    inline: reasoning::Inline,
    structured: bool,
    native: String,
    router: bool,
    redaction_prefix: String,
}

impl Decoder {
    pub fn new(req: &Request) -> Self {
        Self {
            text: String::new(),
            thinking: String::new(),
            details: Vec::new(),
            calls: BTreeMap::new(),
            usage: Usage::default(),
            reasoning_reported: false,
            pending_usage: None,
            reason: None,
            done: false,
            inline: reasoning::Inline::new(&req.model.model),
            structured: false,
            native: String::new(),
            router: super::is_openrouter(&req.model),
            redaction_prefix: String::new(),
        }
    }

    pub(crate) fn take_error_usage(&mut self) -> Option<Usage> {
        self.pending_usage.take()
    }

    pub(crate) fn rejected(&self) -> bool {
        matches!(
            self.reason.as_deref(),
            Some("error" | "content_filter" | "safety" | "recitation")
        )
    }

    pub fn push(&mut self, frame: SseFrame) -> Result<Vec<Delta>, String> {
        let mut out = Vec::new();
        let data = frame.data.trim();
        let error_event = frame.event.as_deref() == Some("error");
        if self.done || (!error_event && data.is_empty()) {
            return Ok(out);
        }
        if !error_event && data == "[DONE]" {
            self.done = true;
            self.content(&Value::Null, &mut out);
            return Ok(out);
        }
        let chunk: Value = serde_json::from_str(data).map_err(|_| {
            if error_event {
                "供应商返回了流式错误事件"
            } else {
                "无法解析聊天流中的 JSON"
            }
        })?;
        let choice = &chunk["choices"][0];
        let err = if chunk["error"].is_null() {
            &choice["error"]
        } else {
            &chunk["error"]
        };
        // Keep the receipt available even if a tool fragment in this frame is invalid.
        self.pending_usage = self.update_usage(&chunk["usage"]);
        if error_event || chunk["type"] == "error" || !err.is_null() {
            return Err(crate::transport::stream_error(if err.is_null() {
                &chunk
            } else {
                err
            }));
        }
        if !self.rejected()
            && let Some(reason) = choice["finish_reason"].as_str().filter(|s| !s.is_empty())
            && (self.reason.is_none() || !matches!(reason, "stop" | "tool_calls"))
        {
            self.reason = Some(reason.into());
        }
        if self.rejected() {
            if let Some(usage) = self.pending_usage.take() {
                out.push(Delta::Usage(usage));
            }
            return Ok(out);
        }
        let delta = &choice["delta"];
        self.content(delta, &mut out);
        if let Some(calls) = delta["tool_calls"].as_array() {
            for call in calls {
                let index = if call["index"].is_null() && calls.len() == 1 && self.calls.len() <= 1
                {
                    self.calls.keys().next().copied().unwrap_or_default()
                } else {
                    call["index"].as_u64().ok_or("工具调用缺少序号")? as usize
                };
                let pending = self.calls.entry(index).or_default();
                if let Some(id) = nonempty(&call["id"]) {
                    if !pending.id.is_empty() && pending.id != id {
                        return Err("同一工具调用的标识发生变化".into());
                    }
                    id.clone_into(&mut pending.id);
                }
                let function = &call["function"];
                if let Some(name) = nonempty(&function["name"]) {
                    pending.name.push_str(name);
                }
                let args = function["arguments"].as_str().unwrap_or_default();
                pending.arguments.push_str(args);
                out.push(Delta::Tool {
                    index,
                    id: (!pending.id.is_empty()).then(|| pending.id.clone()),
                    name: (!pending.name.is_empty()).then(|| pending.name.clone()),
                    arguments: args.into(),
                });
            }
        }
        if let Some(usage) = self.pending_usage.take() {
            out.push(Delta::Usage(usage));
        }
        Ok(out)
    }

    pub(crate) fn load_message(&mut self, body: &Value) -> Result<Vec<Delta>, String> {
        let choice = &body["choices"][0];
        let mut out = Vec::new();
        self.pending_usage = self.update_usage(&body["usage"]);
        if !body["error"].is_null() || !choice["error"].is_null() {
            return Err(crate::transport::stream_error(
                body.get("error").unwrap_or(&choice["error"]),
            ));
        }
        let message = &choice["message"];
        if !message.is_object()
            || message["tool_calls"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        {
            return Err("阶段摘要缺失或包含工具调用".into());
        }
        self.reason = choice["finish_reason"].as_str().map(String::from);
        self.done = true;
        self.content(message, &mut out);
        if let Some(usage) = self.pending_usage.take() {
            out.push(Delta::Usage(usage));
        }
        Ok(out)
    }

    fn update_usage(&mut self, usage: &Value) -> Option<Usage> {
        usage.as_object()?;
        // Each frame reports a snapshot for this invocation, not an increment.
        self.usage.input = usage["prompt_tokens"].as_u64().unwrap_or(self.usage.input);
        self.usage.output = usage["completion_tokens"]
            .as_u64()
            .unwrap_or(self.usage.output);
        self.usage.cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
            .unwrap_or(self.usage.cached);
        if let Some(count) = usage["completion_tokens_details"]["reasoning_tokens"].as_u64() {
            self.usage.reasoning = count;
            self.reasoning_reported = true;
        }
        self.usage.cost = usage["cost"].as_f64().or(self.usage.cost);
        Some(self.usage)
    }

    fn content(&mut self, delta: &Value, out: &mut Vec<Delta>) {
        let mut reasoning = nonempty(&delta["reasoning_content"])
            .or_else(|| nonempty(&delta["reasoning"]))
            .unwrap_or_default()
            .to_owned();
        if let Some(details) = delta["reasoning_details"].as_array() {
            let fallback = reasoning.is_empty();
            for detail in details.iter().filter(|part| part.is_object()) {
                if fallback {
                    let text = match detail["type"].as_str() {
                        Some("reasoning.text") => detail["text"].as_str(),
                        Some("reasoning.summary") => detail["summary"].as_str(),
                        _ => None,
                    };
                    reasoning.push_str(text.unwrap_or_default());
                }
                reasoning::merge(&mut self.details, detail);
            }
        }
        self.structured |= !reasoning.is_empty() || !self.details.is_empty();
        // Inline thoughts are for display only, even if a later chunk starts a native channel.
        if !self.router || self.details.is_empty() {
            self.native.push_str(&reasoning);
        }
        let content = delta["content"].as_str().unwrap_or_default();
        let (inline, text) = self.inline.feed(content, self.structured, self.done);
        reasoning.push_str(&inline);
        if self.router && (!self.redaction_prefix.is_empty() || reasoning.contains('[')) {
            const REDACTED: &str = "[REDACTED]";
            reasoning.insert_str(0, &self.redaction_prefix);
            reasoning = reasoning.replace(REDACTED, "");
            let keep = if self.done {
                0
            } else {
                reasoning::trailing_prefix(&reasoning, REDACTED)
            };
            self.redaction_prefix = reasoning.split_off(reasoning.len() - keep);
        }
        if !reasoning.is_empty() {
            self.thinking.push_str(&reasoning);
            out.push(Delta::Thinking(reasoning));
        }
        if !text.is_empty() {
            self.text.push_str(&text);
            out.push(Delta::Text(text));
        }
    }

    pub fn finish(self) -> Result<Completion, String> {
        if !self.done && !self.rejected() {
            return Err("聊天流中断，缺少 [DONE] 结束帧".into());
        }
        let reason = self.reason.ok_or("聊天流缺少 finish_reason")?;
        let truncated = match reason.as_str() {
            "length" | "max_tokens" => true,
            "tool_calls" if self.calls.is_empty() => return Err("供应商没有返回工具调用".into()),
            "stop" | "tool_calls" => false,
            "error" => return Err("供应商返回 finish_reason=error，生成异常结束".into()),
            "content_filter" | "safety" | "recitation" => {
                return Err("供应商因内容过滤而中止回复".into());
            }
            _ => return Err("聊天流的结束原因无法识别".into()),
        };
        let mut calls = Vec::new();
        let mut ids = HashSet::new();
        let mut raw_calls = Vec::new();
        if !truncated {
            for call in self.calls.into_values() {
                if call.id.trim().is_empty()
                    || call.name.trim().is_empty()
                    || !ids.insert(call.id.clone())
                {
                    return Err("工具调用缺少标识、名称或有重复标识".into());
                }
                let arguments = serde_json::from_str::<Value>(&call.arguments)
                    .ok()
                    .filter(Value::is_object)
                    .ok_or("工具参数不是完整的 JSON 对象")?;
                raw_calls.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}));
                calls.push(ToolCall {
                    id: call.id,
                    name: call.name,
                    arguments,
                });
            }
        }
        let mut raw = json!({"role":"assistant","content":self.text});
        if !calls.is_empty() {
            raw["tool_calls"] = Value::Array(raw_calls);
        }
        if self.router && !self.details.is_empty() {
            raw["reasoning_details"] = Value::Array(self.details);
        } else if !self.native.is_empty() {
            if self.router {
                let native = self.native.replace("[REDACTED]", "");
                if !native.is_empty() {
                    raw["reasoning"] = Value::String(native);
                }
            } else {
                raw["reasoning_content"] = Value::String(self.native);
            }
        }
        Ok(Completion {
            text: self.text,
            thinking: self.thinking,
            calls,
            usage: self.usage,
            reasoning_reported: self.reasoning_reported,
            finish_reason: reason,
            truncated,
            raw,
        })
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}
