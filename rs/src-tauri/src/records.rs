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
    tokio::task::spawn_blocking(move || patch_from_renderer(&store, &scope, &updates, &deletions))
        .await
        .map_err(|_| "保存应用资料中断")?
}

fn patch_from_renderer(
    store: &Store,
    scope: &str,
    updates: &Map<String, Value>,
    deletions: &[String],
) -> Result<(), String> {
    if matches!(
        scope,
        crate::system_options::TOOL_SCOPE
            | crate::export::ACCESS_SCOPE
            | "legacy-import"
            | "library-version"
    ) {
        return Err("此类资料只能由对应的本机服务更新。".into());
    }
    store.patch_records(scope, updates, deletions)?;
    if scope == "preferences"
        && (updates.contains_key(PREVENT_SLEEP) || deletions.iter().any(|key| key == PREVENT_SLEEP))
    {
        sync_power_preference(store)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn generic_writes_cannot_replace_or_delete_native_records() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let saved = Map::from_iter([("entry".to_owned(), json!("original"))]);
        let changed = Map::from_iter([("entry".to_owned(), json!("changed"))]);
        for scope in [
            "external_tools",
            crate::export::ACCESS_SCOPE,
            "legacy-import",
            "library-version",
        ] {
            store.patch_records(scope, &saved, &[]).unwrap();
            assert!(patch_from_renderer(&store, scope, &changed, &[]).is_err());
            assert!(patch_from_renderer(&store, scope, &Map::new(), &["entry".into()]).is_err());
            assert_eq!(
                store.record(scope, "entry").unwrap(),
                Some(json!("original"))
            );
        }
        patch_from_renderer(&store, "preferences", &changed, &[]).unwrap();
        assert_eq!(
            store.record("preferences", "entry").unwrap(),
            Some(json!("changed"))
        );
    }
}
