use neutron_core::legacy::{self, Entry, Snapshot, Thread};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

fn database(app: &AppHandle) -> Result<PathBuf, String> {
    if std::env::var_os("NEUTRON_RS_DATA_DIR").is_some() {
        return Ok(crate::data_dir(app)?
            .join("CherryStudio")
            .join(legacy::DATABASE));
    }
    let paths = app.path();
    let home = paths.home_dir().map_err(|_| "无法定位用户目录。")?;
    let app_data = paths.data_dir().map_err(|_| "无法定位应用资料目录。")?;
    legacy::locate(&home, &app_data)
}

async fn load<T: Send + 'static>(
    app: AppHandle,
    query: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || query(&database(&app)?))
        .await
        .map_err(|_| "旧版资料读取中断。")?
}

#[tauri::command]
pub async fn legacy_assistants(app: AppHandle) -> Result<Snapshot<Vec<Entry>>, String> {
    load(app, legacy::assistants).await
}

#[tauri::command]
pub async fn legacy_topics(app: AppHandle) -> Result<Snapshot<Vec<Entry>>, String> {
    load(app, legacy::topics).await
}

#[tauri::command]
pub async fn legacy_messages(
    app: AppHandle,
    topic_id: String,
    branch_id: Option<String>,
    page: u32,
) -> Result<Snapshot<Thread>, String> {
    load(app, move |path| {
        legacy::messages(path, &topic_id, branch_id.as_deref(), page)
    })
    .await
}
