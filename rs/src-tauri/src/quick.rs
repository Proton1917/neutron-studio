use neutron_core::store::Store;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

const QUICK: &str = "quick";
const BOUNDS: &str = "ui.quick_assistant.bounds";
const ENABLED: &str = "feature.quick_assistant.enabled";
const CLIPBOARD: &str = "feature.quick_assistant.read_clipboard_at_startup";
const SHORTCUT: &str = "shortcut.quick_assistant.toggle";
const MAIN_SHORTCUT: &str = "shortcut.app.window.show";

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
            HOTKEYS.with(|keys| keys.borrow_mut().take());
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

fn enabled(store: &Store, key: &str) -> Result<bool, String> {
    Ok(store.record("preferences", key)? == Some(Value::Bool(true)))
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

// Carbon delivers only the combinations registered here. No event tap or input monitoring.
type Handle = *mut c_void;
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HotKeyId {
    signature: u32,
    id: u32,
}
#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}
const SIGNATURE: u32 = u32::from_be_bytes(*b"NRsq");
const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const PRESSED: u32 = 5;
const RELEASED: u32 = 6;
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn RegisterEventHotKey(
        key: u32,
        modifiers: u32,
        id: HotKeyId,
        target: Handle,
        flags: u32,
        out: *mut Handle,
    ) -> i32;
    fn UnregisterEventHotKey(key: Handle) -> i32;
    fn GetApplicationEventTarget() -> Handle;
    fn InstallEventHandler(
        target: Handle,
        handler: unsafe extern "C" fn(Handle, Handle, Handle) -> i32,
        count: u32,
        types: *const EventType,
        data: Handle,
        out: *mut Handle,
    ) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn GetEventKind(event: Handle) -> u32;
    fn GetEventParameter(
        event: Handle,
        name: u32,
        kind: u32,
        actual_type: *mut u32,
        size: u32,
        actual_size: *mut u32,
        value: *mut HotKeyId,
    ) -> i32;
}

struct KeyHandler {
    app: AppHandle,
    held: Cell<u32>,
}

unsafe extern "C" fn hot_key(_: Handle, event: Handle, context: Handle) -> i32 {
    let mut key = HotKeyId::default();
    // SAFETY: Carbon owns the event, and supplies the hot-key ID in its direct object.
    let status = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            ptr::null_mut(),
            size_of::<HotKeyId>() as u32,
            ptr::null_mut(),
            &mut key,
        )
    };
    if status != 0 || key.signature != SIGNATURE {
        return -9874;
    }
    // SAFETY: HotKeys holds this allocation until its handler has been removed.
    let handler = unsafe { &*context.cast::<KeyHandler>() };
    let held = handler.held.get();
    if unsafe { GetEventKind(event) } == RELEASED {
        handler.held.set(held & !key.id);
        return 0;
    }
    if held & key.id != 0 {
        return 0;
    }
    handler.held.set(held | key.id);
    let app = &handler.app;
    if key.id == 1 {
        let _ = app.emit("desktop-action", "quick");
    } else if let Some(main) = app.get_webview_window("main") {
        if main.is_focused().unwrap_or(false) {
            let _ = main.hide();
        } else {
            let _ = reveal_main(app);
        }
    }
    0
}

struct HotKeys {
    owner: Box<KeyHandler>,
    handler: Handle,
    keys: Vec<Handle>,
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        // SAFETY: Registered handles are retained only here, on the main event loop.
        unsafe {
            for key in self.keys.drain(..) {
                UnregisterEventHotKey(key);
            }
            if !self.handler.is_null() {
                RemoveEventHandler(self.handler);
            }
        }
    }
}

thread_local! {
    static HOTKEYS: RefCell<Option<HotKeys>> = const { RefCell::new(None) };
}

