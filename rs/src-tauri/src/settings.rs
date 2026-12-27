use neutron_core::{
    model::ModelConfig,
    settings::{self, KeyView, ProviderKey, Settings},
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
pub async fn provider_keys(app: AppHandle, model: ModelConfig) -> Result<Vec<KeyView>, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::provider_keys(&dir, &model))
        .await
        .map_err(|_| "读取密钥状态中断")?
}

#[tauri::command]
pub async fn update_provider_keys(
    app: AppHandle,
    model: ModelConfig,
    keys: Vec<ProviderKey>,
) -> Result<Vec<KeyView>, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::update_provider_keys(&dir, &model, keys))
        .await
        .map_err(|_| "更新密钥中断")?
}
