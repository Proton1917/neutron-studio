use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};
use tauri::{
    AppHandle, Builder, Emitter, LogicalSize, Manager, Url, WebviewWindow, WindowEvent, Wry,
    menu::{Menu, MenuBuilder, MenuItem, SubmenuBuilder},
};

#[path = "geometry.rs"]
mod geometry;
#[path = "window.rs"]
mod window;
pub(crate) use window::on_main;

fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let action =
        |id, title, accelerator| MenuItem::with_id(app, id, title, true, Some(accelerator));
    let application = SubmenuBuilder::new(app, "Neutron Studio RS")
        .item(&action("settings", "设置…", "CmdOrCtrl+Comma")?)
        .separator()
        .services_with_text("服务")
        .separator()
        .hide_with_text("隐藏 Neutron Studio RS")
        .hide_others_with_text("隐藏其他应用")
        .show_all_with_text("全部显示")
        .separator()
        .quit_with_text("退出 Neutron Studio RS")
        .build()?;
    let files = SubmenuBuilder::new(app, "文件")
        .text("files", "文件库")
        .text("legacy", "旧版资料与导入…")
        .build()?;
    let chat = SubmenuBuilder::new(app, "对话")
        .text("new-topic", "新建话题")
        .text("rename-topic", "重命名话题…")
        .text("search", "搜索消息…")
        .text("quick", "快捷助手…")
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .undo_with_text("撤销")
        .redo_with_text("重做")
        .separator()
        .cut_with_text("剪切")
        .copy_with_text("复制")
        .paste_with_text("粘贴")
        .select_all_with_text("全选")
        .build()?;
    let view = SubmenuBuilder::new(app, "显示")
        .item(&action("reload", "重新加载", "CmdOrCtrl+R")?)
        .separator()
        .item(&action("app.zoom.reset", "实际大小", "CmdOrCtrl+0")?)
        .item(&action("app.zoom.in", "放大", "CmdOrCtrl+Equal")?)
        .item(&action("app.zoom.out", "缩小", "CmdOrCtrl+Minus")?)
        .separator()
        .fullscreen_with_text("切换全屏")
        .build()?;
    let window = SubmenuBuilder::new(app, "窗口")
        .text("toggle-sidebar", "显示或隐藏侧栏")
        .separator()
        .minimize_with_text("最小化")
        .maximize_with_text("缩放")
        .bring_all_to_front_with_text("前置全部窗口")
        .separator()
        .close_window_with_text("关闭窗口")
        .build()?;
    MenuBuilder::new(app)
        .items(&[&application, &files, &chat, &edit, &view, &window])
        .build()
}

fn local_url(url: &Url, dev: bool) -> bool {
    url.host_str() == Some("localhost")
        && url.username().is_empty()
        && url.password().is_none()
        && ((url.scheme() == "tauri" && url.port().is_none())
            || (dev && url.scheme() == "http" && url.port() == Some(1420)))
}

pub fn configure(builder: Builder<Wry>) -> Builder<Wry> {
    let fullscreen = AtomicBool::new(false);
    let navigation = tauri::plugin::Builder::<Wry>::new("navigation")
        .on_navigation(|view, url| {
            local_url(url, tauri::is_dev()) || crate::mcp_packages::allows_frame(view.label(), url)
        })
        .on_window_ready(geometry::restore)
        .on_event(geometry::on_exit)
        .build();

    builder
        .plugin(navigation)
        .menu(menu)
        .on_menu_event(|app, event| {
            let action = event.id().as_ref();
            if action == "reload" {
                if let Some(main) = app.get_webview_window("main") {
                    let _ = main.reload();
                }
            } else if matches!(
                action,
                "settings"
                    | "new-topic"
                    | "rename-topic"
                    | "search"
                    | "quick"
                    | "toggle-sidebar"
                    | "files"
                    | "legacy"
                    | "app.zoom.in"
                    | "app.zoom.out"
                    | "app.zoom.reset"
            ) {
                let _ = app.emit("desktop-action", action);
            }
        })
        .on_window_event(move |window, event| {
            if window.label() != "main" {
                return;
            }
            geometry::on_window_event(window, event);
            let payload = match event {
                WindowEvent::Focused(value) => json!({"kind":"focus","value":value}),
                WindowEvent::Moved(p) => {
                    let Ok(scale) = window.scale_factor() else {
                        return;
                    };
                    let position = p.to_logical::<i32>(scale);
                    json!({"kind":"move","x":position.x,"y":position.y})
                }
                WindowEvent::Resized(_) => {
                    let Ok(value) = window.is_fullscreen() else {
                        return;
                    };
                    if fullscreen.swap(value, Ordering::Relaxed) == value {
                        return;
                    }
                    json!({"kind":"fullscreen","value":value})
                }
                _ => return,
            };
            let _ = window.emit("desktop-window", payload);
        })
}

