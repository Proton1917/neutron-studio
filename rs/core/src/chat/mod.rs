//! Chat Completions, OpenRouter and DeepSeek share transport but differ in replay and parameters.
mod reasoning;
mod stream;
#[cfg(test)]
mod tests;

pub use stream::Decoder;

use crate::model::{ModelConfig, Protocol, Request, Role, Turn, WireRequest};
use serde_json::{Value, json};

fn is_openrouter(model: &ModelConfig) -> bool {
    model.protocol == Protocol::OpenRouter
}

pub fn openrouter_headers() -> Vec<(String, String)> {
    [
        (
            "HTTP-Referer",
            "https://github.com/Proton1917/neutron-studio",
        ),
        ("X-Title", "Neutron Studio"),
        ("X-OpenRouter-Title", "Neutron Studio"),
        ("X-OpenRouter-App-Visibility", "hidden"),
    ]
    .map(|(k, v)| (k.into(), v.into()))
    .into()
}

pub fn apply_provider(body: &mut Value, model: &ModelConfig) -> Result<(), String> {
    if is_openrouter(model)
        && let Some(provider) = &model.provider
    {
        crate::settings::validate_provider(provider)?;
        body["provider"] = provider.clone();
    }
    Ok(())
}

pub fn output_limit(model: &ModelConfig) -> Option<u64> {
    if model.max_tokens.is_some() {
        return model.max_tokens;
    }
    match (model.protocol, model.model.as_str()) {
        (
            Protocol::DeepSeek,
            "deepseek-flash"
            | "deepseek-v4-1-flash"
            | "deepseek-v4.1-flash"
            | "deepseek-v4-flash"
            | "deepseek-v4-flash-vision-exp",
        ) => Some(393_216),
        (Protocol::DeepSeek, "deepseek-v4-pro") => Some(384_000),
        (Protocol::OpenRouter, "deepseek/deepseek-v4.1-flash-1214") => {
            // Other pinned providers advertise different limits. Defer to them.
            let route = model.provider.as_ref().unwrap_or(&Value::Null);
            let deepseek = |v: &Value| {
                v.as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case("deepseek"))
            };
            let ignored = route["ignore"]
                .as_array()
                .is_some_and(|list| list.iter().any(deepseek));
            let pinned = route["only"]
                .as_array()
                .filter(|list| !list.is_empty())
                .or_else(|| route["order"].as_array());
            (!ignored && pinned.is_none_or(|list| list.iter().all(deepseek))).then_some(393_216)
        }
        _ => None,
    }
}

fn user_content(turn: &Turn, model: &ModelConfig) -> Result<Value, String> {
    if turn.attachments.is_empty() {
        return Ok(json!(turn.text));
    }
    crate::attachments::validate_model(model, &turn.attachments)?;
    let mut parts = Vec::new();
    if !turn.text.is_empty() {
        parts.push(json!({"type":"text","text":turn.text}));
    }
    for file in &turn.attachments {
        let mime = file.mime.as_str();
        let part = if mime.starts_with("image/") {
            json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{}",file.data)}})
        } else if mime == "application/pdf" {
            json!({"type":"file","file":{"filename":file.name,"file_data":format!("data:application/pdf;base64,{}",file.data)}})
        } else {
            json!({"type":"text","text":format!("{}\n{}",file.name,file.data)})
        };
        parts.push(part);
    }
    Ok(Value::Array(parts))
}

