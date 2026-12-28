//! Client web tools share the model's normal tool rounds and saved results.
mod credentials;
mod network;
mod providers;

use crate::{
    model::{ModelConfig, Tool, ToolCall},
    settings,
    store::Store,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use uuid::Uuid;

pub use credentials::protect;
pub use network::{public as is_public_address, public_addresses};
const SEARCH: &str = "web_search";
const FETCH: &str = "web_fetch";
const CHANGED: &str = "网络搜索服务或授权已变更，请检查网络搜索设置。";
const INVALID: &str = "网络搜索服务未返回可识别的结果。";

#[derive(Clone, Deserialize, PartialEq)]
pub struct Service {
    id: String,
    host: String,
}

#[derive(Deserialize)]
struct Grant {
    #[serde(flatten)]
    service: Service,
    token: String,
    fallback: Option<Service>,
}

#[derive(Serialize)]
struct Page {
    title: String,
    url: String,
    content: String,
}

pub(crate) fn enabled<'a>(model: &'a ModelConfig, name: &str) -> Option<&'a str> {
    if !model.tools || model.max_tool_rounds == 0 {
        return None;
    }
    let field = match name {
        SEARCH => "search",
        FETCH => "fetch",
        _ => return None,
    };
    model.options.as_ref()?["clientWeb"][field]
        .as_str()
        .filter(|s| !s.is_empty())
}

