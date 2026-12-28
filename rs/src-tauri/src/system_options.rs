use crate::files;
use neutron_core::{mcp::STDIO_PATH, store::Store};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSBundle, NSError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Manager, WebviewWindow};

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum LoginAction {
    Status,
    Enable,
    Disable,
    OpenSettings,
}

#[derive(Serialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum LoginStatus {
    Disabled,
    Enabled,
    RequiresApproval,
    Unavailable,
    Isolated,
}

fn status(service: &AnyObject) -> LoginStatus {
    // SAFETY: SMAppService.status returns SMAppServiceStatus (NSInteger).
    let value: isize = unsafe { msg_send![service, status] };
    match value {
        0 => LoginStatus::Disabled,
        1 => LoginStatus::Enabled,
        2 => LoginStatus::RequiresApproval,
        _ => LoginStatus::Unavailable,
    }
}

fn login_action(action: LoginAction) -> Result<LoginStatus, String> {
    // SAFETY: ServiceManagement provides mainAppService on macOS 13 and later.
    let service: Retained<AnyObject> = unsafe { msg_send![class!(SMAppService), mainAppService] };
    let previous = status(&service);
    let enabling = action == LoginAction::Enable;
    // SAFETY: Both operations return BOOL with an autoreleased NSError on failure.
    let result: Result<(), Retained<NSError>> = unsafe {
        match (action, &previous) {
            (LoginAction::Enable, LoginStatus::Disabled) => {
                msg_send![&*service, registerAndReturnError: _]
            }
            (LoginAction::Disable, LoginStatus::Enabled | LoginStatus::RequiresApproval) => {
                msg_send![&*service, unregisterAndReturnError: _]
            }
            (LoginAction::OpenSettings, _) => {
                let _: () = msg_send![class!(SMAppService), openSystemSettingsLoginItems];
                return Ok(previous);
            }
            _ => return Ok(previous),
        }
    };
    let current = status(&service);
    if !enabling || current != LoginStatus::RequiresApproval {
        result.map_err(|error| error.localizedDescription().to_string())?;
    }
    Ok(current)
}

#[tauri::command]
pub async fn login_item(window: WebviewWindow, action: LoginAction) -> Result<LoginStatus, String> {
    files::main_only(&window)?;
    if std::env::var_os("NEUTRON_RS_DATA_DIR").is_some() {
        return Ok(LoginStatus::Isolated);
    }
    let identifier = window.config().identifier.clone();
    crate::desktop::on_main(&window, move |_| {
        let bundle = NSBundle::mainBundle();
        if !bundle
            .bundleIdentifier()
            .is_some_and(|value| value.to_string() == identifier)
        {
            return Ok(LoginStatus::Unavailable);
        }
        login_action(action)
    })
    .await
}

pub(crate) const TOOL_SCOPE: &str = "external_tools";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ToolAction {
    Inspect { names: Vec<String> },
    Add,
    Remove { name: String },
    Resolve { name: String },
}

