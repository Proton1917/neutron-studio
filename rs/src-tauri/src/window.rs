use block2::RcBlock;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSControlStateValueOn, NSEvent, NSEventModifierFlags,
    NSFontManager, NSMenu, NSMenuItem, NSView,
};
use objc2_foundation::{NSObject, NSPoint, NSRunLoop, NSString};
use serde::Deserialize;
use std::cell::Cell;
use tauri::WebviewWindow;

// Tao holds the callback mutex during dispatch. AppKit modal loops can reenter it on quit.
fn after_dispatch(task: impl FnOnce() + Send + 'static) {
    let pending = Cell::new(Some(task));
    let block = RcBlock::new(move || {
        if let Some(task) = pending.take() {
            task();
        }
    });
    let run_loop = NSRunLoop::currentRunLoop();
    // SAFETY: The block owns a Send task and only this run loop invokes it.
    unsafe { run_loop.performBlock(&block) };
    run_loop.getCFRunLoop().wake_up();
}

pub async fn on_main<T: Send + 'static>(
    window: &WebviewWindow,
    task: impl FnOnce(MainThreadMarker) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            after_dispatch(move || {
                let _ = tx.send(
                    MainThreadMarker::new()
                        .ok_or_else(|| "无法进入主线程。".to_string())
                        .and_then(task),
                );
            });
        })
        .map_err(|_| "主窗口已关闭。")?;
    rx.await.map_err(|_| "窗口操作已取消。")?
}

pub fn font_families(mtm: MainThreadMarker) -> Vec<String> {
    NSFontManager::sharedFontManager(mtm)
        .availableFontFamilies()
        .iter()
        .map(|name| name.to_string())
        .collect()
}

pub fn confirm_external(mtm: MainThreadMarker, url: &str) -> bool {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("要用外部应用打开此链接吗？"));
    alert.setInformativeText(&NSString::from_str(url));
    alert.addButtonWithTitle(&NSString::from_str("取消"));
    alert.addButtonWithTitle(&NSString::from_str("打开"));
    alert.runModal() == NSAlertSecondButtonReturn
}

#[derive(Deserialize)]
pub struct Point {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Item {
    Separator,
    Submenu {
        label: String,
        enabled: bool,
        children: Vec<Item>,
    },
    #[serde(rename = "item")]
    Action {
        label: String,
        enabled: bool,
        checked: Option<bool>,
        choice: u32,
        accelerator: Option<String>,
        #[serde(rename = "toolTip")]
        tool_tip: Option<String>,
    },
}

// macOS runs a nested event loop for a popup. Keep its result local to this invocation.
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<u32>>]
    struct NeutronPopupTarget;

    impl NeutronPopupTarget {
        #[unsafe(method(neutronChoose:))]
        fn choose(&self, sender: &NSMenuItem) {
            self.ivars().set(Some(sender.tag() as u32));
        }
    }
);

fn accelerator(item: &NSMenuItem, value: &str) {
    let mut modifiers = NSEventModifierFlags::empty();
    for piece in value.split('+') {
        match piece.to_ascii_lowercase().as_str() {
            "cmdorctrl" | "command" | "cmd" | "meta" => modifiers |= NSEventModifierFlags::Command,
            "shift" => modifiers |= NSEventModifierFlags::Shift,
            "ctrl" | "control" => modifiers |= NSEventModifierFlags::Control,
            "alt" | "option" => modifiers |= NSEventModifierFlags::Option,
            key => {
                let key = match key {
                    "enter" | "return" => "\r",
                    "backspace" => "\u{8}",
                    "delete" => "\u{7f}",
                    "escape" => "\u{1b}",
                    "space" => " ",
                    key if key.len() == 1 => key,
                    _ => return,
                };
                item.setKeyEquivalent(&NSString::from_str(key));
                item.setKeyEquivalentModifierMask(modifiers);
                return;
            }
        }
    }
}

fn build_menu(
    mtm: MainThreadMarker,
    items: Vec<Item>,
    target: &NeutronPopupTarget,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for entry in items {
        let item = NSMenuItem::new(mtm);
        match entry {
            Item::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }
            Item::Submenu {
                label,
                enabled,
                children,
            } => {
                item.setTitle(&NSString::from_str(&label));
                item.setEnabled(enabled);
                item.setSubmenu(Some(&build_menu(mtm, children, target)));
            }
            Item::Action {
                label,
                enabled,
                checked,
                choice,
                accelerator: keys,
                tool_tip,
            } => {
                item.setTitle(&NSString::from_str(&label));
                item.setTag(choice as isize);
                item.setEnabled(enabled);
                if checked == Some(true) {
                    item.setState(NSControlStateValueOn);
                }
                if let Some(tip) = tool_tip {
                    item.setToolTip(Some(&NSString::from_str(&tip)));
                }
                if let Some(keys) = keys {
                    accelerator(&item, &keys);
                }
                // SAFETY: neutronChoose: is defined above and the target outlives the modal menu.
                unsafe {
                    item.setTarget(Some(target));
                    item.setAction(Some(sel!(neutronChoose:)));
                }
            }
        }
        menu.addItem(&item);
    }
    menu
}

pub async fn popup(
    window: WebviewWindow,
    items: Vec<Item>,
    point: Option<Point>,
) -> Result<Option<u32>, String> {
    if items.is_empty() {
        return Ok(None);
    }
    let owner = window.clone();
    on_main(&window, move |mtm| {
        let target = mtm.alloc::<NeutronPopupTarget>().set_ivars(Cell::new(None));
        // SAFETY: NSObject's initializer follows allocation and ivar initialization.
        let target: Retained<NeutronPopupTarget> = unsafe { msg_send![super(target), init] };
        let menu = build_menu(mtm, items, &target);
        if let Some(Point { x, y }) = point {
            let raw = owner.ns_view().map_err(|_| "无法定位主窗口。")?;
            // SAFETY: Retain the window's view on the main thread across nested AppKit events.
            let view = unsafe { Retained::retain(raw.cast::<NSView>()) }.ok_or("主窗口不可用。")?;
            let bounds = view.bounds();
            let y = if view.isFlipped() {
                y
            } else {
                bounds.size.height - y
            };
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(x, y), Some(&view));
        } else {
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
        }
        Ok(target.ivars().get())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::after_dispatch;
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
    use std::sync::{Arc, Mutex, mpsc};

    #[test]
    fn modal_task_can_reenter_the_event_handler() {
        let callback = Arc::new(Mutex::new(()));
        let (tx, rx) = mpsc::channel();
        {
            let _guard = callback.lock().unwrap();
            let handler = callback.clone();
            after_dispatch(move || {
                let _ = tx.send(handler.try_lock().is_ok());
            });
        }
        // SAFETY: Foundation provides the default mode for the lifetime of this process.
        NSRunLoop::currentRunLoop()
            .runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &NSDate::distantPast());
        assert!(rx.try_recv().unwrap());
    }
}
