use neutron_core::{
    mcp::{self, Config, Server},
    model::Segment,
    store::Store,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};
use tauri::{AppHandle, Emitter, State};
use tokio_util::sync::CancellationToken;

pub fn servers(app: &AppHandle) -> Result<Vec<Server>, String> {
    mcp::load(&crate::data_dir(app)?)
}

#[tauri::command]
pub fn mcp_servers(app: AppHandle) -> Result<Vec<Server>, String> {
    servers(&app)
}

#[tauri::command]
pub async fn mcp_save(
    app: AppHandle,
    list: Vec<Server>,
    grant: Option<String>,
    edit: Option<mcp::Edit>,
) -> Result<Option<String>, String> {
    let dir = crate::data_dir(&app)?;
    tokio::task::spawn_blocking(move || mcp::save_edit(&dir, &list, grant.as_deref(), edit))
        .await
        .map_err(|_| "MCP 配置保存中断。")?
}

// Multiple resource previews and catalog refreshes can coexist in the original renderer.
static ACTIVE: LazyLock<Mutex<HashMap<String, CancellationToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct Operation {
    id: String,
    token: CancellationToken,
    _activity: neutron_core::power::Activity,
}
impl Operation {
    fn begin(id: String) -> Result<Self, String> {
        let mut active = ACTIVE.lock().unwrap();
        if active.contains_key(&id) {
            return Err("该 MCP 请求已在执行。".into());
        }
        let token = CancellationToken::new();
        active.insert(id.clone(), token.clone());
        Ok(Self {
            id,
            token,
            _activity: neutron_core::power::Activity::begin(),
        })
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.id);
    }
}

#[tauri::command]
pub fn mcp_stop(id: String) {
    if let Some(token) = ACTIVE.lock().unwrap().get(&id) {
        token.cancel();
    }
}

async fn active(app: &AppHandle, id: &str) -> Result<Server, String> {
    let server = servers(app)?
        .into_iter()
        .find(|s| s.enabled && s.id.as_deref() == Some(id))
        .ok_or("未找到已启用的 MCP 服务。")?;
    let app = app.clone();
    let id = id.to_owned();
    mcp::attach(&server, move |change| {
        let _ = app.emit_to(
            "main",
            "mcp-runtime",
            serde_json::json!({"serverId":id,"change":change}),
        );
    })
    .await?;
    Ok(server)
}

#[tauri::command]
pub async fn mcp_disconnect(server_id: String) {
    mcp::disconnect(&server_id).await;
}

#[tauri::command]
pub async fn mcp_observe(
    app: AppHandle,
    id: String,
    server_id: String,
    uri: String,
) -> Result<bool, String> {
    let op = Operation::begin(id.clone())?;
    let server = active(&app, &server_id).await?;
    mcp::observe(&server, uri, id, op.token.clone()).await
}

#[tauri::command]
pub async fn mcp_unobserve(server_id: String, id: String) {
    mcp_stop(id.clone());
    mcp::unobserve(&server_id, &id).await;
}

#[tauri::command]
pub async fn mcp_discover(
    app: AppHandle,
    id: String,
    config: Config,
    server_id: Option<String>,
) -> Result<Server, String> {
    let op = Operation::begin(id)?;
    if let Some(server_id) = server_id {
        let server = active(&app, &server_id).await?;
        if server.config.endpoint != config.endpoint
            || server.config.fields.as_ref().map(|f| &f.revision)
                != config.fields.as_ref().map(|f| &f.revision)
        {
            return Err("MCP 服务配置已更改。".into());
        }
        return mcp::rediscover(&server, op.token.clone()).await;
    }
    mcp::discover(config, op.token.clone()).await
}

#[tauri::command]
pub async fn mcp_app_resource(
    app: AppHandle,
    server_id: String,
    alias: String,
    uri: String,
    id: String,
) -> Result<String, String> {
    let op = Operation::begin(id)?;
    let server = active(&app, &server_id).await?;
    mcp::read_app(&server, &alias, uri, op.token.clone()).await
}

