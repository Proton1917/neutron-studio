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
use tauri::{AppHandle, State};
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
}
impl Operation {
    fn begin(id: String) -> Result<Self, String> {
        let mut active = ACTIVE.lock().unwrap();
        if active.contains_key(&id) {
            return Err("该 MCP 请求已在执行。".into());
        }
        let token = CancellationToken::new();
        active.insert(id.clone(), token.clone());
        Ok(Self { id, token })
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

#[tauri::command]
pub async fn mcp_discover(
    app: AppHandle,
    id: String,
    mut config: Config,
    server_id: Option<String>,
) -> Result<Server, String> {
    if config.fields.is_some() {
        let saved = servers(&app)?
            .into_iter()
            .find(|s| {
                s.enabled
                    && s.id.is_some()
                    && s.id == server_id
                    && s.config.endpoint == config.endpoint
            })
            .ok_or("MCP 服务已变更或停用。")?;
        config = saved.config;
    }
    let op = Operation::begin(id)?;
    mcp::discover(config, op.token.clone()).await
}

#[tauri::command]
pub async fn mcp_prompt(
    app: AppHandle,
    id: String,
    server_id: String,
    query: mcp::CatalogQuery,
) -> Result<serde_json::Value, String> {
    let op = Operation::begin(id)?;
    let server = servers(&app)?
        .into_iter()
        .find(|s| s.id.as_deref() == Some(server_id.as_str()))
        .ok_or("找不到该 MCP 服务。")?;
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
    let mut server = servers(&app)?
        .into_iter()
        .find(|s| {
            s.config.name == name && (server_id.is_none() || (s.enabled && s.id == server_id))
        })
        .ok_or("服务尚未保存。")?;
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
