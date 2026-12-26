use std::sync::Arc;

use neutron_core::store::{BranchNode, Store};
use serde::Deserialize;
use serde_json::Value;
use tauri::State;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BranchAction {
    Reserve,
    Copy,
    Delete {
        awaiting_input_only: bool,
        range_ids: Vec<String>,
    },
}

#[tauri::command]
pub async fn branch_action(
    store: State<'_, Arc<Store>>,
    topic_id: String,
    message_id: String,
    action: BranchAction,
) -> Result<(), String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || match action {
        BranchAction::Reserve => store.reserve_branch(&topic_id, &message_id),
        BranchAction::Copy => store.copy_branch(&topic_id, &message_id).map(|_| ()),
        BranchAction::Delete {
            awaiting_input_only,
            range_ids,
        } => store.delete_branch(&topic_id, &message_id, awaiting_input_only, &range_ids),
    })
    .await
    .map_err(|_| "分支操作已中断".to_string())?
}

#[tauri::command]
pub async fn branch_outline(
    store: State<'_, Arc<Store>>,
    topic_id: String,
) -> Result<Vec<BranchNode>, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || store.branch_outline(&topic_id))
        .await
        .map_err(|_| "分支读取已中断".to_string())?
}

#[tauri::command]
pub async fn search_preview(
    store: State<'_, Arc<Store>>,
    topic_id: String,
    message_id: String,
    single: bool,
) -> Result<Vec<Value>, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || {
        store.search_preview(&topic_id, &message_id, single)
    })
    .await
    .map_err(|_| "预览读取已中断".to_string())?
}
