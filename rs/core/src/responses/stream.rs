use crate::model::{Completion, Delta, Request, ToolCall, Usage};
use crate::transport::SseFrame;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{continuation_input, deadline, is_persistent};

pub struct Decoder {
    items: BTreeMap<usize, Value>,
    pending_calls: HashSet<usize>,
    // Delta, done and final output can all contain the same text.
    parts: HashMap<(usize, usize, &'static str), String>,
    text: String,
    thinking: String,
    usage: Usage,
    reasoning_reported: bool,
    error_usage: Option<Usage>,
    deadline_exceeded: bool,
    read_usage: fn(&Value) -> Usage,
    reason: Option<String>,
    incomplete: bool,
    persistent: bool,
    prior_deadline: Option<String>,
    continuation: Option<Value>,
    initial_tools: Option<Vec<Value>>,
}

fn usage(u: &Value) -> Usage {
    Usage {
        input: u["input_tokens"].as_u64().unwrap_or_default(),
        output: u["output_tokens"].as_u64().unwrap_or_default(),
        cached: u["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or_default(),
        reasoning: u["output_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .unwrap_or_default(),
        cache_written: None,
        cost: u["cost"].as_f64(),
    }
}

fn tool_call(item: &Value) -> Result<ToolCall, String> {
    let field = |name: &str| {
        item[name]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("Responses 工具调用缺少 {name}"))
    };
    let arguments: Value = serde_json::from_str(field("arguments")?)
        .map_err(|_| "Responses 工具参数不是完整的 JSON")?;
    if !arguments.is_object() {
        return Err("Responses 工具参数必须是 JSON 对象".into());
    }
    Ok(ToolCall {
        id: field("call_id")?.into(),
        name: field("name")?.into(),
        arguments,
    })
}

fn utc_time(value: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .filter(|t| t.offset().local_minus_utc() == 0)
}

fn validate_clock(items: &BTreeMap<usize, Value>) -> Result<(), String> {
    let mut clocks = HashMap::new();
    for item in items.values() {
        let id = item["call_id"].as_str().unwrap_or_default();
        match item["type"].as_str() {
            Some("current_time_reminder") => {
                if item["current_time"].as_str().and_then(utc_time).is_none() {
                    return Err(
                        "Astra 时钟提醒缺少有效的 UTC 时间，请检查供应商的 clock 支持".into(),
                    );
                }
            }
            Some("clock_call") => {
                if id.trim().is_empty() || clocks.insert(id, false).is_some() {
                    return Err("Astra 托管时钟 clock 的调用 ID 缺失或重复，请检查供应商".into());
                }
            }
            Some("clock_call_output") => {
                if clocks.insert(id, true) != Some(false) {
                    return Err("Astra 托管时钟 clock 与结果的调用 ID 不匹配，请检查供应商".into());
                }
                if item["output"].as_str().and_then(utc_time).is_none() {
                    return Err(
                        "Astra 时钟结果缺少有效的 UTC 时间，请检查供应商的 clock 支持".into(),
                    );
                }
            }
            _ => {}
        }
    }
    if clocks.values().any(|paired| !paired) {
        return Err("Astra 托管时钟 clock 缺少服务端结果，请检查供应商".into());
    }
    if items.values().any(|item| {
        item["type"] == "function_call"
            && item["call_id"]
                .as_str()
                .is_some_and(|id| clocks.contains_key(id))
    }) {
        return Err("Astra 托管时钟与本地工具的调用 ID 重复，已阻止执行，请重新生成".into());
    }
    Ok(())
}

impl Decoder {
    pub fn new(req: &Request) -> Self {
        let persistent = is_persistent(&req.model);
        Self {
            items: BTreeMap::new(),
            pending_calls: HashSet::new(),
            parts: HashMap::new(),
            text: String::new(),
            thinking: String::new(),
            usage: Usage::default(),
            reasoning_reported: false,
            error_usage: None,
            deadline_exceeded: false,
            read_usage: usage,
            reason: None,
            incomplete: false,
            persistent,
            continuation: if persistent {
                continuation_input(req)
            } else {
                None
            },
            initial_tools: (persistent && super::saved_tools(req).is_none())
                .then(|| super::request_tools(req, true)),
            prior_deadline: if persistent { deadline(req) } else { None },
        }
    }

    pub fn with_usage(mut self, read: fn(&Value) -> Usage) -> Self {
        self.read_usage = read;
        self
    }

    pub(crate) fn take_error_usage(&mut self) -> Option<Usage> {
        self.error_usage.take()
    }

    pub(crate) fn deadline_exceeded(&self) -> bool {
        self.deadline_exceeded
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.reason.is_some()
    }

    fn part(
        &mut self,
        key: (usize, usize, &'static str),
        value: &str,
        full: bool,
        out: &mut Vec<Delta>,
    ) -> Result<(), String> {
        let seen = self.parts.entry(key).or_default();
        let suffix = if full {
            value
                .strip_prefix(seen.as_str())
                .ok_or("Responses 完整内容与流式增量不一致")?
        } else {
            value
        };
        if suffix.is_empty() {
            return Ok(());
        }
        seen.push_str(suffix);
        if key.2 == "arguments" {
            out.push(Delta::Tool {
                index: key.0,
                id: None,
                name: None,
                arguments: suffix.into(),
            });
        } else if key.2 == "text"
            && self
                .items
                .get(&key.0)
                .is_none_or(|item| item["phase"] != "commentary")
        {
            self.text.push_str(suffix);
            out.push(Delta::Text(suffix.into()));
        } else {
            self.thinking.push_str(suffix);
            out.push(Delta::Thinking(suffix.into()));
        }
        Ok(())
    }

    fn item(&mut self, index: usize, item: &Value, out: &mut Vec<Delta>) -> Result<(), String> {
        let previous = self.items.insert(index, item.clone());
        match item["type"].as_str() {
            Some("function_call") => {
                if let Some(old) = previous {
                    if old["call_id"] != item["call_id"] || old["name"] != item["name"] {
                        return Err("Responses 工具调用标识发生变化".into());
                    }
                } else {
                    out.push(Delta::Tool {
                        index,
                        id: item["call_id"].as_str().map(String::from),
                        name: item["name"].as_str().map(String::from),
                        arguments: String::new(),
                    });
                }
                if let Some(args) = item["arguments"].as_str() {
                    self.part((index, 0, "arguments"), args, true, out)?;
                }
            }
            Some("message" | "reasoning") => {
                // Some gateways send the phase only when opening the message.
                if item["type"] == "message"
                    && item["phase"].is_null()
                    && let Some(old) = previous
                    && old["id"] == item["id"]
                    && old["phase"].is_string()
                {
                    self.items.get_mut(&index).unwrap()["phase"] = old["phase"].clone();
                }
                for section in ["summary", "content"] {
                    if let Some(parts) = item[section].as_array() {
                        for (i, part) in parts.iter().enumerate() {
                            let kind = match part["type"].as_str() {
                                Some("summary_text") => "summary",
                                Some("reasoning_text") => "reasoning",
                                Some("output_text" | "refusal") => "text",
                                _ => continue,
                            };
                            if let Some(s) =
                                part["text"].as_str().or_else(|| part["refusal"].as_str())
                            {
                                self.part((index, i, kind), s, true, out)?;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn push(&mut self, frame: SseFrame) -> Result<Vec<Delta>, String> {
        let data = frame.data.trim();
        if self.is_terminal() || data == "[DONE]" || data.is_empty() {
            return Ok(Vec::new());
        }
        let e: Value = serde_json::from_str(data).map_err(|_| "Responses 流中包含无效 JSON")?;
        self.read_event(&e, frame.event.as_deref())
    }

    pub(crate) fn load_message(&mut self, body: Value) -> Result<Vec<Delta>, String> {
        let event = match body["status"].as_str() {
            Some("completed") => "response.completed",
            Some("incomplete") => "response.incomplete",
            _ => "response.failed",
        };
        self.read_event(&serde_json::json!({"response":body}), Some(event))
    }

    fn read_event(&mut self, e: &Value, name: Option<&str>) -> Result<Vec<Delta>, String> {
        let mut out = Vec::new();
        let event = e["type"].as_str().or(name).unwrap_or("");
        let r = &e["response"];
        let cancelled = event == "response.cancelled" || r["status"] == "cancelled";
        let raw_usage = [&r["usage"], &e["usage"]]
            .into_iter()
            .find(|usage| usage.is_object());
        let receipt = || raw_usage.map(self.read_usage);
        if cancelled
            || matches!(event, "response.failed" | "error" | "response.error")
            || name == Some("error")
            || r["status"] == "failed"
            || !r["error"].is_null()
            || !e["error"].is_null()
        {
            self.error_usage = receipt();
            if cancelled {
                return Err("供应商已取消 Responses 请求".into());
            }
            // Providers may echo the Authorization header in an error message.
            let error = [&r["error"], &e["error"], e]
                .into_iter()
                .find(|v| !v.is_null())
                .unwrap_or(e);
            let detail = match error["code"].as_str() {
                Some("context_length_exceeded") => "输入超出上下文上限，请缩短对话或调低输出上限",
                Some("invalid_api_key") => "API 密钥无效，请检查当前供应商的密钥",
                Some("rate_limit_exceeded") => "已达到供应商速率上限，请稍后重试",
                Some("insufficient_quota") => "供应商余额或配额不足，请检查用量和账户余额",
                Some("model_not_found") => "未找到模型，请检查模型 ID 和访问权限",
                Some("server_error") => "服务暂时不可用，请稍后重试",
                Some("reasoning_deadline_exceeded") if self.persistent => {
                    self.deadline_exceeded = true;
                    "Astra 持续推理已到期，请点击继续生成以续期 24 小时"
                }
                _ if self.persistent
                    && error["param"].as_str().is_some_and(|p| {
                        p.starts_with("reasoning.experimental") || p.starts_with("tools")
                    }) =>
                {
                    "请确认该端点支持 Astra 持续推理 persistent 和托管时钟 clock"
                }
                Some("unsupported_parameter" | "unsupported_value") => {
                    return Err(crate::transport::stream_error(error));
                }
                _ if error["code"].is_number()
                    || error["code"]
                        .as_str()
                        .is_some_and(|s| s.parse::<u16>().is_ok()) =>
                {
                    return Err(crate::transport::stream_error(error));
                }
                _ if self.persistent => "请确认供应商支持持续推理 persistent 和托管时钟 clock",
                _ => "请检查模型、参数及访问权限",
            };
            return Err(format!("Responses 请求失败，{detail}"));
        }
        let index = e["output_index"].as_u64().unwrap_or_default() as usize;
        match event {
            "response.output_item.added" | "response.output_item.done" => {
                if e["item"]["type"] == "function_call" {
                    if event == "response.output_item.added" {
                        self.pending_calls.insert(index);
                    } else {
                        self.pending_calls.remove(&index);
                    }
                }
                self.item(index, &e["item"], &mut out)?
            }
            "response.output_text.delta"
            | "response.output_text.done"
            | "response.refusal.delta"
            | "response.refusal.done"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_text.delta"
            | "response.reasoning_text.done"
            | "response.function_call_arguments.delta"
            | "response.function_call_arguments.done" => {
                let (kind, field, sub) = match event.split('.').nth(1) {
                    Some("reasoning_summary_text") => ("summary", "text", "summary_index"),
                    Some("reasoning_text") => ("reasoning", "text", "content_index"),
                    Some("refusal") => ("text", "refusal", "content_index"),
                    Some("function_call_arguments") => ("arguments", "arguments", "content_index"),
                    _ => ("text", "text", "content_index"),
                };
                let full = event.ends_with(".done");
                let value = e[if full { field } else { "delta" }]
                    .as_str()
                    .ok_or("Responses 事件缺少内容")?;
                self.part(
                    (index, e[sub].as_u64().unwrap_or_default() as usize, kind),
                    value,
                    full,
                    &mut out,
                )?;
            }
            "response.completed" | "response.incomplete" => {
                // Keep usage even if validating the terminal items below rejects this response.
                self.error_usage = receipt();
                if !r.is_object() {
                    return Err("Responses 结束事件缺少响应对象".into());
                }
                if !r["status"].is_null()
                    && !matches!(r["status"].as_str(), Some("completed" | "incomplete"))
                {
                    return Err("Responses 结束事件的状态无效，工具未执行".into());
                }
                if let Some(items) = r["output"].as_array() {
                    self.pending_calls.clear();
                    // A call missing from the authoritative final output must never execute.
                    self.items.retain(|index, item| {
                        *index < items.len() || item["type"] == "reasoning_deadline"
                    });
                    for (i, item) in items.iter().enumerate() {
                        self.item(i, item, &mut out)?;
                    }
                } else if r.get("output").is_some() {
                    return Err(
                        "Responses 结束事件的 output 格式无效，工具未执行，请检查接口兼容性".into(),
                    );
                }
                if let Some(usage) = self.error_usage.take() {
                    self.usage = usage;
                    self.reasoning_reported = raw_usage.is_some_and(|u| {
                        u["output_tokens_details"]["reasoning_tokens"].is_u64()
                            || u["completion_tokens_details"]["reasoning_tokens"].is_u64()
                    });
                    out.push(Delta::Usage(usage));
                }
                let reason = r["incomplete_details"]["reason"].as_str();
                self.incomplete = event == "response.incomplete"
                    || r["status"] == "incomplete"
                    || reason.is_some();
                self.reason = Some(
                    reason
                        .unwrap_or(if self.incomplete {
                            "incomplete"
                        } else {
                            "completed"
                        })
                        .into(),
                );
            }
            _ => {}
        }
        Ok(out)
    }

    pub fn finish(self) -> Result<Completion, String> {
        let mut reason = self.reason.ok_or("Responses 流中断，缺少结束事件")?;
        if self.persistent && reason != "reasoning_deadline_exceeded" {
            let renewed = self
                .continuation
                .as_ref()
                .is_some_and(|v| v["type"] == "configuration_update");
            let previous = self.prior_deadline.as_deref();
            let timing = self
                .items
                .values()
                .rev()
                .find(|item| item["type"] == "reasoning_deadline");
            let time = match timing {
                Some(item) => item["deadline"].as_str(),
                None if renewed => None,
                None => previous,
            }
            .ok_or("未收到 Astra 持续推理截止时间。请确认供应商支持 persistent 和托管时钟 clock")?;
            let cutoff = utc_time(time)
                .ok_or("Astra 截止时间格式无效，请确认供应商返回 RFC 3339 格式的 UTC 时间")?;
            if renewed
                && previous
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|old| cutoff <= old)
            {
                return Err("Astra 续期未返回新的截止时间，请检查供应商是否支持续期".into());
            }
        }
        if self.persistent && !self.incomplete {
            validate_clock(&self.items)?;
        }
        let mut calls = vec![];
        let mut output = vec![];
        for (index, mut item) in self.items {
            if self.incomplete
                && !self.persistent
                && matches!(
                    item["type"].as_str(),
                    Some("function_call" | "custom_tool_call")
                )
            {
                continue;
            }
            if !self.incomplete && item["type"] == "custom_tool_call" {
                return Err("未声明的 Responses 自定义工具调用，无法执行".into());
            }
            if !self.incomplete && item["type"] == "function_call" {
                if self.pending_calls.contains(&index)
                    || item["status"]
                        .as_str()
                        .is_some_and(|status| status != "completed")
                {
                    return Err("Responses 工具调用未完成".into());
                }
                if item["arguments"].as_str().unwrap_or_default().is_empty()
                    && let Some(args) = self.parts.get(&(index, 0, "arguments"))
                {
                    item["arguments"] = Value::String(args.clone());
                }
                let call = tool_call(&item)?;
                if calls.iter().any(|c: &ToolCall| c.id == call.id) {
                    return Err("Responses 返回重复的工具调用 ID".into());
                }
                calls.push(call);
            }
            output.push(item);
        }
        if !calls.is_empty() {
            reason = "tool_calls".into();
        }
        let raw = if self.persistent
            && (self.incomplete || self.initial_tools.is_some() || self.continuation.is_some())
        {
            let mut raw = serde_json::json!({});
            raw["output"] = Value::Array(output);
            if let Some(tools) = self.initial_tools {
                raw["tools"] = Value::Array(tools);
            }
            if let Some(input) = self.continuation {
                raw["continuation"] = input;
            }
            if self.incomplete {
                raw["incomplete"] = Value::Bool(true);
            }
            if reason == "reasoning_deadline_exceeded" {
                raw["expired"] = Value::Bool(true);
            }
            raw
        } else {
            Value::Array(output)
        };
        Ok(Completion {
            text: self.text,
            thinking: self.thinking,
            calls,
            usage: self.usage,
            reasoning_reported: self.reasoning_reported,
            finish_reason: reason,
            truncated: self.incomplete,
            raw,
        })
    }
}
