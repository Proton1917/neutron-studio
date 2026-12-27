use std::sync::Arc;

use neutron_core::store::Store;
use serde::Deserialize;
use serde_json::Value;
use tauri::State;

#[tauri::command]
pub async fn message_data(
    store: State<'_, Arc<Store>>,
    temp: State<'_, crate::Temporary>,
    request: Value,
) -> Result<Value, String> {
    let db = if let Some(topic_id) = request["topicId"].as_str() {
        crate::store_for(&store, &temp, topic_id)
    } else {
        let id = request["id"].as_str().ok_or("缺少消息 ID")?;
        crate::store_for_message(&store, &temp, id)
    };
    let db = Arc::clone(db);
    tauri::async_runtime::spawn_blocking(move || db.message_data(request))
        .await
        .map_err(|_| "消息操作已中断".to_string())?
}

#[tauri::command]
pub async fn usage_records(
    store: State<'_, Arc<Store>>,
    from: Option<i64>,
    to: Option<i64>,
    message_id: Option<String>,
) -> Result<Vec<Value>, String> {
    let db = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || db.usage_records(from, to, message_id.as_deref()))
        .await
        .map_err(|_| "用量读取已中断".to_string())?
}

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
    temp: State<'_, crate::Temporary>,
    topic_id: String,
    message_id: String,
    action: BranchAction,
) -> Result<(), String> {
    let store = Arc::clone(crate::store_for(&store, &temp, &topic_id));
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
