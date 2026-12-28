//! Anthropic Messages. Provider content blocks are replayed only on their original route.
mod stream;
#[cfg(test)]
mod tests;

use crate::model::{ModelConfig, Request, Role, Turn, WireRequest};
use serde_json::{Value, json};
pub use stream::Decoder;

#[derive(Clone, Copy, PartialEq)]
enum Thinking {
    Budget,
    AdaptiveWithSampling,
    Adaptive,
    AdaptiveByDefault,
    AdaptiveWithBinding,
}

// Match the desktop catalog. Unknown compatible models decide their own cap.
fn capabilities(model: &ModelConfig) -> (Option<u64>, Thinking) {
    use Thinking::*;
    let slug = model
        .model
        .strip_prefix("anthropic/")
        .unwrap_or(&model.model)
        .replace('.', "-");
    let fields = slug.split('-').collect::<Vec<_>>();
    let (limit, mode) = match fields.as_slice() {
        ["claude", "3", "haiku" | "opus" | "sonnet", ..] => (Some(4096), Budget),
        ["claude", "3", "5", ..] => (Some(8192), Budget),
        ["claude", "3", "7", ..] | ["claude", "opus" | "haiku", "4", "5", ..] => {
            (Some(64_000), Budget)
        }
        ["claude", "sonnet" | "opus", "4", "6", ..] => (Some(128_000), AdaptiveWithSampling),
        ["claude", "sonnet" | "opus", "5", "5" | "6", ..]
        | ["claude", "haiku", "5", "5", ..]
        | ["claude", "fable" | "mythos", "5", "1" | "2", ..] => {
            (Some(128_000), AdaptiveWithBinding)
        }
        [
            "claude",
            "sonnet" | "opus" | "haiku" | "fable" | "mythos",
            "5",
            ..,
        ]
        | ["claude", "mythos", "preview"] => (Some(128_000), AdaptiveByDefault),
        ["claude", "sonnet" | "opus", "4", "7" | "8", ..]
        | [
            "claude",
            "sonnet" | "opus" | "haiku" | "fable" | "mythos",
            "latest",
            ..,
        ] => (Some(128_000), Adaptive),
        ["claude", "sonnet", "4", ..] => (Some(64_000), Budget),
        ["claude", "opus", "4", ..] => (Some(32_000), Budget),
        _ => (None, Budget),
    };
    (model.max_tokens.or(limit), mode)
}

pub fn max_tokens(model: &ModelConfig) -> Option<u64> {
    capabilities(model).0
}

fn user_blocks(turn: &Turn, model: &ModelConfig) -> Result<Vec<Value>, String> {
    let mut blocks = vec![];
    if !turn.text.is_empty() {
        blocks.push(json!({"type":"text","text":turn.text}));
    }
    for file in &turn.attachments {
        let kind = match file.mime.as_str() {
            "application/pdf" if model.pdf => "document",
            "image/jpeg" | "image/png" | "image/webp" | "image/gif" if model.vision => "image",
            mime if mime.starts_with("text/")
                || matches!(mime, "application/json" | "application/xml") =>
            {
                blocks.push(json!({"type":"text","text":format!("{}\n{}",file.name,file.data)}));
                continue;
            }
            _ => {
                return Err(format!(
                    "当前 Anthropic 模型不支持附件「{}」的格式",
                    file.name
                ));
            }
        };
        blocks.push(
            json!({"type":kind,"source":{"type":"base64","media_type":file.mime,"data":file.data}}),
        );
    }
    Ok(blocks)
}

fn assistant_blocks(turn: &Turn) -> Vec<Value> {
    if let Some(raw) = turn.raw.as_array().filter(|blocks| !blocks.is_empty()) {
        return raw
            .iter()
            .filter(|b| match b["type"].as_str() {
                Some("thinking") => b["signature"].as_str().is_some_and(|s| !s.is_empty()),
                Some(
                    "redacted_thinking"
                    | "tool_use"
                    | "server_tool_use"
                    | "web_search_tool_result"
                    | "web_fetch_tool_result",
                ) => true,
                Some("text") => b["text"].as_str().is_some_and(|s| !s.is_empty()),
                _ => false,
            })
            .cloned()
            .collect();
    }
    let mut blocks = vec![];
    if !turn.text.is_empty() {
        blocks.push(json!({"type":"text","text":turn.text}));
    }
    blocks.extend(turn.calls.iter().map(|call| {
        json!({
            "type":"tool_use","id":call.id,"name":call.name,"input":call.arguments
        })
    }));
    blocks
}