#[derive(Debug, Serialize)]
pub struct Tool {
    name: String,
    path: Option<PathBuf>,
    custom: bool,
    available: bool,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(path) = CString::new(path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    // SAFETY: access reads a NUL-terminated path without launching the selected program.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

fn selected_path(name: &str, saved: &Value) -> Result<PathBuf, String> {
    let path = Path::new(saved.as_str().unwrap_or_default());
    if !path.is_absolute() || path.file_name().and_then(|v| v.to_str()) != Some(name) {
        return Err("工具名称和路径不匹配。".into());
    }
    Ok(path.to_owned())
}

fn inspect(name: String, saved: Option<&Value>, search: &str) -> Result<Tool, String> {
    if !valid_name(&name) {
        return Err("无效的工具名称。".into());
    }
    let path = match saved {
        Some(value) => Some(selected_path(&name, value)?),
        None => std::env::split_paths(search)
            .map(|dir| dir.join(&name))
            .find(|path| executable(path)),
    };
    let available = path.as_deref().is_some_and(executable);
    Ok(Tool {
        name,
        path,
        custom: saved.is_some(),
        available,
    })
}

fn add_tool(store: &Store, path: PathBuf) -> Result<Tool, String> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("工具文件名无效。")?;
    let value = Value::String(path.to_str().ok_or("工具路径无效。")?.to_owned());
    let tool = inspect(name.to_owned(), Some(&value), STDIO_PATH)?;
    if !tool.available {
        return Err("请选择具有执行权限的普通文件。".into());
    }
    if store.record(TOOL_SCOPE, name)?.is_some() {
        return Err("已添加同名工具。要更换路径，请先移除原关联。".into());
    }
    store.patch_records(TOOL_SCOPE, &Map::from_iter([(name.to_owned(), value)]), &[])?;
    Ok(tool)
}

fn tools(
    store: &Store,
    action: ToolAction,
    selection: Option<PathBuf>,
) -> Result<Vec<Tool>, String> {
    match action {
        ToolAction::Inspect { mut names } => {
            let saved = store.records(TOOL_SCOPE)?;
            for name in saved.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            names
                .into_iter()
                .map(|name| {
                    let value = saved.get(&name);
                    inspect(name, value, STDIO_PATH)
                })
                .collect()
        }
        ToolAction::Add => selection
            .into_iter()
            .map(|path| add_tool(store, path))
            .collect(),
        ToolAction::Remove { name } => {
            store.patch_records(TOOL_SCOPE, &Map::new(), &[name])?;
            Ok(Vec::new())
        }
        ToolAction::Resolve { name } => {
            let Some(value) = store.record(TOOL_SCOPE, &name)? else {
                return Ok(Vec::new());
            };
            let tool = inspect(name, Some(&value), STDIO_PATH)?;
            if !tool.available {
                return Err("所选工具已失效，请在环境依赖中重新关联。".into());
            }
            Ok(vec![tool])
        }
    }
}

#[tauri::command]
pub async fn external_tools(
    window: WebviewWindow,
    action: ToolAction,
) -> Result<Vec<Tool>, String> {
    files::main_only(&window)?;
    let selection = if matches!(action, ToolAction::Add) {
        files::panel(&window, |mtm| files::select(mtm, false, false, &[]))
            .await?
            .pop()
    } else {
        None
    };
    let store = window.state::<Arc<Store>>().inner().clone();
    tokio::task::spawn_blocking(move || tools(&store, action, selection))
        .await
        .map_err(|_| "无法读取本机工具信息。")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::sel;

    #[test]
    fn service_management_supports_the_login_item_api() {
        let service = class!(SMAppService);
        assert!(service.class_method(sel!(mainAppService)).is_some());
        assert!(
            service
                .class_method(sel!(openSystemSettingsLoginItems))
                .is_some()
        );
        assert!(service.instance_method(sel!(status)).is_some());
        assert!(
            service
                .instance_method(sel!(registerAndReturnError:))
                .is_some()
        );
        assert!(
            service
                .instance_method(sel!(unregisterAndReturnError:))
                .is_some()
        );
    }

    #[test]
    fn command_lookup_requires_an_executable_in_the_search_path() {
        let program = std::env::current_exe().unwrap();
        let name = program.file_name().unwrap().to_str().unwrap();
        let search = program.parent().unwrap().to_str().unwrap();
        assert_eq!(
            inspect(name.into(), None, search).unwrap().path,
            Some(program.clone())
        );
        assert!(
            !inspect("Cargo.toml".into(), None, env!("CARGO_MANIFEST_DIR"))
                .unwrap()
                .available
        );
        for name in ["../secret", ".", "/bin/sh", "name;echo", "-option"] {
            assert!(inspect(name.into(), None, search).is_err());
        }
        let stale = Value::String(program.join(name).to_str().unwrap().to_owned());
        let tool = inspect(name.into(), Some(&stale), search).unwrap();
        assert!(tool.custom && !tool.available);
    }

    #[test]
    fn cancel_link_and_unlink_preserve_the_executable() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let program = std::env::current_exe().unwrap();
        let name = program.file_name().unwrap().to_str().unwrap().to_owned();
        let resolve = || tools(&store, ToolAction::Resolve { name: name.clone() }, None);
        assert!(tools(&store, ToolAction::Add, None).unwrap().is_empty());
        assert!(resolve().unwrap().is_empty());
        assert!(
            add_tool(
                &store,
                Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")
            )
            .is_err()
        );
        tools(&store, ToolAction::Add, Some(program.clone())).unwrap();
        assert!(add_tool(&store, program.clone()).is_err());
        assert_eq!(resolve().unwrap()[0].path, Some(program.clone()));
        let shown = tools(
            &store,
            ToolAction::Inspect {
                names: vec![name.clone()],
            },
            None,
        )
        .unwrap();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].custom && shown[0].available);
        tools(&store, ToolAction::Remove { name: name.clone() }, None).unwrap();
        assert!(resolve().unwrap().is_empty());
        assert!(executable(&program));
    }
}
