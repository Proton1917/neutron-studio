use neutron_core::store::Store;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

mod hotkeys;
use hotkeys::{CLIPBOARD, ENABLED, enabled};

const QUICK: &str = "quick";
const BOUNDS: &str = "ui.quick_assistant.bounds";

#[derive(Default)]
pub struct Quick {
    ready: AtomicBool,
    pinned: AtomicBool,
    return_to_main: AtomicBool,
    read_on_show: AtomicBool,
    topics: Mutex<HashMap<String, &'static str>>,
}

impl Quick {
    pub fn track(&self, id: &str, quick: bool) {
        self.topics
            .lock()
            .unwrap()
            .insert(id.to_owned(), if quick { QUICK } else { "main" });
    }

    pub fn release(&self, id: &str) {
        self.topics.lock().unwrap().remove(id);
    }

    pub fn owner(&self, id: &str) -> Option<&'static str> {
        self.topics.lock().unwrap().get(id).copied()
    }

    fn detach(&self) -> Vec<String> {
        self.topics
            .lock()
            .unwrap()
            .extract_if(|_, owner| *owner == QUICK)
            .map(|(id, _)| id)
            .collect()
    }
}

pub fn setup(app: &AppHandle) -> Result<(), String> {
    app.manage(Quick::default());
    let main = app.get_webview_window("main").ok_or("未找到主窗口。")?;
    let app = app.clone();
    main.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            hotkeys::clear();
            if let Some(quick) = app.get_webview_window(QUICK) {
                let _ = quick.destroy();
            }
        }
    });
    Ok(())
}

fn isolated() -> bool {
    std::env::var_os("NEUTRON_RS_DATA_DIR").is_some()
}

fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .unwrap()
        .clone();
    config.label = QUICK.into();
    config.title = "快捷助手".into();
    config.traffic_light_position = None;
    config.visible = false;
    config.focus = false;
    let mut size = (550., 400.);
    if let Ok(Some(saved)) = app.state::<Arc<Store>>().record("cache", BOUNDS)
        && let Ok([x, y, width, height]) = serde_json::from_value::<[f64; 4]>(saved)
    {
        config.center = false;
        config.x = Some(x);
        config.y = Some(y);
        size = (width.clamp(350., 1024.), height.clamp(380., 768.));
    }
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .inner_size(size.0, size.1)
        .min_inner_size(350., 380.)
        .max_inner_size(1024., 768.)
        .minimizable(false)
        .maximizable(false)
        .decorations(false)
        .visible_on_all_workspaces(!isolated())
        .skip_taskbar(true)
        .build()?;
    let app = app.clone();
    let bounds = Mutex::new(None);
    window.on_window_event(move |event| {
        let state = app.state::<Quick>();
        match event {
            WindowEvent::Focused(false) if !state.pinned.load(Ordering::Relaxed) => {
                if let Some(window) = app.get_webview_window(QUICK) {
                    let _ = window.hide();
                }
            }
            WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
                if let Some(window) = app.get_webview_window(QUICK)
                    && let (Ok(origin), Ok(size), Ok(scale)) = (
                        window.outer_position(),
                        window.outer_size(),
                        window.scale_factor(),
                    )
                {
                    let point = origin.to_logical::<f64>(scale);
                    let size = size.to_logical::<f64>(scale);
                    *bounds.lock().unwrap() = Some([point.x, point.y, size.width, size.height]);
                }
            }
            WindowEvent::Destroyed => {
                if let Some(rect) = bounds.lock().unwrap().take() {
                    let values = serde_json::Map::from_iter([(BOUNDS.into(), json!(rect))]);
                    let _ = app
                        .state::<Arc<Store>>()
                        .patch_records("cache", &values, &[]);
                }
                state.ready.store(false, Ordering::Relaxed);
                state.pinned.store(false, Ordering::Relaxed);
                state.read_on_show.store(false, Ordering::Relaxed);
                let topics = state.detach();
                let engine = app.state::<crate::Temporary>().engine.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    for id in topics {
                        let _ = engine.discard_temporary(&id);
                    }
                });
            }
            _ => {}
        }
    });
    Ok(window)
}

fn show(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle();
    let state = app.state::<Quick>();
    if let Some(main) = app.get_webview_window("main") {
        state
            .return_to_main
            .store(main.is_focused()?, Ordering::Relaxed);
    }
    let cursor = app.cursor_position()?;
    if let Some(display) = app.monitor_from_point(cursor.x, cursor.y)?
        && window.current_monitor()?.as_ref().map(|m| m.position()) != Some(display.position())
    {
        let work = display.work_area();
        let size = window.outer_size()?;
        window.set_position(PhysicalPosition::new(
            work.position.x + work.size.width.saturating_sub(size.width) as i32 / 2,
            work.position.y + work.size.height.saturating_sub(size.height) as i32 / 2,
        ))?;
    }
    let background =
        isolated() && std::env::var_os("NEUTRON_RS_BACKGROUND").is_some_and(|v| v == "1");
    if background && !app.config().app.windows[0].visible {
        return Ok(());
    }
    if background {
        window.set_always_on_bottom(true)?;
    } else {
        window.set_always_on_top(true)?;
    }
    window.show()?;
    if !background {
        window.set_focus()?;
    }
    state.read_on_show.store(!isolated(), Ordering::Relaxed);
    app.emit_to(QUICK, "quick-shown", ())
}

