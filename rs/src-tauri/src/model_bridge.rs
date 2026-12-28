//! Provider catalog and health checks use the same transport and isolated credentials as chat.
use neutron_core::{
    chat, invoke_with_auth,
    model::{ModelConfig, Protocol, Request, Turn},
    settings::{self, ProviderAuth},
    store::Store,
    transport::{self, TransportError},
};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, ipc::Channel};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const PROXY_TARGET: &str = "https://www.gstatic.com/generate_204";

async fn connection(
    app: AppHandle,
    store: Arc<Store>,
    model: ModelConfig,
    selected: Option<String>,
    limit: Duration,
) -> Result<(Client, ProviderAuth, ModelConfig), String> {
    let dir = crate::data_dir(&app)?;
    crate::settings::read_provider(limit.min(Duration::from_secs(30)), move || {
        let settings = settings::load(&dir)?;
        let rules = store.record("preferences", "app.proxy.bypass_rules")?;
        let (client, _) = transport::client_for(
            settings.proxy.as_deref(),
            rules.as_ref().and_then(Value::as_str).unwrap_or_default(),
            &model.endpoint,
        )
        .map_err(|e| e.to_string())?;
        let auth = settings::provider_auth(&dir, &model, selected.as_deref())?;
        Ok((client, auth, model))
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CatalogSource {
    Models,
    Preset { id: String },
    Endpoints { id: String },
}

fn catalog_url(model: &ModelConfig, source: &CatalogSource) -> Result<Url, String> {
    let mut base = model.endpoint.trim_end_matches('/');
    for suffix in ["/chat/completions", "/responses", "/messages", "/models"] {
        if let Some(root) = base.strip_suffix(suffix) {
            base = root;
            break;
        }
    }
    let mut url = Url::parse(base).map_err(|_| "供应商地址无效")?;
    let mut path = url.path_segments_mut().map_err(|_| "供应商地址缺少路径")?;
    path.pop_if_empty();
    match source {
        CatalogSource::Models => {
            path.push("models");
        }
        CatalogSource::Endpoints { id } | CatalogSource::Preset { id } => {
            if model.protocol != Protocol::OpenRouter
                || id.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return Err("OpenRouter 路由或模型 ID 无效".into());
            }
            if matches!(source, CatalogSource::Endpoints { .. }) {
                path.push("models").extend(id.split('/')).push("endpoints");
            } else {
                path.push("presets").push(id);
            }
        }
    }
    drop(path);
    if model.protocol == Protocol::Anthropic {
        url.query_pairs_mut().append_pair("limit", "1000");
    }
    Ok(url)
}

fn network(error: reqwest::Error) -> String {
    TransportError::network(error).to_string()
}

async fn catalog(
    client: &Client,
    auth: &ProviderAuth,
    model: &ModelConfig,
    source: CatalogSource,
) -> Result<Value, String> {
    let key = &auth.key;
    let url = catalog_url(model, &source)?;
    let mut request = client.get(url).header("Accept", "application/json");
    if model.protocol == Protocol::Anthropic {
        request = request.header("anthropic-version", "2023-06-01");
        if !key.is_empty() {
            request = request.header("x-api-key", key.as_str());
        }
    } else {
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
        if model.protocol == Protocol::OpenRouter {
            for (name, value) in chat::openrouter_headers() {
                request = request.header(name, value);
            }
        }
    }
    let mut response = request
        .headers(auth.headers.clone())
        .send()
        .await
        .map_err(network)?;
    if !response.status().is_success() {
        return Err(TransportError::Http(response.status().as_u16()).to_string());
    }
    // Model catalogs can be large. Never buffer an unbounded response from a custom server.
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if bytes.len() + chunk.len() > 32 * 1024 * 1024 {
            return Err("供应商模型目录超过 32 MiB，请检查模型列表接口".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|_| "供应商返回的模型列表不是有效 JSON")?;
    let data = body.get("data").unwrap_or(&body);
    let result = match source {
        CatalogSource::Models => {
            data.as_array()
                .or_else(|| body["models"].as_array())
                .map(|rows| {
                    let mut items = vec![];
                    for row in rows {
                        let mut item = json!({});
                        if let Some(id) = row.as_str() {
                            item["id"] = json!(id);
                        } else {
                            for field in [
                                "id",
                                "name",
                                "display_name",
                                "description",
                                "owned_by",
                                "context_length",
                                "max_input_tokens",
                                "max_output_tokens",
                                "architecture",
                                "endpoints",
                                "supported_parameters",
                                "reasoning",
                                "top_provider",
                                "pricing",
                            ] {
                                if let Some(field_value) = row.get(field) {
                                    item[field] = field_value.clone();
                                }
                            }
                        }
                        items.push(item);
                    }
                    Value::Array(items)
                })
        }
        CatalogSource::Endpoints { .. } => data["endpoints"].as_array().map(|rows| {
            Value::Array(rows.iter().map(|row|json!({
            "provider_name":row["provider_name"],"status":row["status"],"tag":row["tag"]
        })).collect())
        }),
        CatalogSource::Preset { .. } => {
            data["designated_version"]["config"]
                .as_object()
                .map(|config| {
                    json!({
                        "model":config.get("model"),"models":config.get("models"),
                        "only":config.get("provider").and_then(|v|v.get("only")),
                        "ignore":config.get("provider").and_then(|v|v.get("ignore"))
                    })
                })
        }
    };
    result.ok_or("模型列表或上游路由格式无效，请检查供应商接口".into())
}

#[tauri::command]
pub async fn list_provider_models(
    app: AppHandle,
    db: State<'_, Arc<Store>>,
    model: ModelConfig,
    source: CatalogSource,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    let started = Instant::now();
    let limit = Duration::from_millis(timeout_ms.unwrap_or(15_000).min(15_000));
    let (client, auth, model) = connection(app, db.inner().clone(), model, None, limit).await?;
    let remaining = limit
        .checked_sub(started.elapsed())
        .ok_or("获取模型目录超时")?;
    timeout(remaining, catalog(&client, &auth, &model, source))
        .await
        .map_err(|_| "获取模型目录超时，请检查网络和代理")?
}

async fn probe(
    client: &Client,
    auth: &ProviderAuth,
    mut model: ModelConfig,
    duration: Duration,
) -> Result<u128, String> {
    let started = Instant::now();
    model.tools = false;
    model.retries = 0;
    let request = Request {
        model,
        system: "test".into(),
        turns: vec![Turn {
            text: "hi".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let token = CancellationToken::new();
    let _guard = token.clone().drop_guard();
    let reply = timeout(
        duration,
        invoke_with_auth(client, auth, &request, token, |_| Ok(())),
    )
    .await
    .map_err(|_| "检测模型超时，请检查网络和代理")?
    .map_err(|e| e.to_string())?;
    if reply.truncated || reply.text.trim().is_empty() {
        return Err("模型检测未收到完整正文，请检查模型、协议和输出上限".into());
    }
    Ok(started.elapsed().as_millis())
}

// Register before returning to the renderer so even an immediate cancellation has a target.
#[tauri::command]
pub fn check_provider_model(
    app: AppHandle,
    db: State<'_, Arc<Store>>,
    request_id: String,
    model: ModelConfig,
    api_key_override: Option<String>,
    timeout_ms: Option<u64>,
    reply: Channel<Result<Value, String>>,
) -> Result<(), String> {
    let jobs = app
        .state::<crate::utility::UtilityRequests>()
        .inner()
        .clone();
    let id = format!("provider-check:{request_id}");
    let token = jobs.begin(&id)?;
    let store = db.inner().clone();
    let duration = Duration::from_millis(timeout_ms.unwrap_or(15_000));
    let started = Instant::now();
    tauri::async_runtime::spawn(async move {
        let result = tokio::select! {
            biased;
            _ = token.cancelled() => Err("模型检测已取消".into()),
            result = async {
                let (client, auth, model) = connection(app, store, model, api_key_override, duration).await?;
                let remaining = duration.checked_sub(started.elapsed()).ok_or("检测模型超时")?;
                if token.is_cancelled() { return Err("模型检测已取消".into()); }
                let latency = probe(&client, &auth, model, remaining).await?;
                Ok(json!({"latency":latency}))
            } => result,
        };
        jobs.finish(&id);
        let _ = reply.send(result);
    });
    Ok(())
}

#[tauri::command]
pub fn cancel_provider_check(
    requests: State<'_, crate::utility::UtilityRequests>,
    request_id: String,
) {
    requests.abort(&format!("provider-check:{request_id}"));
}

#[tauri::command]
pub async fn test_proxy_connection(mode: String, url: String, bypass_rules: String) -> Value {
    let invalid =
        json!({"target":PROXY_TARGET,"route":"proxy","success":false,"error":"invalid_config"});
    let address = match mode.as_str() {
        "system" => None,
        "none" => Some(""),
        "custom" if !url.trim().is_empty() => Some(url.trim()),
        _ => return invalid,
    };
    let Ok((client, route)) = transport::client_for(address, &bypass_rules, PROXY_TARGET) else {
        return invalid;
    };
    let result = client
        .get(PROXY_TARGET)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let error = match result.map_err(TransportError::network) {
        Ok(response) if response.status().is_success() => {
            return json!({"target":PROXY_TARGET,"route":route,"success":true});
        }
        Ok(response) if response.status().as_u16() == 407 => "authentication_required",
        Ok(_) => "http_error",
        Err(TransportError::Http(407)) => "authentication_required",
        Err(TransportError::Timeout) => "timeout",
        Err(TransportError::Connect) => "unreachable",
        Err(_) => "connection_failed",
    };
    json!({"target":PROXY_TARGET,"route":route,"success":false,"error":error})
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    async fn exchange(
        listener: &TcpListener,
        status: u16,
        mime: &str,
        reply: &str,
    ) -> (String, Value) {
        let (sock, _) = listener.accept().await.unwrap();
        let mut conn = BufReader::new(sock);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(conn.read_line(&mut head).await.unwrap(), 0);
        }
        let head = head.to_lowercase();
        let len = head
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(0);
        let mut bytes = vec![0; len];
        conn.read_exact(&mut bytes).await.unwrap();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        let data = format!(
            "HTTP/1.1 {status} Reply\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        conn.get_mut().write_all(data.as_bytes()).await.unwrap();
        (head, body)
    }

    #[tokio::test]
    async fn lists_protocol_specific_models_and_keeps_only_catalog_fields() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport::client(Some("")).unwrap();
        let auth = ProviderAuth::default();
        for (protocol, suffix, path) in [
            (Protocol::Anthropic, "/messages", "/v1/models?limit=1000"),
            (Protocol::Chat, "/chat/completions", "/v1/models"),
            (Protocol::Responses, "/responses", "/v1/models"),
            (Protocol::OpenRouter, "", "/v1/models"),
        ] {
            let model = ModelConfig {
                protocol,
                endpoint: format!("http://{}/v1{suffix}", listener.local_addr().unwrap()),
                ..Default::default()
            };
            let response =
                r#"{"data":[{"id":"local","display_name":"本地","secret":"do not forward"}]}"#;
            let ((head, _), result) = tokio::join!(
                exchange(&listener, 200, "application/json", response),
                catalog(&client, &auth, &model, CatalogSource::Models)
            );
            assert!(head.starts_with(&format!("get {path} http/1.1")));
            assert_eq!(
                head.contains("anthropic-version: 2023-06-01"),
                protocol == Protocol::Anthropic
            );
            assert_eq!(
                head.contains("x-openrouter-title: neutron studio"),
                protocol == Protocol::OpenRouter
            );
            assert_eq!(
                result.unwrap(),
                json!([{"id":"local","display_name":"本地"}])
            );
        }
    }

    #[tokio::test]
    async fn checks_real_response_and_reports_failures_and_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = transport::client(Some("")).unwrap();
        let auth = ProviderAuth::default();
        let model = ModelConfig {
            protocol: Protocol::OpenRouter,
            model: "openai/gpt-6.3-astra".into(),
            endpoint: format!("http://{}/v1", listener.local_addr().unwrap()),
            options: Some(json!({"openRouterProtocol":"openai-responses","serviceTier":"flex"})),
            provider: Some(json!({"only":["OpenAI"],"allow_fallbacks":false})),
            ..Default::default()
        };
        let reply = format!(
            "data: {}\n\n",
            json!({"type":"response.completed","response":{"output":[{"type":"message","content":[{"type":"output_text","text":"hi"}]}]}})
        );
        let ((head, body), result) = tokio::join!(
            exchange(&listener, 200, "text/event-stream", &reply),
            probe(&client, &auth, model.clone(), Duration::from_secs(5))
        );
        assert!(head.starts_with("post /v1/responses "));
        assert_eq!(body["input"][0]["content"][0]["text"], "hi");
        assert_eq!(body["instructions"], "test");
        assert_eq!(body["service_tier"], "flex");
        assert_eq!(body["provider"]["only"], json!(["OpenAI"]));
        assert!(body.get("tools").is_none());
        result.unwrap();
        let (_, result) = tokio::join!(
            exchange(
                &listener,
                401,
                "application/json",
                r#"{"error":{"message":"private-value"}}"#
            ),
            probe(&client, &auth, model.clone(), Duration::from_secs(5))
        );
        let error = result.unwrap_err();
        assert!(error.contains("401") && !error.contains("private-value"));
        let (_, result) = tokio::join!(
            listener.accept(),
            probe(&client, &auth, model, Duration::from_millis(250))
        );
        assert!(result.unwrap_err().contains("超时"));
    }

    #[tokio::test]
    async fn router_messages_uses_the_selected_upstream_and_native_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = ModelConfig {
            protocol: Protocol::OpenRouter,
            model: "anthropic/claude-sonnet-5.5".into(),
            endpoint: format!("http://{}/api/v1", listener.local_addr().unwrap()),
            provider: Some(
                json!({"only":["anthropic"],"order":["anthropic"],"allow_fallbacks":false}),
            ),
            options: Some(json!({"openRouterProtocol":"anthropic-messages"})),
            ..Default::default()
        };
        let client = transport::client(Some("")).unwrap();
        let auth = ProviderAuth::default();
        let reply=[
            json!({"type":"message_start","message":{"role":"assistant"}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"hi"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_stop"})
        ].into_iter().map(|part|format!("data: {part}\n\n")).collect::<String>();
        let ((headers, body), result) = tokio::join!(
            exchange(&listener, 200, "text/event-stream", &reply),
            probe(&client, &auth, model.clone(), Duration::from_secs(5))
        );
        result.unwrap();
        assert!(headers.starts_with("post /api/v1/messages "));
        assert!(headers.contains("x-openrouter-title: neutron studio"));
        assert!(headers.contains("anthropic-version: 2023-06-01"));
        assert_eq!(body["model"], model.model);
        assert_eq!(body["provider"], model.provider.unwrap());
        assert_eq!(body["max_tokens"], 128000);
    }

    #[tokio::test]
    async fn router_endpoint_lookup_uses_only_the_configured_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = ModelConfig {
            protocol: Protocol::OpenRouter,
            endpoint: format!("http://{}/api/v1/", listener.local_addr().unwrap()),
            ..Default::default()
        };
        let client = transport::client(Some("")).unwrap();
        let auth = ProviderAuth::default();
        let src = CatalogSource::Endpoints {
            id: "openai/text?name#id".into(),
        };
        let reply = r#"{"data":{"endpoints":[{"provider_name":"Upstream","tag":"a","status":0,"unused":"omit"}]}}"#;
        let ((headers, _), result) = tokio::join!(
            exchange(&listener, 200, "application/json", reply),
            catalog(&client, &auth, &model, src)
        );
        assert!(headers.starts_with("get /api/v1/models/openai/text%3fname%23id/endpoints "));
        assert_eq!(
            result.unwrap(),
            json!([{"provider_name":"Upstream","tag":"a","status":0}])
        );
        let src = CatalogSource::Endpoints {
            id: "../not-a-model".into(),
        };
        assert!(catalog_url(&model, &src).is_err());
    }

    #[tokio::test]
    async fn configured_headers_override_defaults_and_do_not_follow_the_client_to_another_site() {
        let client = transport::client(Some("")).unwrap();
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut model = ModelConfig {
            protocol: Protocol::OpenRouter,
            model: "local".into(),
            endpoint: format!("http://{}/v1", first.local_addr().unwrap()),
            ..Default::default()
        };
        let mut auth = ProviderAuth {
            key: "test-base".into(),
            ..Default::default()
        };
        auth.headers
            .insert("authorization", "Bearer test-override".parse().unwrap());
        auth.headers
            .insert("accept", "text/event-stream".parse().unwrap());
        auth.headers
            .insert("x-title", "test-title".parse().unwrap());
        auth.headers
            .insert("x-custom", "test-input".parse().unwrap());
        let ((head, _), result) = tokio::join!(
            exchange(&first, 200, "application/json", "[]"),
            catalog(&client, &auth, &model, CatalogSource::Models)
        );
        result.unwrap();
        assert_eq!(head.matches("x-title:").count(), 1);
        assert_eq!(head.matches("accept:").count(), 1);
        assert_eq!(head.matches("authorization:").count(), 1);
        assert!(
            head.contains("authorization: bearer test-override") && !head.contains("test-base")
        );
        assert!(head.contains("x-title: test-title") && head.contains("x-custom: test-input"));

        let reply = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let ((head, body), result) = tokio::join!(
            exchange(&first, 200, "text/event-stream", reply),
            probe(&client, &auth, model.clone(), Duration::from_secs(5))
        );
        result.unwrap();
        assert_eq!(head.matches("x-title:").count(), 1);
        assert_eq!(head.matches("accept:").count(), 1);
        assert_eq!(head.matches("authorization:").count(), 1);
        assert!(
            head.contains("authorization: bearer test-override") && !head.contains("test-base")
        );
        assert!(head.contains("x-title: test-title") && head.contains("x-custom: test-input"));
        assert!(!body.to_string().contains("test-input"));

        model.endpoint = format!("http://{}/v1", other.local_addr().unwrap());
        let empty = ProviderAuth::default();
        let ((head, _), result) = tokio::join!(
            exchange(&other, 200, "text/event-stream", reply),
            probe(&client, &empty, model, Duration::from_secs(5))
        );
        result.unwrap();
        assert!(
            !head.contains("test-input")
                && !head.contains("test-title")
                && !head.contains("test-override")
        );
    }

    #[tokio::test]
    async fn rejects_an_empty_custom_proxy_before_network() {
        let result = test_proxy_connection("custom".into(), String::new(), String::new()).await;
        assert_eq!(result["error"], "invalid_config");
        assert_eq!(result["success"], false);
    }
}
