use std::sync::Arc;

use neutron_core::{
    model::Topic,
    store::{
        SearchHit, Store,
        library_bridge::{LibraryIndex, LibraryPatch},
    },
};
use serde::Deserialize;
use tauri::{Manager, State};

#[tauri::command]
pub async fn library_index(
    store: State<'_, Arc<Store>>,
    topic_id: Option<String>,
    assistant_id: Option<String>,
    revision: Option<u64>,
    selection_only: Option<bool>,
) -> Result<LibraryIndex, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || {
        store.library_index(
            topic_id.as_deref(),
            assistant_id.as_deref(),
            revision,
            selection_only == Some(true),
        )
    })
    .await
    .map_err(|_| "读取资料中断".to_owned())?
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Change {
    Bridge {
        patch: LibraryPatch,
    },
    CreateAssistant {
        name: String,
        prompt: String,
    },
    UpdateAssistant {
        id: String,
        name: String,
        prompt: String,
    },
    DeleteAssistant {
        id: String,
    },
    CreateTopic {
        assistant_id: String,
        title: String,
    },
    RenameTopic {
        id: String,
        title: String,
    },
    ArchiveTopic {
        id: String,
        archived: bool,
    },
    DeleteTopic {
        id: String,
    },
}

impl Change {
    fn apply(self, store: &Store) -> Result<Option<String>, String> {
        match self {
            Self::Bridge { patch } => store.library_patch(patch)?,
            Self::CreateAssistant { name, prompt } => {
                return Ok(Some(store.create_assistant_with_topic(&name, &prompt)?.id));
            }
            Self::UpdateAssistant { id, name, prompt } => {
                store.update_assistant(&id, &name, &prompt)?
            }
            Self::DeleteAssistant { id } => store.delete_assistant(&id)?,
            Self::CreateTopic {
                assistant_id,
                title,
            } => {
                return Ok(Some(store.create_topic(&assistant_id, &title)?.id));
            }
            Self::RenameTopic { id, title } => store.rename_topic(&id, &title)?,
            Self::ArchiveTopic { id, archived } => {
                store.archive_topic(&id, archived)?;
                if !archived {
                    return Ok(Some(id));
                }
            }
            Self::DeleteTopic { id } => store.delete_topic(&id)?,
        }
        Ok(None)
    }
}

#[tauri::command]
pub async fn library_change(
    store: State<'_, Arc<Store>>,
    change: Change,
    revision: Option<u64>,
) -> Result<serde_json::Value, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || match (change, revision) {
        (Change::Bridge { patch }, Some(base)) => store
            .library_patch_delta(patch, Some(base))
            .map(|delta| serde_json::json!(delta)),
        (change, _) => change.apply(&store).map(|id| serde_json::json!(id)),
    })
    .await
    .map_err(|_| "资料写入中断".to_owned())?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    topic_id: Option<String>,
    created_at_from: i64,
    cursor: Option<String>,
    limit: usize,
}

#[tauri::command]
pub async fn library_search(
    store: State<'_, Arc<Store>>,
    query: String,
    page: Option<SearchPage>,
) -> Result<Vec<SearchHit>, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || match page {
        Some(page) => store.search_page(
            &query,
            page.topic_id.as_deref(),
            page.created_at_from,
            page.cursor.as_deref(),
            page.limit,
        ),
        None => store.search(&query),
    })
    .await
    .map_err(|_| "搜索任务已中断".to_string())?
}

#[tauri::command]
pub async fn select_topic(store: State<'_, Arc<Store>>, topic_id: String) -> Result<(), String> {
    store.select_topic(&topic_id)
}

#[tauri::command]
pub async fn library_stats(
    store: State<'_, Arc<Store>>,
    assistant_id: String,
    artifacts: Option<bool>,
) -> Result<serde_json::Value, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || {
        if artifacts == Some(true) {
            store
                .assistant_images(&assistant_id)
                .map(serde_json::Value::Array)
        } else {
            store.library_stats(&assistant_id)
        }
    })
    .await
    .map_err(|_| "资料统计中断".to_owned())?
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TemporaryAction {
    Create {
        id: String,
        name: String,
        assistant_id: Option<String>,
        created_at: i64,
    },
    Get {
        id: String,
    },
    Delete {
        id: String,
    },
    Persist {
        id: String,
        extras: serde_json::Value,
    },
}

#[tauri::command]
pub(crate) async fn temporary_topic(
    window: tauri::WebviewWindow,
    quick: State<'_, crate::quick::Quick>,
    store: State<'_, Arc<Store>>,
    temporary: State<'_, crate::Temporary>,
    action: TemporaryAction,
) -> Result<Option<Topic>, String> {
    let memory = &temporary.store;
    match action {
        TemporaryAction::Create {
            id,
            name,
            assistant_id,
            created_at,
        } => {
            let assistant = assistant_id
                .as_deref()
                .map(|id| store.assistant(id))
                .transpose()?;
            let topic = Topic {
                id,
                title: name,
                assistant_id: assistant_id.unwrap_or_default(),
                updated_at: created_at,
                ..Default::default()
            };
            memory.create_temporary_topic(&topic, assistant.as_ref())?;
            let floating = window.label() == "quick";
            quick.track(&topic.id, floating);
            if floating && window.get_webview_window("quick").is_none() {
                quick.release(&topic.id);
                temporary.engine.discard_temporary(&topic.id)?;
                return Err("快捷助手已关闭。".into());
            }
            return Ok(Some(memory.topic(&topic.id)?));
        }
        TemporaryAction::Get { id } => return Ok(Some(memory.topic(&id)?)),
        TemporaryAction::Delete { id } => {
            temporary.engine.discard_temporary(&id)?;
            quick.release(&id);
        }
        TemporaryAction::Persist { id, extras } => {
            store.persist_temporary_topic(memory, &id, &extras)?;
            quick.release(&id);
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn change_payloads_preserve_topic_ownership_and_restore_destination() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let change = |payload| {
            serde_json::from_value::<Change>(payload)
                .unwrap()
                .apply(&store)
                .unwrap()
        };
        let first =
            change(json!({"kind":"createAssistant","name":"数学家","prompt":"检查推导"})).unwrap();
        let assistant = store.topic(&first).unwrap().assistant_id;
        assert_eq!(store.assistant(&assistant).unwrap().prompt, "检查推导");

        change(
            json!({"kind":"updateAssistant","id":assistant,"name":"数学家","prompt":"证明最优性"}),
        );
        assert_eq!(store.assistant(&assistant).unwrap().prompt, "证明最优性");
        let second =
            change(json!({"kind":"createTopic","assistantId":assistant,"title":"矩形"})).unwrap();
        assert_eq!(store.topic(&second).unwrap().assistant_id, assistant);
        change(json!({"kind":"renameTopic","id":second,"title":"最小矩形覆盖"}));
        change(json!({"kind":"archiveTopic","id":second,"archived":true}));
        assert!(store.topic(&second).unwrap().archived);
        assert_eq!(store.search("最小矩形").unwrap()[0].topic_id, second);

        store.select_topic(&first).unwrap();
        let restored = change(json!({"kind":"archiveTopic","id":second,"archived":false}));
        assert_eq!(restored.as_ref(), Some(&second));
        assert!(!store.topic(&second).unwrap().archived);
        change(json!({"kind":"deleteTopic","id":second}));
        assert!(store.topic(&second).is_err());
        assert!(store.topic(&first).is_ok());
        change(json!({"kind":"deleteAssistant","id":assistant}));
        assert!(store.topic(&first).is_err());
    }
}
