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

#[tauri::command]
pub async fn legacy_attachment(
    window: tauri::WebviewWindow,
    topic_id: String,
    message_id: String,
    index: u32,
) -> Result<neutron_core::model::Attachment, String> {
    if window.label() != "main" {
        return Err("请在主窗口预览旧版附件。".into());
    }
    load(window.app_handle().clone(), move |path| {
        legacy::files::preview(path, &topic_id, &message_id, index)
    })
    .await
}

#[tauri::command]
pub async fn legacy_import(
    window: tauri::WebviewWindow,
    topic_id: Option<String>,
    assistant_id: Option<String>,
    branch_id: Option<String>,
) -> Result<neutron_core::store::ImportReport, String> {
    if window.label() != "main" {
        return Err("请在主窗口导入旧版对话。".into());
    }
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = crate::profile::MAINTENANCE
            .try_lock()
            .map_err(|_| "资料维护正在进行，请稍后再试。")?;
        let _activity = neutron_core::power::Activity::begin();
        let dir = crate::data_dir(&app)?;
        crate::profile::ensure_available(&dir)?;
        let settings = neutron_core::settings::load(&dir)?;
        let store = app.state::<std::sync::Arc<neutron_core::store::Store>>();
        store.import_legacy(
            &database(&app)?,
            &dir,
            &settings,
            topic_id.as_deref(),
            assistant_id.as_deref(),
            branch_id.as_deref(),
        )
    })
    .await
    .map_err(|_| "旧资料导入中断。")?
}