fn messages(req: &Request) -> Result<Vec<Value>, String> {
    let mut messages = Vec::new();
    if !req.system.is_empty() {
        messages.push(json!({"role":"system","content":req.system}));
    }
    for turn in &req.turns {
        if turn.role == Role::User {
            messages.push(json!({"role":"user","content":user_content(turn, &req.model)?}));
            continue;
        }
        let mut assistant = json!({"role":"assistant","content":turn.text});
        // The engine discards raw fields on a route change. Never replay display-only thinking.
        if is_openrouter(&req.model) {
            for key in ["reasoning_details", "reasoning"] {
                if !turn.raw[key].is_null() {
                    assistant[key] = turn.raw[key].clone();
                }
            }
        } else if !turn.raw["reasoning_content"].is_null() {
            assistant["reasoning_content"] = turn.raw["reasoning_content"].clone();
        }
        if !turn.calls.is_empty() {
            let mut calls = Vec::new();
            for call in &turn.calls {
                let args = turn.raw["tool_calls"]
                    .as_array()
                    .and_then(|a| {
                        a.iter()
                            .find(|c| c["id"] == call.id && c["function"]["name"] == call.name)
                    })
                    .and_then(|c| c["function"]["arguments"].as_str())
                    .filter(|a| {
                        serde_json::from_str::<Value>(a).ok().as_ref() == Some(&call.arguments)
                    })
                    .map(str::to_owned)
                    .unwrap_or_else(|| call.arguments.to_string());
                calls.push(json!({"type":"function","id":call.id,"function":{"name":call.name,"arguments":args}}));
            }
            assistant["tool_calls"] = Value::Array(calls);
        }
        messages.push(assistant);
        if turn.results.len() != turn.calls.len() {
            return Err("工具结果尚未齐全，无法继续生成".into());
        }
        for call in &turn.calls {
            let result = turn
                .results
                .iter()
                .find(|r| r.id == call.id && r.name == call.name)
                .ok_or("工具调用与结果不匹配")?;
            messages.push(json!({"role":"tool","tool_call_id":result.id,"content":result.content}));
        }
    }
    Ok(messages)
}

pub fn build(req: &Request, key: &str) -> Result<WireRequest, String> {
    let model = &req.model;
    let mut body = json!({
        "model":model.model,"messages":messages(req)?,
        "stream":!req.non_streaming
    });
    if !req.non_streaming {
        body["stream_options"] = json!({"include_usage":true});
    }
    if model.tools && !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| json!({"type":"function","function":t}))
                .collect(),
        );
    }
    if let Some(temp) = model.temperature
        && (!is_openrouter(model) || crate::responses::supports_temperature(model))
        && (model.protocol != Protocol::DeepSeek || model.effort.as_deref() == Some("none"))
    {
        body["temperature"] = json!(temp);
    }
    if let Some(cap) = output_limit(model) {
        let modern_openai = model.protocol == Protocol::Chat
            && ["gpt-5", "gpt-6", "o1", "o3", "o4"]
                .iter()
                .any(|p| model.model.starts_with(p));
        let field = if modern_openai {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[field] = json!(cap);
    }
    if let Some(effort) = model.effort.as_deref().filter(|s| !s.is_empty()) {
        match model.protocol {
            Protocol::OpenRouter if effort == "pro" => {
                crate::responses::apply_pro(model, &mut body)?
            }
            _ if effort == "pro" => {
                return Err("当前聊天接口不支持此模型的 Pro 模式，请检查模型及协议".into());
            }
            Protocol::OpenRouter => {
                let effort = if effort == "auto" { "medium" } else { effort };
                body["reasoning"] = json!({"effort":effort});
            }
            Protocol::DeepSeek if effort == "none" => body["thinking"] = json!({"type":"disabled"}),
            Protocol::DeepSeek => {
                let effort = match effort {
                    "minimal" => "low",
                    "auto" | "medium" | "xhigh" => "high",
                    "ultra" => "max",
                    value => value,
                };
                body["thinking"] = json!({"type":"enabled"});
                body["reasoning_effort"] = json!(effort);
            }
            _ if effort != "auto" => body["reasoning_effort"] = json!(effort),
            _ => (),
        }
    }
    apply_provider(&mut body, model)?;
    let mut headers = if is_openrouter(model) {
        openrouter_headers()
    } else {
        Vec::new()
    };
    if !key.is_empty() {
        headers.push(("Authorization".into(), format!("Bearer {key}")));
    }
    let base = model.endpoint.trim_end_matches('/');
    let url = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    };
    Ok(WireRequest { url, headers, body })
}
