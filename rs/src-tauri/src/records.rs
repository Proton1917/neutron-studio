use neutron_core::store::Store;
use serde_json::{Map, Value};
use std::sync::Arc;
use tauri::State;

const PREVENT_SLEEP: &str = "app.power.prevent_sleep_when_busy";

pub(crate) fn sync_power_preference(store: &Store) -> Result<(), String> {
    let enabled = store.record("preferences", PREVENT_SLEEP)?;
    neutron_core::power::set_enabled(enabled == Some(Value::Bool(true)));
    Ok(())
}

#[tauri::command]
pub async fn read_records(
    store: State<'_, Arc<Store>>,
    scope: String,
    key: Option<String>,
) -> Result<Value, String> {
    let store = store.inner().clone();
    tokio::task::spawn_blocking(move || match key {
        Some(key) => Ok(store.record(&scope, &key)?.unwrap_or(Value::Null)),
        None => Ok(Value::Object(store.records(&scope)?)),
    })
    .await
    .map_err(|_| "读取应用资料中断")?
}

#[tauri::command]
pub async fn patch_records(
    store: State<'_, Arc<Store>>,
    scope: String,
    updates: Map<String, Value>,
    deletions: Vec<String>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tokio::task::spawn_blocking(move || {
        store.patch_records(&scope, &updates, &deletions)?;
        if scope == "preferences"
            && (updates.contains_key(PREVENT_SLEEP)
                || deletions.iter().any(|key| key == PREVENT_SLEEP))
        {
            sync_power_preference(&store)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| "保存应用资料中断")?
}