fn code(key: &str) -> Option<u32> {
    // macOS virtual key codes from HIToolbox/Events.h.
    const LETTERS: [u32; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    const DIGITS: [u32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const FUNCTION: [u32; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    Some(match key.as_bytes() {
        [b'A'..=b'Z'] => LETTERS[(key.as_bytes()[0] - b'A') as usize],
        [b'0'..=b'9'] => DIGITS[(key.as_bytes()[0] - b'0') as usize],
        _ => match key {
            "=" => 24,
            "-" => 27,
            "]" => 30,
            "[" => 33,
            "'" => 39,
            ";" => 41,
            "\\" => 42,
            "," => 43,
            "/" => 44,
            "." => 47,
            "Tab" => 48,
            "Space" => 49,
            "`" => 50,
            "Backspace" => 51,
            "Escape" => 53,
            "Enter" => 36,
            "numenter" => 76,
            "numadd" => 69,
            "numsub" => 78,
            "Insert" => 114,
            "Home" => 115,
            "PageUp" => 116,
            "Delete" => 117,
            "End" => 119,
            "PageDown" => 121,
            "Left" => 123,
            "Right" => 124,
            "Down" => 125,
            "Up" => 126,
            _ => *FUNCTION.get(
                key.strip_prefix('F')?
                    .parse::<usize>()
                    .ok()?
                    .checked_sub(1)?,
            )?,
        },
    })
}

fn binding(value: &Value) -> Option<(u32, u32)> {
    let mut mods = 0;
    let mut key = None;
    for part in value.get("binding")?.as_array()? {
        let token = part.as_str()?;
        let mask = match token {
            "CommandOrControl" | "Command" | "Meta" => 1 << 8,
            "Shift" => 1 << 9,
            "Alt" => 1 << 11,
            "Ctrl" => 1 << 12,
            _ if key.is_none() => {
                key = Some(code(token)?);
                continue;
            }
            _ => return None,
        };
        if mods & mask != 0 {
            return None;
        }
        mods |= mask;
    }
    if mods == 0
        && !matches!(
            value["binding"][0].as_str()?.as_bytes(),
            [b'F', b'1'..=b'9', ..]
        )
    {
        return None;
    }
    Some((key?, mods))
}

fn requested(store: &Store, key: &str) -> Result<Option<Value>, String> {
    if key == SHORTCUT && !enabled(store, ENABLED)? {
        return Ok(None);
    }
    Ok(store
        .record("preferences", key)?
        .filter(|v| v["enabled"] == true))
}

fn register(app: &AppHandle, store: &Store) -> Result<Value, String> {
    HOTKEYS.with(|keys| keys.borrow_mut().take());
    if isolated() {
        return Ok(json!({"active": [], "conflicts": []}));
    }
    let mut active = vec![];
    let mut conflicts = vec![];
    let mut hot = HotKeys {
        owner: Box::new(KeyHandler {
            app: app.clone(),
            held: Cell::new(0),
        }),
        keys: vec![],
        handler: ptr::null_mut(),
    };
    for (setting, id) in [(SHORTCUT, 1), (MAIN_SHORTCUT, 2)] {
        let Some(value) = requested(store, setting)? else {
            continue;
        };
        let Some((code, mods)) = binding(&value) else {
            conflicts.push(setting);
            continue;
        };
        let mut key = ptr::null_mut();
        // SAFETY: Carbon installs on the current main loop; this Box and all registrations share one lifetime.
        unsafe {
            let target = GetApplicationEventTarget();
            if hot.handler.is_null() {
                let types = [PRESSED, RELEASED].map(|kind| EventType {
                    class: KEYBOARD,
                    kind,
                });
                if InstallEventHandler(
                    target,
                    hot_key,
                    types.len() as u32,
                    types.as_ptr(),
                    ptr::from_mut(&mut *hot.owner).cast(),
                    &mut hot.handler,
                ) != 0
                {
                    conflicts.push(setting);
                    continue;
                }
            }
            let name = HotKeyId {
                signature: SIGNATURE,
                id,
            };
            if RegisterEventHotKey(code, mods, name, target, 0, &mut key) == 0 {
                hot.keys.push(key);
                active.push(setting);
            } else {
                conflicts.push(setting);
            }
        }
    }
    if !active.is_empty() {
        HOTKEYS.with(|keys| *keys.borrow_mut() = Some(hot));
    }
    Ok(json!({"active": active, "conflicts": conflicts}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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

    #[test]
    fn carbon_uses_physical_keys_and_rejects_bare_typing_or_malformed_bindings() {
        let parse = |tokens: &[&str]| binding(&json!({"binding": tokens}));
        assert_eq!(parse(&["CommandOrControl", "E"]), Some((14, 256)));
        assert_eq!(parse(&["Ctrl", "Alt", "Shift", "Right"]), Some((124, 6656)));
        assert_eq!(parse(&["F12"]), Some((111, 0)));
        for invalid in [
            &[][..],
            &["E"],
            &["F"],
            &["F21"],
            &["Command"],
            &["Command", "A", "B"],
            &["Command", "Meta", "A"],
        ] {
            assert_eq!(parse(invalid), None);
        }
    }

    #[test]
    fn only_an_enabled_shortcut_and_enabled_feature_request_global_registration() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        assert_eq!(requested(&db, SHORTCUT).unwrap(), None);
        assert!(!enabled(&db, CLIPBOARD).unwrap());
        let set = |key: &str, value: Value| {
            db.patch_records(
                "preferences",
                &[(key.to_owned(), value)].into_iter().collect(),
                &[],
            )
            .unwrap();
        };
        let enabled_shortcut = json!({"binding": ["CommandOrControl", "E"], "enabled": true});
        set(SHORTCUT, enabled_shortcut.clone());
        assert_eq!(requested(&db, SHORTCUT).unwrap(), None);
        set(ENABLED, json!(true));
        assert_eq!(requested(&db, SHORTCUT).unwrap(), Some(enabled_shortcut));
        assert!(!enabled(&db, CLIPBOARD).unwrap());
        set(
            SHORTCUT,
            json!({"binding": ["CommandOrControl", "E"], "enabled": false}),
        );
        assert_eq!(requested(&db, SHORTCUT).unwrap(), None);
    }
}
