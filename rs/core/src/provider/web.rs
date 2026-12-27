//! Provider-hosted web tools remain separate from locally executable functions.
use crate::model::{ModelConfig, Protocol, WireRequest};
use serde_json::{Value, json};

fn search(model: &ModelConfig) -> Option<&Value> {
    model.options.as_ref()?.get("webSearch")
}

// Responses also snapshots these tools when creating a persistent checkpoint.
pub(crate) fn responses(model: &ModelConfig, tools: &mut Vec<Value>) {
    let Some(web) = search(model) else { return };
    let mut tool = json!({"type":"web_search"});
    if model.protocol == Protocol::Xai {
        tool["enable_image_understanding"] = json!(true);
        if let Some(domains) = web["excludedDomains"].as_array().filter(|d| !d.is_empty()) {
            tool["excluded_domains"] = json!(&domains[..domains.len().min(5)]);
        }
        tools.push(tool);
        tools.push(json!({"type":"x_search","enable_image_understanding":true}));
    } else {
        if let Some(size) = web["contextSize"].as_str() {
            tool["search_context_size"] = json!(size);
        }
        tools.push(tool);
    }
}

pub(super) fn apply(
    model: &ModelConfig,
    route: Protocol,
    wire: &mut WireRequest,
) -> Result<(), String> {
    let Some(web) = search(model) else {
        return Ok(());
    };
    let max = web["maxResults"]
        .as_u64()
        .filter(|n| (1..=100).contains(n))
        .ok_or("搜索结果数量应为 1 到 100")?;
    let domains = web["excludedDomains"].as_array().filter(|d| !d.is_empty());
    let mut tools = vec![];
    match route {
        Protocol::Responses => {
            if web.get("contextSize").is_some() {
                let sources = json!("web_search_call.action.sources");
                if let Some(include) = wire.body["include"].as_array_mut() {
                    include.push(sources);
                } else {
                    wire.body["include"] = json!([sources]);
                }
            }
            return Ok(());
        }
        Protocol::Xai => return Ok(()),
        Protocol::Chat => {
            wire.body["web_search_options"] = json!({});
            return Ok(());
        }
        Protocol::OpenRouter => {
            let mut tool = json!({"type":"openrouter:web_search","max_results":max});
            if let Some(domains) = domains {
                tool["excluded_domains"] = json!(domains);
            }
            tools.push(tool);
            if web["fetch"] == true {
                tools.push(json!({"type":"openrouter:web_fetch"}));
            }
        }
        Protocol::Anthropic => {
            let mut tool = json!({"type":"web_search_20260209","name":"web_search","max_uses":max});
            if let Some(domains) = domains {
                tool["blocked_domains"] = json!(domains);
            }
            tools.push(tool);
            if web["fetch"] == true {
                tools.push(json!({"type":"web_fetch_20260209","name":"web_fetch"}));
            }
            let flag = "code-execution-web-tools-2026-02-09";
            if let Some((_, value)) = wire
                .headers
                .iter_mut()
                .find(|(key, _)| key == "anthropic-beta")
            {
                value.push(',');
                value.push_str(flag);
            } else {
                wire.headers.push(("anthropic-beta".into(), flag.into()));
            }
        }
        Protocol::DeepSeek => return Err("DeepSeek 网络搜索需要 Responses 接口".into()),
    }
    if let Some(existing) = wire.body["tools"].as_array_mut() {
        existing.extend(tools);
    } else {
        wire.body["tools"] = Value::Array(tools);
    }
    Ok(())
}
