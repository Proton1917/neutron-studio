use neutron_core::{
    store::Store,
    web::{self, Service},
};
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, State};

#[tauri::command]
pub async fn web_lookup(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
    route: Service,
    operation: String,
    inputs: Vec<String>,
) -> Result<(), String> {
    web::check(&store, &crate::data_dir(&app)?, route, &operation, inputs).await
}

#[tauri::command]
pub async fn set_web_credentials(
    app: AppHandle,
    store: State<'_, Arc<Store>>,
    overrides: Value,
) -> Result<Value, String> {
    let dir = crate::data_dir(&app)?;
    let store = store.inner().clone();
    tokio::task::spawn_blocking(move || web::protect(&store, &dir, overrides))
        .await
        .map_err(|_| "保存搜索服务凭据中断。")?
}