fn main_only(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("仅主窗口可执行此操作。".into())
    }
}

fn app_info(app: &AppHandle) -> Result<Value, String> {
    let dir = crate::data_dir(app)?;
    let isolated = std::env::var_os("NEUTRON_RS_DATA_DIR").is_some();
    let paths = app.path();
    let (home, logs) = if isolated {
        (dir.clone(), dir.join("logs"))
    } else {
        (
            paths.home_dir().map_err(|_| "无法定位主目录。")?,
            paths.app_log_dir().map_err(|_| "无法定位日志目录。")?,
        )
    };
    let executable = std::env::current_exe().map_err(|_| "无法定位应用程序。")?;
    let install = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"));
    // Standalone executables have no macOS bundle. The renderer represents an absent
    // catalog by an empty resources path and can still display the data and log paths.
    let resources = match paths.resource_dir() {
        Ok(path) => path,
        Err(_) if install.is_none() => PathBuf::new(),
        Err(_) => return Err("无法定位应用资源。".into()),
    };
    let root = install.unwrap_or(executable.as_path());
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        std::env::consts::ARCH
    };
    Ok(json!({
        "version":app.package_info().version.to_string(), "isPackaged":install.is_some(),
        "appPath":root, "homePath":home, "configPath":dir,
        "appDataPath":dir, "resourcesPath":resources, "logsPath":logs, "arch":arch,
        "isPortable":false, "installPath":executable.parent().map(PathBuf::from).unwrap_or_default()
    }))
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Info {
    App,
    Hostname,
    Fonts,
    ScreenCaptureStatus,
    RequestScreenCapture,
}

