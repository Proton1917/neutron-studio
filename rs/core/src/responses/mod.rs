//! Stateless Responses requests, including GPT-6.3 Astra's provider-managed clock.
mod stream;
pub use stream::Decoder;

use crate::model::{Message, ModelConfig, Protocol, Request, Role, Turn, WireRequest};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

pub fn is_persistent(model: &ModelConfig) -> bool {
    model.effort.as_deref() == Some("pro")
        && matches!(
            (model.protocol, model.model.as_str()),
            (
                Protocol::Responses,
                "gpt-6.3-astra" | "openai/gpt-6.3-astra"
            ) | (Protocol::OpenRouter, "openai/gpt-6.3-astra")
        )
}

pub fn supports_temperature(model: &ModelConfig) -> bool {
    !matches!(
        model.model.strip_prefix("openai/").unwrap_or(&model.model),
        "gpt-6.3-astra"
            | "gpt-6.2-astra"
            | "gpt-6.2-sol"
            | "gpt-6.1-sol"
            | "gpt-6.1-terra"
            | "gpt-6-astra"
    )
}

fn persistent_settings() -> Value {
    json!({"experimental":{"persistent":{"deadline":"24h"}}})
}

fn renewal() -> Value {
    json!({"type":"configuration_update","reasoning":persistent_settings()})
}

fn raw_items(raw: &Value) -> Option<&Vec<Value>> {
    raw.as_array().or_else(|| raw["output"].as_array())
}

/// HTTP and SSE errors may report expiry before the local clock reaches the UTC cutoff.
pub(crate) fn mark_expired(answer: &mut Message) {
    if let Some(turn) = answer
        .rounds
        .iter_mut()
        .rev()
        .find(|turn| raw_items(&turn.raw).is_some())
    {
        if turn.raw.is_array() {
            let output = turn.raw.take();
            turn.raw["output"] = output;
        }
        turn.raw["expired"] = Value::Bool(true);
    }
}

fn saved_tools(req: &Request) -> Option<&Vec<Value>> {
    req.turns
        .iter()
        .rev()
        .take_while(|turn| turn.role == Role::Assistant)
        .find_map(|turn| turn.raw["tools"].as_array())
}

fn deadline(req: &Request) -> Option<String> {
    req.turns
        .iter()
        .rev()
        .take_while(|t| t.role == Role::Assistant)
        .filter_map(|t| raw_items(&t.raw))
        .flat_map(|items| items.iter().rev())
        .find(|item| item["type"] == "reasoning_deadline")
        .and_then(|item| item["deadline"].as_str())
        .map(str::to_owned)
}

fn expired(req: &Request) -> bool {
    req.turns
        .iter()
        .rev()
        .take_while(|t| t.role == Role::Assistant)
        .find(|t| !t.raw.is_null())
        .is_some_and(|t| t.raw["expired"] == true)
        || deadline(req)
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .is_some_and(|d| d <= Utc::now())
}

pub(crate) fn requires_renewal(req: &Request) -> bool {
    is_persistent(&req.model) && !req.continuation && expired(req)
}

// Stateless requests must replay the manual continuation before its output on later tool rounds.
fn continuation_input(req: &Request) -> Option<Value> {
    if !req.continuation {
        return None;
    }
    if expired(req) {
        return Some(renewal());
    }
    let turn = req.turns.last()?;
    if turn.role != Role::Assistant
        || !turn.calls.is_empty()
        || raw_items(&turn.raw).is_some_and(|items| {
            items.iter().any(|item| {
                matches!(
                    item["type"].as_str(),
                    Some("function_call" | "custom_tool_call")
                )
            })
        })
    {
        return None;
    }
    let text = if turn.text.trim().is_empty() {
        "请继续回答原问题，给出最终正文。"
    } else {
        "请从已保存的正文结尾继续回答，不要重复已有内容。"
    };
    Some(json!({"type":"message","role":"user","content":text}))
}