fn hide(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle();
    let state = app.state::<Quick>();
    state.read_on_show.store(false, Ordering::Relaxed);
    let restore = window.is_focused()? && state.return_to_main.load(Ordering::Relaxed);
    window.hide()?;
    if restore && let Some(main) = app.get_webview_window("main") {
        main.set_focus()?;
    }
    Ok(())
}

fn toggle(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(QUICK) {
        if !app.state::<Quick>().ready.load(Ordering::Relaxed) {
            window.destroy()
        } else if window.is_visible()? {
            hide(&window)
        } else {
            show(&window)
        }
    } else {
        create(app)?;
        Ok(())
    }
}

fn reveal_main(app: &AppHandle) -> tauri::Result<()> {
    if isolated() && !app.config().app.windows[0].visible {
        return Ok(());
    }
    if let Some(main) = app.get_webview_window("main") {
        if main.is_minimized()? {
            main.unminimize()?;
        }
        main.show()?;
        if !isolated() || app.config().app.windows[0].focusable {
            main.set_focus()?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    Sync,
    Toggle,
    Ready,
    Hide,
    Close,
    Pin { pinned: bool },
    Clipboard,
    Saved { id: String },
}

#[tauri::command]
pub async fn quick_assistant(window: WebviewWindow, action: Action) -> Result<Value, String> {
    let app = window.app_handle().clone();
    let quick = window.label() == QUICK;
    crate::desktop::on_main(&window, move |_| {
        let store = app.state::<Arc<Store>>();
        let state = app.state::<Quick>();
        let result = match action {
            Action::Sync if !quick => return register(&app, &store),
            Action::Toggle if !quick => toggle(&app),
            Action::Close if !quick && enabled(&store, ENABLED)? => {
                app.get_webview_window(QUICK).map_or(Ok(()), |w| hide(&w))
            }
            Action::Close => app
                .get_webview_window(QUICK)
                .map_or(Ok(()), |w| w.destroy()),
            _ if !quick => return Err("此操作只适用于快捷助手。".into()),
            _ => {
                let panel = app.get_webview_window(QUICK).ok_or("快捷助手已关闭。")?;
                match action {
                    Action::Ready => {
                        state.ready.store(true, Ordering::Relaxed);
                        show(&panel)
                    }
                    Action::Hide => hide(&panel),
                    Action::Pin { pinned } => {
                        state.pinned.store(pinned, Ordering::Relaxed);
                        Ok(())
                    }
                    Action::Clipboard => {
                        if !state.read_on_show.swap(false, Ordering::Relaxed)
                            || !enabled(&store, ENABLED)?
                            || !enabled(&store, CLIPBOARD)?
                            || !panel.is_visible().unwrap_or(false)
                            || !panel.is_focused().unwrap_or(false)
                        {
                            return Ok(Value::Null);
                        }
                        // SAFETY: AppKit exports the plain-text type as an immutable NSString.
                        let text = NSPasteboard::generalPasteboard()
                            .stringForType(unsafe { NSPasteboardTypeString });
                        return Ok(json!(text.map(|s| s.to_string())));
                    }
                    Action::Saved { id } => {
                        let topic = store.topic(&id)?;
                        reveal_main(&app)
                            .and_then(|_| {
                                app.emit_to(
                                    "main",
                                    "quick-saved",
                                    json!({"id": id, "title": topic.title}),
                                )
                            })
                            .and_then(|_| panel.destroy())
                    }
                    _ => return Err("窗口操作无效。".into()),
                }
            }
        };
        result.map(|_| Value::Null).map_err(|e| e.to_string())
    })
    .await
}

fn register(app: &AppHandle, store: &Store) -> Result<Value, String> {
    if isolated() {
        hotkeys::clear();
        return Ok(json!({"active": [], "conflicts": []}));
    }
    let app = app.clone();
    hotkeys::register(store, move |setting| {
        if setting == hotkeys::SHORTCUT {
            let _ = app.emit("desktop-action", "quick");
        } else if let Some(main) = app.get_webview_window("main") {
            if main.is_focused().unwrap_or(false) {
                let _ = main.hide();
            } else {
                let _ = reveal_main(&app);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_quick_discards_late_updates_without_detaching_main_drafts() {
        let state = Quick::default();
        state.track("draft", false);
        state.track("transient", true);
        state.track("saved", true);
        state.release("saved");
        assert_eq!(state.owner("transient"), Some("quick"));
        assert_eq!(state.detach(), ["transient"]);
        assert_eq!(state.owner("transient"), None);
        assert_eq!(state.owner("draft"), Some("main"));
    }
}
