use neutron_core::store::Store;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr,
    rc::Rc,
};

pub(super) const ENABLED: &str = "feature.quick_assistant.enabled";
pub(super) const CLIPBOARD: &str = "feature.quick_assistant.read_clipboard_at_startup";
pub(super) const SHORTCUT: &str = "shortcut.quick_assistant.toggle";
const MAIN_SHORTCUT: &str = "shortcut.app.window.show";

pub(super) fn enabled(store: &Store, key: &str) -> Result<bool, String> {
    Ok(store.record("preferences", key)? == Some(Value::Bool(true)))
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
// kEventHotKeyExclusive makes Carbon report conflicting registrations across processes.
const EXCLUSIVE: u32 = 1;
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

struct Registration {
    setting: &'static str,
    binding: (u32, u32),
    id: u32,
    handle: Handle,
    held: Cell<bool>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: each successful registration has exactly one main-thread owner.
        unsafe { UnregisterEventHotKey(self.handle) };
    }
}

struct HotKeys {
    activate: Rc<dyn Fn(&'static str)>,
    handler: Handle,
    keys: Vec<Registration>,
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        self.keys.clear();
        if !self.handler.is_null() {
            // SAFETY: the application event target owns this handler until removal.
            unsafe { RemoveEventHandler(self.handler) };
        }
    }
}

thread_local! {
    static HOTKEYS: RefCell<Option<HotKeys>> = const { RefCell::new(None) };
    static NEXT_ID: Cell<u32> = const { Cell::new(1) };
}

unsafe extern "C" fn hot_key(_: Handle, event: Handle, _: Handle) -> i32 {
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
    let down = unsafe { GetEventKind(event) } == PRESSED;
    let action = HOTKEYS.with(|slot| {
        let current = slot.borrow();
        let hot = current.as_ref()?;
        let entry = hot.keys.iter().find(|entry| entry.id == key.id)?;
        let was_down = entry.held.replace(down);
        (down && !was_down).then(|| (hot.activate.clone(), entry.setting))
    });
    if let Some((activate, setting)) = action {
        activate(setting);
    }
    0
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

pub(super) fn clear() {
    HOTKEYS.with(|keys| keys.borrow_mut().take());
}

impl HotKeys {
    fn add(&mut self, setting: &'static str, binding: (u32, u32)) -> bool {
        let mut key = ptr::null_mut();
        // SAFETY: the main event loop owns both the handler and its registrations.
        unsafe {
            let target = GetApplicationEventTarget();
            if self.handler.is_null() {
                let types = [PRESSED, RELEASED].map(|kind| EventType {
                    class: KEYBOARD,
                    kind,
                });
                if InstallEventHandler(
                    target,
                    hot_key,
                    types.len() as u32,
                    types.as_ptr(),
                    ptr::null_mut(),
                    &mut self.handler,
                ) != 0
                {
                    return false;
                }
            }
            // Never reuse an ID for a different binding while old Carbon events can still be queued.
            let id = NEXT_ID.with(|next| next.replace(next.get().wrapping_add(1)));
            let name = HotKeyId {
                signature: SIGNATURE,
                id,
            };
            if RegisterEventHotKey(binding.0, binding.1, name, target, EXCLUSIVE, &mut key) != 0 {
                return false;
            }
            self.keys.push(Registration {
                setting,
                binding,
                id,
                handle: key,
                held: Cell::new(false),
            });
        }
        true
    }
}

pub(super) fn register(
    store: &Store,
    activate: impl Fn(&'static str) + 'static,
) -> Result<Value, String> {
    let mut active = vec![];
    let mut conflicts = vec![];
    let mut desired = vec![];
    for setting in [SHORTCUT, MAIN_SHORTCUT] {
        if let Some(value) = requested(store, setting)? {
            if let Some(keys) = binding(&value) {
                desired.push((setting, keys));
            } else {
                conflicts.push(setting);
            }
        }
    }

    let mut hot = HOTKEYS
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_else(|| HotKeys {
            activate: Rc::new(activate),
            keys: vec![],
            handler: ptr::null_mut(),
        });
    // Preserve held state and ownership during unrelated preference updates.
    hot.keys
        .retain(|entry| desired.contains(&(entry.setting, entry.binding)));
    for (setting, binding) in desired {
        if hot.keys.iter().any(|entry| entry.setting == setting) || hot.add(setting, binding) {
            active.push(setting);
        } else {
            conflicts.push(setting);
        }
    }
    if !active.is_empty() {
        HOTKEYS.with(|keys| *keys.borrow_mut() = Some(hot));
    }
    Ok(json!({"active":active,"conflicts":conflicts}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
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
