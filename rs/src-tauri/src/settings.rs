use neutron_core::{
    model::ModelConfig,
    settings::{self, Settings},
};
use tauri::AppHandle;

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Result<Settings, String> {
    settings::load(&crate::data_dir(&app)?)
}

#[tauri::command]
pub async fn reset_invalid_settings(app: AppHandle) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::reset_invalid(&dir))
        .await
        .map_err(|_| "恢复设置时任务意外结束")?
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        settings::save(&dir, &settings)?;
        Ok(settings)
    })
    .await
    .map_err(|_| "保存设置时任务意外结束")?
}

#[tauri::command]
pub async fn has_api_key(app: AppHandle, model: ModelConfig) -> Result<bool, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::has_api_key(&dir, &model))
        .await
        .map_err(|_| "查询钥匙串时任务意外结束")?
}

#[tauri::command]
pub async fn set_api_key(app: AppHandle, model: ModelConfig, key: String) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::set_api_key(&dir, &model, &key))
        .await
        .map_err(|_| "更新钥匙串时任务意外结束")?
}