#[tauri::command]
pub async fn desktop_info(window: WebviewWindow, request: Info) -> Result<Value, String> {
    main_only(&window)?;
    match request {
        Info::App => app_info(window.app_handle()),
        Info::Hostname => {
            let mut name = [0_u8; 256];
            // SAFETY: the buffer is writable for the specified length.
            if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
                return Err("无法读取主机名。".into());
            }
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            Ok(json!(String::from_utf8_lossy(&name[..end])))
        }
        Info::Fonts => window::on_main(&window, |mtm| Ok(json!(window::font_families(mtm)))).await,
        Info::ScreenCaptureStatus | Info::RequestScreenCapture => {
            let request = matches!(request, Info::RequestScreenCapture);
            window::on_main(&window, move |_| {
                // SAFETY: CoreGraphics accepts no arguments. Only the explicit request may prompt.
                let status = unsafe {
                    if CGPreflightScreenCaptureAccess() {
                        "authorized"
                    } else if !request {
                        "not-determined"
                    } else if CGRequestScreenCaptureAccess() {
                        "authorized"
                    } else {
                        "denied"
                    }
                };
                Ok(json!(status))
            })
            .await
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WindowAction {
    Close,
    Reload,
    Relaunch,
    Fullscreen,
    IsFocused,
    CanWrite { path: PathBuf },
    RevealData { logs: bool },
    SetFullscreen { value: bool },
    Minimum { width: f64, height: f64 },
    ResetMinimum,
    Devtools,
    ScreenCaptureSettings,
}

#[tauri::command]
pub async fn desktop_window(window: WebviewWindow, action: WindowAction) -> Result<Value, String> {
    main_only(&window)?;
    match action {
        WindowAction::Close => window.close(),
        WindowAction::Reload => window.reload(),
        WindowAction::IsFocused => {
            return window
                .is_focused()
                .map(Value::Bool)
                .map_err(|e| e.to_string());
        }
        WindowAction::CanWrite { path } => {
            if !path.is_absolute() {
                return Err("需要绝对目录路径。".into());
            }
            let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
                .map_err(|_| "目录路径无效。")?;
            // SAFETY: access only checks permissions and name is a live, terminated C string.
            return Ok(Value::Bool(
                unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0,
            ));
        }
        WindowAction::RevealData { logs } => {
            let paths = app_info(window.app_handle())?;
            let path = paths[if logs { "logsPath" } else { "appDataPath" }]
                .as_str()
                .ok_or("无法定位资料目录。")?;
            launch(path, true).await?;
            Ok(())
        }
        WindowAction::Relaunch => {
            window.app_handle().request_restart();
            Ok(())
        }
        WindowAction::Fullscreen => {
            return window
                .is_fullscreen()
                .map(Value::Bool)
                .map_err(|e| e.to_string());
        }
        WindowAction::SetFullscreen { value } => window.set_fullscreen(value),
        WindowAction::Minimum { .. } | WindowAction::ResetMinimum => {
            let config = window
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .ok_or("缺少主窗口配置。")?;
            let default = LogicalSize::new(
                config.min_width.unwrap_or(560.),
                config.min_height.unwrap_or(480.),
            );
            let size = match action {
                WindowAction::Minimum { width, height } if width <= 0. || height <= 0. => {
                    return Err("无效窗口尺寸。".into());
                }
                WindowAction::Minimum { width, height } if width >= default.width => {
                    LogicalSize::new(width, height)
                }
                _ => default,
            };
            let size = geometry::limit_minimum(size, window.current_monitor().ok().flatten());
            window.set_min_size(Some(size))
        }
        WindowAction::Devtools => {
            #[cfg(debug_assertions)]
            {
                if window.is_devtools_open() {
                    window.close_devtools();
                } else {
                    window.open_devtools();
                }
                Ok(())
            }
            #[cfg(not(debug_assertions))]
            return Err("签名发行版未启用开发者工具。".into());
        }
        WindowAction::ScreenCaptureSettings => {
            launch(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                true,
            )
            .await?;
            Ok(())
        }
    }
    .map_err(|e| e.to_string())?;
    Ok(Value::Null)
}

async fn launch(url: &str, activate: bool) -> Result<(), String> {
    let mut open = Command::new("/usr/bin/open");
    if !activate {
        open.arg("-g");
    }
    open.arg(url);
    tokio::task::spawn_blocking(move || open.output())
        .await
        .map_err(|_| "打开链接的任务已中断。")?
        .map_err(|_| "无法启动系统打开服务。")
        .and_then(|result| {
            if result.status.success() {
                Ok(())
            } else {
                Err("没有可以打开此链接的应用。")
            }
        })
        .map_err(str::to_owned)
}

fn external(raw: &str) -> Result<(Url, bool), &'static str> {
    const INVALID: &str = "无法打开不受支持的链接。";
    if raw.trim() != raw || raw.chars().any(char::is_control) || raw.contains('\\') {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(INVALID);
    }
    let host = url.host_str().unwrap_or("");
    let path = url.path();
    let confirmation = match url.scheme() {
        "http" | "https" if !host.is_empty() => false,
        "mailto" if !path.is_empty() && host.is_empty() => false,
        _ if url.port().is_some() => return Err(INVALID),
        "obsidian" if matches!(host, "open" | "new") && path.is_empty() => true,
        "siyuan" if host == "blocks" && path.strip_prefix('/').is_some_and(valid_part) => true,
        "zotero" if zotero_path(host, path) => true,
        "vscode" | "vscode-insiders" | "cursor" | "zed"
            if host == "file" && path.starts_with('/') =>
        {
            true
        }
        _ => return Err(INVALID),
    };
    Ok((url, confirmation))
}

fn valid_part(value: &str) -> bool {
    if value.is_empty() || value.contains('/') {
        return false;
    }
    for suffix in value.split('%').skip(1) {
        let Some(code) = suffix.get(..2).and_then(|s| u8::from_str_radix(s, 16).ok()) else {
            return false;
        };
        if code.is_ascii_control() || matches!(code, b'/' | b'\\' | b'?' | b'#') {
            return false;
        }
    }
    true
}

fn zotero_path(host: &str, path: &str) -> bool {
    let parts: Vec<_> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
    if !parts.iter().all(|part| valid_part(part)) {
        return false;
    }
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    let rest = match parts.as_slice() {
        ["library", rest @ ..] => rest,
        ["groups", group, rest @ ..] if digits(group) => rest,
        ["items", _] => return host == "select",
        [item, page] => {
            return host == "open-pdf"
                && digits(page)
                && item
                    .split_once('_')
                    .is_some_and(|(id, key)| digits(id) && !key.is_empty());
        }
        _ => return false,
    };
    match host {
        "open-pdf" => matches!(rest, ["items", _]),
        "select" => matches!(
            rest,
            ["items" | "collections" | "searches", _] | ["collections" | "searches", _, "items", _]
        ),
        _ => false,
    }
}

#[tauri::command]
pub async fn desktop_open(
    window: WebviewWindow,
    url: String,
    activate: bool,
) -> Result<(), String> {
    main_only(&window)?;
    let (url, confirm) = external(&url)?;
    if confirm {
        let destination = url.to_string();
        if !window::on_main(&window, move |mtm| {
            Ok(window::confirm_external(mtm, &destination))
        })
        .await?
        {
            return Ok(());
        }
    }
    launch(url.as_str(), activate).await
}

#[tauri::command]
pub async fn desktop_popup(
    window: WebviewWindow,
    items: Vec<window::Item>,
    point: Option<window::Point>,
) -> Result<Option<u32>, String> {
    main_only(&window)?;
    window::popup(window, items, point).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_origins_are_pinned() {
        for (url, dev, allowed) in [
            ("tauri://localhost/index.html", false, true),
            ("http://localhost:1420/", true, true),
            ("http://localhost:1420/", false, false),
            ("http://localhost:3000", true, false),
            ("tauri://example.invalid", false, false),
            ("tauri://localhost:4000", false, false),
        ] {
            assert_eq!(local_url(&Url::parse(url).unwrap(), dev), allowed);
        }
    }

    #[test]
    fn only_safe_links_reach_the_launcher_and_custom_protocols_require_confirmation() {
        for url in [
            "https://example.org/path?q=x",
            "http://localhost:8080/",
            "mailto:user@example.org",
        ] {
            assert!(!external(url).unwrap().1);
        }
        for url in [
            "zotero://open-pdf/library/items/id",
            "obsidian://open?vault=a",
            "siyuan://blocks/id",
            "vscode://file/path",
        ] {
            assert!(external(url).unwrap().1);
        }
        for url in [
            "-a Test",
            "file:///etc",
            "https://name@example.org/",
            "javascript:alert(1)",
            "vscode://extensions/unknown",
            "zotero://open-pdf/groups/x/items/a",
            "zotero://select/items/a%2Fb",
            "siyuan://blocks/one/two",
            "siyuan://blocks//two",
            "zotero://select/items/a%0Fb",
            "zotero://select/items/%xx",
            "obsidian://delete?vault=a",
            "x-apple.systempreferences:foo",
        ] {
            assert!(external(url).is_err(), "{url}");
        }
    }
}
