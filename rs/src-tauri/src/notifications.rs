//! macOS local delivery only. This module never requests notification permission.
use block2::{Block, RcBlock};
use objc2::{
    AnyThread, DeclaredClass, class, define_class, msg_send, rc::Retained, runtime::AnyObject,
};
use objc2_foundation::{NSError, NSObject, NSString};
use std::{cell::OnceCell, ptr};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc;

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = AppHandle]
    struct NeutronNotificationDelegate;

    impl NeutronNotificationDelegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn activated(&self, _center: &AnyObject, response: &AnyObject, completed: &Block<dyn Fn()>) {
            // UNNotificationResponse.notification.request.identifier is owned by the request.
            let id: Retained<NSString> = unsafe {
                let notification: Retained<AnyObject> = msg_send![response, notification];
                let request: Retained<AnyObject> = msg_send![&*notification, request];
                msg_send![&*request, identifier]
            };
            if let Some(window) = self.ivars().get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.emit("notification-activated", id.to_string());
            }
            completed.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(&self, _center: &AnyObject, _notice: &AnyObject, completed: &Block<dyn Fn(usize)>) {
            // Sound, list and banner. A silent request has no sound attached.
            completed.call(((1 << 1) | (1 << 3) | (1 << 4),));
        }
    }
);

thread_local! {
    static DELEGATE: OnceCell<Retained<NeutronNotificationDelegate>> = const { OnceCell::new() };
}

fn center() -> Retained<AnyObject> {
    // UserNotifications.framework is linked explicitly above.
    unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
}

fn authorized(sender: mpsc::UnboundedSender<bool>) {
    let status = RcBlock::new(move |settings: &AnyObject| {
        // UNAuthorizationStatusAuthorized and UNAuthorizationStatusProvisional.
        let authorization: isize = unsafe { msg_send![settings, authorizationStatus] };
        let _ = sender.send(matches!(authorization, 2 | 3));
    });
    let _: () =
        unsafe { msg_send![&*center(), getNotificationSettingsWithCompletionHandler: &*status] };
}

fn request(id: &str, title: &str, body: &str, silent: bool) -> Retained<AnyObject> {
    // UNMutableNotificationContent takes copied strings. A nil trigger means immediate delivery.
    unsafe {
        let content: Retained<AnyObject> = msg_send![class!(UNMutableNotificationContent), new];
        let _: () = msg_send![&*content, setTitle: &*NSString::from_str(title)];
        let _: () = msg_send![&*content, setBody: &*NSString::from_str(body)];
        if !silent {
            let sound: Retained<AnyObject> = msg_send![class!(UNNotificationSound), defaultSound];
            let _: () = msg_send![&*content, setSound: &*sound];
        }
        msg_send![class!(UNNotificationRequest),
            requestWithIdentifier: &*NSString::from_str(id), content: &*content, trigger: ptr::null::<AnyObject>()]
    }
}

fn post(
    app: AppHandle,
    id: String,
    title: String,
    body: String,
    silent: bool,
    result: mpsc::UnboundedSender<bool>,
) {
    let center = center();
    // The system delegate property is weak. Retain one delegate for the main thread's lifetime.
    DELEGATE.with(|slot| {
        let delegate = slot.get_or_init(|| {
            let allocated = NeutronNotificationDelegate::alloc().set_ivars(app);
            unsafe { msg_send![super(allocated), init] }
        });
        let _: () = unsafe { msg_send![&*center, setDelegate: &**delegate] };
    });
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = result.send(error.is_null());
    });
    let request = request(&id, &title, &body, silent);
    unsafe {
        let _: () =
            msg_send![&*center, addNotificationRequest: &*request, withCompletionHandler: &*done];
    }
}

#[tauri::command]
pub async fn show_notification(
    app: AppHandle,
    id: String,
    title: String,
    body: String,
    silent: bool,
) -> Result<(), String> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    app.run_on_main_thread(move || authorized(tx))
        .map_err(|_| "无法检查通知设置。")?;
    if rx.recv().await != Some(true) {
        return Err("macOS 尚未允许此应用显示通知。".into());
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let owner = app.clone();
    app.run_on_main_thread(move || post(owner, id, title, body, silent, tx))
        .map_err(|_| "无法提交系统通知。")?;
    if rx.recv().await != Some(true) {
        return Err("macOS 未能接收通知。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_content_round_trips_without_delivery() {
        objc2::rc::autoreleasepool(|_| {
            for silent in [true, false] {
                let notice = request("topic:math", "助手回复已完成", "矩形覆盖", silent);
                // Inspect the immutable request without touching the notification center.
                unsafe {
                    let id: Retained<NSString> = msg_send![&*notice, identifier];
                    let content: Retained<AnyObject> = msg_send![&*notice, content];
                    let title: Retained<NSString> = msg_send![&*content, title];
                    let body: Retained<NSString> = msg_send![&*content, body];
                    let sound: Option<Retained<AnyObject>> = msg_send![&*content, sound];
                    assert_eq!(id.to_string(), "topic:math");
                    assert_eq!(title.to_string(), "助手回复已完成");
                    assert_eq!(body.to_string(), "矩形覆盖");
                    assert_eq!(sound.is_none(), silent);
                }
            }
        });
    }
}