fn user_content(turn: &Turn, model: &ModelConfig) -> Result<Value, String> {
    let mut parts = vec![];
    if !turn.text.is_empty() {
        parts.push(json!({"type":"input_text","text":turn.text}));
    }
    for file in &turn.attachments {
        let mime = file.mime.as_str();
        let data_url = || format!("data:{mime};base64,{}", file.data);
        let part = match mime {
            "image/jpeg" | "image/png" | "image/gif" | "image/webp" if model.vision => {
                json!({"type":"input_image","image_url":data_url()})
            }
            "application/pdf" if model.pdf => {
                json!({"type":"input_file","filename":file.name,"file_data":data_url()})
            }
            t if t.starts_with("text/") || matches!(t, "application/json" | "application/xml") => {
                json!({"type":"input_text","text":format!("{}\n{}",file.name,file.data)})
            }
            _ => {
                return Err(format!(
                    "当前 Responses 模型不支持附件「{}」的格式 {mime}",
                    file.name
                ));
            }
        };
        parts.push(part);
    }
    Ok(json!({"role":"user","content":parts}))
}

fn assistant(input: &mut Vec<Value>, turn: &Turn) -> Result<(), String> {
    if let Some(continuation) = turn.raw.get("continuation") {
        input.push(continuation.clone());
    }
    let start = input.len();
    if let Some(items) = raw_items(&turn.raw).filter(|items| !items.is_empty()) {
        input.extend_from_slice(items);
        // A gateway can return the final text only as deltas, without a message in output.
        if !turn.text.is_empty()
            && !items.iter().any(|item| {
                item["type"] == "message"
                    && item["phase"] != "commentary"
                    && item["content"]
                        .as_array()
                        .is_some_and(|parts| !parts.is_empty())
            })
        {
            input.push(json!({"role":"assistant","content":turn.text}));
        }
    } else {
        if !turn.text.is_empty() {
            input.push(json!({"role":"assistant","content":turn.text}));
        }
        for call in &turn.calls {
            input.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments.to_string()}));
        }
    }
    let interrupted = turn.calls.is_empty()
        && turn.results.is_empty()
        && (turn.raw["incomplete"] == true || turn.raw["expired"] == true);
    let mut results = Vec::new();
    for item in &input[start..] {
        let kind = match item["type"].as_str() {
            Some("function_call") => "function_call_output",
            Some("custom_tool_call") => "custom_tool_call_output",
            _ => continue,
        };
        let id = &item["call_id"];
        if id.as_str().is_none_or(|s| s.trim().is_empty())
            || results.iter().any(|v: &Value| v["call_id"] == *id)
        {
            return Err("Responses 的工具调用 ID 缺失或重复，无法安全继续，请重新生成".into());
        }
        // Preserve the provider's partial item. No approval or execution was possible.
        if interrupted {
            results.push(json!({"type":kind,"call_id":id,"output":"本轮生成中断，工具未执行。需要时请重新发起完整调用。"}));
            continue;
        }
        let result = turn
            .results
            .iter()
            .find(|r| *id == r.id && item["name"] == r.name)
            .ok_or("Responses 缺少与调用 ID 和工具名匹配的工具结果，无法继续")?;
        if kind == "function_call_output" {
            let args = item["arguments"]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            if !turn.calls.iter().any(|c| {
                c.id == result.id && c.name == result.name && Some(&c.arguments) == args.as_ref()
            }) {
                return Err("Responses 原始工具参数与已保存结果不匹配".into());
            }
        }
        results.push(json!({"type":kind,"call_id":id,"output":result.content}));
    }
    if !interrupted && (results.len() != turn.results.len() || results.len() != turn.calls.len()) {
        return Err("Responses 工具结果与调用数量不匹配".into());
    }
    input.extend(results);
    Ok(())
}