#[tauri::command]
pub async fn mcp_prompt(
    app: AppHandle,
    id: String,
    server_id: String,
    query: mcp::CatalogQuery,
) -> Result<serde_json::Value, String> {
    let op = Operation::begin(id)?;
    let server = active(&app, &server_id).await?;
    mcp::catalog_query(&server, query, op.token.clone()).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    #[serde(flatten)]
    content: mcp::ResourcePreview,
    total_chars: usize,
}

#[tauri::command]
pub async fn mcp_read(
    app: AppHandle,
    id: String,
    name: String,
    uri: String,
    max_chars: Option<usize>,
    server_id: Option<String>,
    template: Option<String>,
) -> Result<Preview, String> {
    let op = Operation::begin(id)?;
    let mut server = if let Some(id) = server_id {
        let server = active(&app, &id).await?;
        if server.config.name != name {
            return Err("服务名称已变更。".into());
        }
        server
    } else {
        servers(&app)?
            .into_iter()
            .find(|s| s.enabled && s.config.name == name)
            .ok_or("服务尚未启用。")?
    };
    if let Some(pattern) = template {
        let rows =
            mcp::catalog_query(&server, mcp::CatalogQuery::Templates, op.token.clone()).await?;
        let row = rows
            .as_array()
            .and_then(|items| {
                items.iter().find(|item| {
                    item["uriTemplate"].as_str() == Some(&pattern)
                        && uri.starts_with(pattern.split('{').next().unwrap_or(""))
                })
            })
            .ok_or("MCP 资源模板已变更。")?;
        server.resources.push(mcp::Resource {
            uri: uri.clone(),
            name: row["name"].as_str().unwrap_or_default().into(),
            description: None,
            mime_type: row["mimeType"].as_str().map(String::from),
        });
    }
    let content = mcp::read_preview(&server, uri, op.token.clone()).await?;
    Ok(preview(content, max_chars))
}

fn preview(mut content: mcp::ResourcePreview, max_chars: Option<usize>) -> Preview {
    let total_chars = content.text.encode_utf16().count();
    if let Some(max) = max_chars {
        let mut remaining = max.min(65_536);
        let boundary = content.text.char_indices().find(|(_, c)| {
            if c.len_utf16() > remaining {
                return true;
            }
            remaining -= c.len_utf16();
            false
        });
        if let Some((end, _)) = boundary {
            content.text.truncate(end);
        }
    }
    Preview {
        content,
        total_chars,
    }
}

#[tauri::command]
pub async fn mcp_tool_result(
    store: State<'_, Arc<Store>>,
    temp: State<'_, crate::Temporary>,
    topic_id: String,
    message_id: String,
    call_id: String,
) -> Result<Option<Segment>, String> {
    let db = crate::store_for(&store, &temp, &topic_id).clone();
    tokio::task::spawn_blocking(move || {
        if !db.contains_message(&message_id) {
            return Ok(None);
        }
        let message = db.message(&message_id).map_err(|e| e.to_string())?;
        if message.topic_id != topic_id {
            return Ok(None);
        }
        Ok(message
            .segments
            .into_iter()
            .rev()
            .find(|part| matches!(part, Segment::Tool { call, .. } if call.id == call_id)))
    })
    .await
    .map_err(|_| "读取工具结果中断")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_preview_leaves_another_catalog_request_running() {
        let preview = Operation::begin("preview-1".into()).unwrap();
        let catalog = Operation::begin("catalog-1".into()).unwrap();
        assert!(Operation::begin("preview-1".into()).is_err());
        mcp_stop("preview-1".into());
        assert!(preview.token.is_cancelled());
        assert!(!catalog.token.is_cancelled());
        drop(preview);
        let next = Operation::begin("preview-1".into()).unwrap();
        assert!(!next.token.is_cancelled());
    }

    #[test]
    fn preview_matches_javascript_length_without_splitting_a_surrogate_pair() {
        let value = preview(
            mcp::ResourcePreview {
                text: "数🧮字".into(),
                mime_type: Some("text/plain".into()),
                is_binary: false,
            },
            Some(2),
        );
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!({
                "text":"数","totalChars":4,"mimeType":"text/plain","isBinary":false
            })
        );
    }
}
