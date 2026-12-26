use std::sync::Arc;

use neutron_core::{
    model::{Assistant, Topic},
    store::{SearchHit, Store},
};
use serde::{Deserialize, Serialize};
use tauri::State;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryIndex {
    assistants: Vec<Assistant>,
    topics: Vec<Topic>,
    topic_id: Option<String>,
}

#[tauri::command]
pub async fn library_index(store: State<'_, Arc<Store>>) -> Result<LibraryIndex, String> {
    Ok(LibraryIndex {
        assistants: store.assistants()?,
        topics: store.topics()?,
        topic_id: store.selected_topic()?,
    })
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Change {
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
) -> Result<Option<String>, String> {
    change.apply(&store)
}

#[tauri::command]
pub async fn library_search(
    store: State<'_, Arc<Store>>,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    let store = Arc::clone(store.inner());
    tauri::async_runtime::spawn_blocking(move || store.search(&query))
        .await
        .map_err(|_| "搜索任务已中断".to_string())?
}

#[tauri::command]
pub async fn select_topic(store: State<'_, Arc<Store>>, topic_id: String) -> Result<(), String> {
    store.select_topic(&topic_id)
}

#[tauri::command]
pub async fn select_branch(
    store: State<'_, Arc<Store>>,
    topic_id: String,
    message_id: String,
) -> Result<(), String> {
    store.select_branch(&topic_id, &message_id)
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