/// Both OpenRouter Chat and native Responses expose these non-persistent Pro modes.
pub fn apply_pro(model: &ModelConfig, body: &mut Value) -> Result<(), String> {
    let router = model.protocol == Protocol::OpenRouter;
    let slug = match (router, model.model.strip_prefix("openai/")) {
        (_, Some(slug)) => slug,
        (false, None) => model.model.as_str(),
        (true, None) => return Err("此 OpenRouter 模型不支持原生 Pro 档位".into()),
    };
    match slug {
        "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna" | "gpt-6-astra" | "gpt-6-sol"
        | "gpt-6-luna" | "gpt-6.1-sol" | "gpt-6.1-terra" | "gpt-6.2-astra" | "gpt-6.2-sol" => {
            body["reasoning"] = json!({"mode":"pro","effort":"high"})
        }
        "gpt-5.6" if !router => body["reasoning"] = json!({"mode":"pro","effort":"high"}),
        "gpt-6.3-astra" => return Err("GPT-6.3 Astra Pro 需要通过 Responses 使用持续推理".into()),
        _ if matches!(
            slug.strip_suffix("-pro").unwrap_or(slug),
            "o3" | "gpt-5" | "gpt-5.2" | "gpt-5.4" | "gpt-5.5"
        ) =>
        {
            if !slug.ends_with("-pro") {
                body["model"] = json!(format!("{}-pro", model.model));
            }
            body["reasoning"] = json!({"effort":"high"});
        }
        _ => return Err("此模型不支持原生 Pro 档位".into()),
    }
    Ok(())
}

fn reasoning(model: &ModelConfig, body: &mut Value) -> Result<(), String> {
    let slug = model.model.strip_prefix("openai/").unwrap_or(&model.model);
    if is_persistent(model) {
        body["reasoning"] = persistent_settings();
        body["reasoning"]["summary"] = json!("auto");
    } else if model.effort.as_deref() == Some("pro") {
        apply_pro(model, body)?;
        body["reasoning"]["summary"] = json!("auto");
    } else if let Some(effort) = model.effort.as_deref().filter(|s| !s.is_empty()) {
        body["reasoning"] = json!({"effort":effort});
        if effort != "none" {
            body["reasoning"]["summary"] = json!("auto");
        }
    }
    if model.protocol != Protocol::Xai
        && (body.get("reasoning").is_some()
            || slug.starts_with("gpt-5")
            || slug.starts_with("gpt-6")
            || slug.starts_with("o3")
            || slug.starts_with("o4"))
    {
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    Ok(())
}

fn request_tools(req: &Request, persistent: bool) -> Vec<Value> {
    if persistent && let Some(tools) = saved_tools(req) {
        return tools.clone();
    }
    let mut tools: Vec<_> = req
        .tools
        .iter()
        .filter(|_| req.model.tools)
        .map(|t| {
            json!({
                "type":"function", "name":t.name, "description":t.description,
                "parameters":t.parameters, "strict":false
            })
        })
        .collect();
    crate::provider::web::responses(&req.model, &mut tools);
    if persistent {
        tools.push(json!({"type":"clock"}));
    }
    tools
}

pub fn build(req: &Request, key: &str) -> Result<WireRequest, String> {
    let model = &req.model;
    let persistent = is_persistent(model);
    let mut input = vec![];
    for turn in &req.turns {
        match turn.role {
            Role::User => input.push(user_content(turn, model)?),
            Role::Assistant => assistant(&mut input, turn)?,
        }
    }
    let tools = request_tools(req, persistent);
    if persistent {
        if requires_renewal(req) {
            return Err("Astra 持续推理已到期，点击继续生成可续期 24 小时".into());
        }
        input.extend(continuation_input(req));
    }
    let mut body = json!({"model":model.model,"stream":!req.non_streaming,"store":false});
    body["input"] = Value::Array(input);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if !req.system.is_empty() {
        body["instructions"] = json!(req.system);
    }
    if let Some(max) = model.max_tokens {
        body["max_output_tokens"] = json!(max);
    }
    if let Some(t) = model.temperature
        && supports_temperature(model)
    {
        body["temperature"] = json!(t);
    }
    reasoning(model, &mut body)?;
    let mut headers = Vec::new();
    if !key.is_empty() {
        headers.push(("Authorization".into(), format!("Bearer {key}")));
    }
    if model.protocol == Protocol::OpenRouter {
        headers.extend(crate::chat::openrouter_headers());
        crate::chat::apply_provider(&mut body, model)?;
    }
    let root = model.endpoint.trim_end_matches('/');
    let url = if root.ends_with("/responses") {
        root.to_owned()
    } else {
        format!(
            "{}/responses",
            root.strip_suffix("/chat/completions").unwrap_or(root)
        )
    };
    Ok(WireRequest { url, headers, body })
}

#[cfg(test)]
mod tests;
