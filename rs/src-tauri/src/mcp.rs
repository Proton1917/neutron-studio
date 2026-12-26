use neutron_core::mcp::{self, Config, Server};
use std::sync::Mutex;
use tauri::AppHandle;
use tokio_util::sync::CancellationToken;

pub fn servers(app: &AppHandle) -> Result<Vec<Server>, String> {
    mcp::load(&crate::data_dir(app)?)
}

#[tauri::command]
pub fn mcp_servers(app: AppHandle) -> Result<Vec<Server>, String> {
    servers(&app)
}

#[tauri::command]
pub fn mcp_save(app: AppHandle, list: Vec<Server>) -> Result<(), String> {
    mcp::save(&crate::data_dir(&app)?, &list)
}

// Only the settings dialog uses this slot. Each answer has its own cancellation token.
static ACTIVE: Mutex<Option<(String, CancellationToken)>> = Mutex::new(None);

struct Operation(CancellationToken);
impl Operation {
    fn begin(id: String) -> Result<Self, String> {
        let mut slot = ACTIVE.lock().unwrap();
        if slot.is_some() {
            return Err("请等待当前 MCP 请求结束。".into());
        }
        let token = CancellationToken::new();
        *slot = Some((id, token.clone()));
        Ok(Self(token))
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().take();
    }
}

#[tauri::command]
pub fn mcp_stop(id: String) {
    if let Some((active, token)) = ACTIVE.lock().unwrap().as_ref() {
        if *active == id {
            token.cancel();
        }
    }
}

#[tauri::command]
pub async fn mcp_discover(id: String, config: Config) -> Result<Server, String> {
    let op = Operation::begin(id)?;
    mcp::discover(config, op.0.clone()).await
}

#[tauri::command]
pub async fn mcp_read(
    app: AppHandle,
    id: String,
    name: String,
    uri: String,
) -> Result<mcp::ResourcePreview, String> {
    let server = servers(&app)?
        .into_iter()
        .find(|s| s.config.name == name)
        .ok_or("服务尚未保存。")?;
    let op = Operation::begin(id)?;
    mcp::read_preview(&server, uri, op.0.clone()).await
}