pub(crate) fn extend(tools: &mut Vec<Tool>, model: &ModelConfig) {
    if enabled(model, SEARCH).is_some() {
        tools.push(Tool {
            name: SEARCH.into(),
            description: "Search the web for current facts. Use a self-contained query without secrets. Cite sources with [cite:id].".into(),
            parameters: json!({"type":"object","required":["query"],"properties":{"query":{"type":"string","minLength":2,"maxLength":200}}}),
        });
    }
    if enabled(model, FETCH).is_some() {
        tools.push(Tool {
            name: FETCH.into(),
            description: "Fetch readable content from known public web pages. Do not submit sensitive URLs. Cite sources with [cite:id].".into(),
            parameters: json!({"type":"object","required":["urls"],"properties":{"urls":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string"}}}}),
        });
    }
}

fn feature(op: &str) -> Result<&'static str, String> {
    match op {
        SEARCH => Ok("searchKeywords"),
        FETCH => Ok("fetchUrls"),
        _ => Err("未知网络工具".into()),
    }
}

fn granted(store: &Store, assistant: &str, op: &str, token: &str) -> Result<Grant, String> {
    let metadata = store
        .record("library", &format!("assistant:{assistant}"))?
        .ok_or(CHANGED)?;
    if !metadata["deletedAt"].is_null() || metadata["settings"]["enableWebSearch"] != true {
        return Err(CHANGED.into());
    }
    let routes = store.record("web", "routes")?.ok_or(CHANGED)?;
    let grant: Grant = serde_json::from_value(routes[feature(op)?].clone()).map_err(|_| CHANGED)?;
    let (key, default) = if op == SEARCH {
        ("default_search_keywords_provider", "exa-mcp")
    } else {
        ("default_fetch_urls_provider", "jina")
    };
    let selected = store
        .record("preferences", &format!("chat.web_search.{key}"))?
        .unwrap_or(json!(default));
    if grant.token != token || token.is_empty() || selected != grant.service.id {
        return Err(CHANGED.into());
    }
    let overrides = store
        .record("preferences", "chat.web_search.provider_overrides")?
        .unwrap_or_default();
    grant
        .service
        .validate(feature(op)?, &overrides[&grant.service.id])?;
    if let Some(other) = &grant.fallback {
        let expected = match op {
            SEARCH => "exa-mcp",
            _ if grant.service.id == "fetch" => "jina",
            _ => "fetch",
        };
        if other.id != expected || other.id == grant.service.id {
            return Err(CHANGED.into());
        }
        other.validate(feature(op)?, &overrides[&other.id])?;
    }
    Ok(grant)
}

pub(crate) async fn execute(
    store: &Store,
    dir: &Path,
    assistant: &str,
    model: &ModelConfig,
    call: &ToolCall,
    on_fallback: impl FnMut(String),
) -> Result<String, String> {
    let op = call.name.as_str();
    let token = enabled(model, op).ok_or(CHANGED)?;
    let inputs = match op {
        SEARCH => vec![
            call.arguments["query"]
                .as_str()
                .ok_or("缺少关键词")?
                .to_string(),
        ],
        FETCH => {
            serde_json::from_value(call.arguments["urls"].clone()).map_err(|_| "缺少网页地址")?
        }
        _ => return Err(CHANGED.into()),
    };
    let grant = granted(store, assistant, op, token)?;
    let pages = lookup(
        store,
        dir,
        &grant.service,
        op,
        &inputs,
        Some((assistant, token)),
        on_fallback,
    )
    .await?;
    let prefix = Uuid::new_v4().simple().to_string();
    let mut output = Vec::new();
    for (i, page) in pages.into_iter().enumerate() {
        let mut item = json!(page);
        item["id"] = json!(format!("{}-{}", &prefix[..8], i + 1));
        output.push(item);
    }
    Ok(Value::Array(output).to_string())
}

pub async fn check(
    store: &Store,
    dir: &Path,
    service: Service,
    op: &str,
    inputs: Vec<String>,
) -> Result<(), String> {
    lookup(store, dir, &service, op, &inputs, None, |_| {})
        .await
        .map(|_| ())
}

async fn lookup(
    store: &Store,
    dir: &Path,
    service: &Service,
    op: &str,
    inputs: &[String],
    authorization: Option<(&str, &str)>,
    mut on_fallback: impl FnMut(String),
) -> Result<Vec<Page>, String> {
    let feature = feature(op)?;
    if inputs.is_empty() || inputs.len() > 20 {
        return Err("每次需要 1 至 20 个输入。".into());
    }
    let pref = |name: &str| store.record("preferences", &format!("chat.web_search.{name}"));
    let max = pref("max_results")?
        .and_then(|v| v.as_u64())
        .unwrap_or(5)
        .clamp(1, 100) as usize;
    let cutoff = if pref("compression.method")? == Some(json!("none")) {
        usize::MAX
    } else {
        pref("compression.cutoff_limit")?
            .and_then(|v| v.as_u64())
            .unwrap_or(2000)
            .max(1) as usize
    };
    let rules = network::rules(pref("exclude_domains")?.unwrap_or(json!([])))?;
    let overrides = pref("provider_overrides")?.unwrap_or(Value::Null);
    let config = &overrides[&service.id];
    service.validate(feature, config)?;
    let mut prepared = Vec::new();
    for input in inputs {
        let value = input.trim();
        let value = if op == SEARCH {
            if !(2..=200).contains(&value.chars().count()) {
                return Err("搜索关键词应为 2 至 200 个字符。".into());
            }
            value.to_owned()
        } else {
            network::page_url(value, &rules)?.to_string()
        };
        if !prepared.contains(&value) {
            prepared.push(value);
        }
    }
    let auth = credentials::load(dir, &service.id, config).await?;
    let settings = settings::load(dir)?;
    let bypass = store
        .record("preferences", "app.proxy.bypass_rules")?
        .unwrap_or_default();
    let env = providers::Request {
        service,
        config,
        auth,
        op,
        max,
        rules: &rules,
        proxy: settings.proxy.as_deref(),
        bypass: bypass.as_str().unwrap_or(""),
    };
    tokio::time::timeout(Duration::from_secs(45), async {
        let mut pages = Vec::new();
        let mut remaining = 256_000usize;
        let mut announced = false;
        let mut failure = None;
        for input in &prepared {
            if op == FETCH && service.id != "fetch" {
                let url = network::page_url(input, &rules)?;
                network::public_addresses(&url).await?;
            }
            let active = || -> Result<Option<Service>, String> {
                let Some((assistant, token)) = authorization else {
                    return Ok(None);
                };
                let current = granted(store, assistant, op, token)?;
                if current.service != *service {
                    return Err(CHANGED.into());
                }
                Ok(current.fallback)
            };
            let fallback = active()?;
            let result = match (env.run(input).await, fallback) {
                (Err(_), Some(other)) => {
                    if active()?.as_ref() != Some(&other) {
                        return Err(CHANGED.into());
                    }
                    if op == FETCH && other.id != "fetch" {
                        let url = network::page_url(input, &rules)?;
                        network::public_addresses(&url).await?;
                    }
                    let config = &overrides[&other.id];
                    let auth = credentials::load(dir, &other.id, config).await?;
                    if active()?.as_ref() != Some(&other) {
                        return Err(CHANGED.into());
                    }
                    if !announced {
                        on_fallback(format!(
                            "web-fallback:{}:{}:{}",
                            service.id, other.id, feature
                        ));
                        announced = true;
                    }
                    let backup = providers::Request {
                        service: &other,
                        config,
                        auth,
                        ..env
                    };
                    backup.run(input).await
                }
                (res, _) => res,
            };
            let result = match result {
                Ok(found) => found,
                Err(error) => {
                    failure = Some(error);
                    continue;
                }
            };
            for mut page in result {
                let Ok(url) = network::page_url(&page.url, &rules) else {
                    continue;
                };
                page.url = url.to_string();
                if pages.iter().any(|other: &Page| other.url == page.url) {
                    continue;
                }
                page.title = page.title.chars().take(512).collect();
                page.content = page.content.chars().take(cutoff.min(remaining)).collect();
                remaining = remaining.saturating_sub(page.content.chars().count());
                if op == FETCH && page.content.trim().is_empty() {
                    return Err(INVALID.into());
                }
                pages.push(page);
                if remaining == 0 || (op == SEARCH && pages.len() >= max) {
                    return Ok(pages);
                }
            }
        }
        if pages.is_empty() {
            if let Some(error) = failure {
                return Err(error);
            }
            if op == FETCH {
                return Err(INVALID.into());
            }
        }
        Ok(pages)
    })
    .await
    .map_err(|_| "网络搜索超时。")?
}

#[cfg(test)]
mod tests;
