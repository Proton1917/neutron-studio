//! Only locally defined hints and HTTP status numbers may cross the error boundary.
use super::{TransportError, http_reason};
use serde_json::Value;
use std::time::Duration;

const MAX_DIAGNOSTIC_BYTES: usize = 16_384;

fn hint(error: &Value) -> Option<&'static str> {
    for value in [&error["code"], &error["type"], &error["message"], error] {
        let Some(text) = value
            .as_str()
            .filter(|text| text.len() <= MAX_DIAGNOSTIC_BYTES)
        else {
            continue;
        };
        let text = text.to_ascii_lowercase().replace('_', " ");
        let has = |patterns: &[&str]| patterns.iter().any(|p| text.contains(p));
        if has(&[
            "context length",
            "context window",
            "prompt is too long",
            "too many input tokens",
            "上下文过长",
        ]) {
            return Some("请求超过模型的上下文窗口，请缩短对话或减小输出上限");
        }
        if has(&[
            "insufficient quota",
            "insufficient balance",
            "insufficient credit",
            "billing hard limit",
            "余额不足",
        ]) {
            return Some("供应商余额或可用额度不足，请检查用量和账户余额");
        }
        if has(&[
            "unsupported country",
            "region not supported",
            "not available in your region",
        ]) {
            return Some("当前地区无法使用此服务");
        }
        if has(&["no endpoints found", "no available providers"]) {
            return Some("没有匹配的上游服务，请检查模型、路由和工具支持");
        }
        if has(&["model not found", "unknown model"]) {
            return Some("未找到模型，请检查模型 ID 和访问权限");
        }
        if has(&["rate limit", "too many requests"]) {
            return Some("请求频率超限，请稍后再试");
        }
        if has(&["invalid api key", "authentication error"]) {
            return Some(http_reason(401));
        }
        if has(&["unsupported parameter", "unsupported value"]) {
            return Some(match error["param"].as_str() {
                Some("max_tokens" | "max_completion_tokens" | "max_output_tokens") => {
                    "服务不接受当前输出上限，请检查模型和参数"
                }
                Some("temperature") => "模型不支持当前温度参数，请清空温度后重试",
                Some("tools" | "tool_choice") => "服务不支持当前工具参数，请检查模型的工具能力",
                Some("reasoning" | "reasoning_effort" | "thinking") => {
                    "服务不支持当前推理档位，请检查模型和推理设置"
                }
                Some("stream_options") => "服务不支持流式用量统计参数，请检查兼容接口",
                _ => "服务不支持某项请求参数，请检查模型和协议",
            });
        }
    }
    None
}

pub(crate) fn stream_error(error: &Value) -> String {
    let code = &error["code"];
    let code = code
        .as_u64()
        .or_else(|| code.as_str()?.parse().ok())
        .filter(|value| (400..600).contains(value));
    match (code, hint(error)) {
        (Some(code), hint) => format!(
            "供应商返回错误码 {code}，{}",
            hint.unwrap_or_else(|| http_reason(code as u16))
        ),
        (_, Some(hint)) => format!("供应商拒绝了请求，{hint}"),
        _ => "供应商返回了错误，请检查模型、路由和请求参数".into(),
    }
}

async fn read_json(mut response: reqwest::Response) -> Option<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_DIAGNOSTIC_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) async fn rejection(response: reqwest::Response, json: bool) -> TransportError {
    let status = response.status();
    let fallback = if status.is_success() {
        TransportError::NotStream
    } else {
        TransportError::Http(status.as_u16())
    };
    if !json
        || !(status.is_success() || status.is_client_error())
        || response
            .content_length()
            .is_some_and(|n| n > MAX_DIAGNOSTIC_BYTES as u64)
    {
        return fallback;
    }
    // A gateway can reject the request and then leave the body open.
    let Ok(Some(body)) = tokio::time::timeout(Duration::from_secs(1), read_json(response)).await
    else {
        return fallback;
    };
    let error = body
        .get("error")
        .or_else(|| body.get("detail"))
        .unwrap_or(&body);
    if matches!(status.as_u16(), 200 | 400 | 422) && error["code"] == "reasoning_deadline_exceeded"
    {
        return TransportError::Deadline;
    }
    if status.is_success() {
        if !body["error"].is_null() || body["type"] == "error" {
            return TransportError::Protocol(stream_error(error));
        }
    } else if let Some(hint) = hint(error) {
        return TransportError::HttpHint(status.as_u16(), hint);
    }
    fallback
}