pub fn build(req: &Request, key: &str) -> Result<WireRequest, String> {
    let model = &req.model;
    let (limit, mode) = capabilities(model);
    let endpoint = model.endpoint.trim_end_matches('/');
    let url = if endpoint.ends_with("/messages") {
        endpoint.into()
    } else {
        format!("{endpoint}/messages")
    };
    let mut headers = vec![("anthropic-version".into(), "2023-06-01".into())];
    if !key.is_empty() {
        headers.push(("x-api-key".into(), key.into()));
    }
    let mut messages = Vec::new();
    let mut signed = false;
    for turn in &req.turns {
        let (role, content) = match turn.role {
            Role::User => ("user", user_blocks(turn, model)?),
            Role::Assistant => ("assistant", assistant_blocks(turn)),
        };
        signed |= content
            .iter()
            .any(|b| matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")));
        if !content
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| (b["id"].as_str(), b["name"].as_str(), &b["input"]))
            .eq(turn
                .calls
                .iter()
                .map(|c| (Some(c.id.as_str()), Some(c.name.as_str()), &c.arguments)))
        {
            return Err("Anthropic 原始工具调用与已保存参数不匹配".into());
        }
        if !content.is_empty() {
            let mut message = json!({"role":role});
            message["content"] = Value::Array(content);
            messages.push(message);
        }
        if turn.calls.len() != turn.results.len() {
            return Err("Anthropic 工具调用和结果数不一致".into());
        }
        if !turn.results.is_empty() {
            let mut results = vec![];
            for call in &turn.calls {
                let result = turn
                    .results
                    .iter()
                    .find(|r| r.id == call.id && r.name == call.name)
                    .ok_or("Anthropic 工具结果与调用不匹配")?;
                results.push(json!({"type":"tool_result","tool_use_id":call.id,"content":result.content,"is_error":result.failed}));
            }
            messages.push(json!({"role":"user","content":results}));
        }
    }

    let mut body = json!({"model":model.model,"stream":!req.non_streaming});
    body["messages"] = Value::Array(messages);
    if !req.system.is_empty() {
        body["system"] = json!(&req.system);
    }
    if let Some(n) = limit {
        body["max_tokens"] = json!(n);
    }
    if model.tools && !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| {
                    json!({
                        "name":t.name,"description":t.description,"input_schema":t.parameters
                    })
                })
                .collect(),
        );
    }
    let effort = model.effort.as_deref().filter(|s| !s.is_empty());
    let enabled = match effort {
        Some("pro") => return Err("Anthropic 不支持原生 Pro 档位".into()),
        Some("none") => false,
        Some("auto") => mode != Thinking::Budget,
        None => matches!(
            mode,
            Thinking::AdaptiveByDefault | Thinking::AdaptiveWithBinding
        ),
        _ => true,
    };
    let effort = effort.filter(|s| *s != "auto");
    if effort == Some("none") {
        let slug = model.model.replace('.', "-");
        if slug == "claude-sonnet-5-5" || slug.starts_with("claude-sonnet-5-5-") {
            body["thinking"] = json!({"type":"between_tools"});
        } else if (mode == Thinking::AdaptiveWithBinding && !slug.starts_with("claude-haiku-"))
            || slug.starts_with("claude-fable-")
            || slug.starts_with("claude-mythos-")
        {
            return Err("此 Claude 模型不能关闭思考，请选择模型默认或较低档位".into());
        } else {
            body["thinking"] = json!({"type":"disabled"});
        }
    } else if enabled && mode != Thinking::Budget {
        // Newer Claude models otherwise return signed but empty thinking blocks.
        body["thinking"] = json!({"type":"adaptive","display":"summarized"});
        if let Some(level) = effort {
            body["output_config"] = json!({"effort":level});
        }
        if signed
            && url.starts_with("https://api.anthropic.com/")
            && mode == Thinking::AdaptiveWithBinding
        {
            body["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior":"drop_block"});
            headers.push((
                "anthropic-beta".into(),
                "thinking-binding-controls-2026-08-01".into(),
            ));
        }
    } else if let Some(level) = effort {
        let budget = match level {
            "low" => 2048,
            "medium" => 8192,
            "high" => 16384,
            _ => return Err("此 Anthropic 模型不支持所选思考档位".into()),
        };
        let budget = budget.min(limit.unwrap_or(u64::MAX).saturating_sub(1));
        if budget < 1024 {
            return Err("启用思考时，输出上限须大于 1,024".into());
        }
        body["thinking"] = json!({"type":"enabled","budget_tokens":budget});
    }
    if !enabled
        && matches!(mode, Thinking::Budget | Thinking::AdaptiveWithSampling)
        && let Some(t) = model.temperature
    {
        body["temperature"] = json!(t);
    }
    Ok(WireRequest { url, headers, body })
}
