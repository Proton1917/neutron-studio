use core_foundation::base::{CFType, TCFType};
use objc2::{
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
};
use security_framework::{
    base::Error,
    item::{ItemClass, ItemSearchOptions, SearchResult},
    os::macos::keychain::SecKeychain,
    passwords,
};
use std::sync::{Mutex, RwLock};

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

const SERVICE: &str = "com.proton1917.neutronstudio.rs.providers";
const ITEM_NOT_FOUND: i32 = -25300;
const USER_CANCELED: i32 = -128;
const AUTH_FAILED: i32 = -25293;
const INTERACTION_NOT_ALLOWED: i32 = -25308;
const INTERACTION_REQUIRED: i32 = -25315;
const INVALID_RESULT: &str = "RS 钥匙串未返回有效的密钥条目，请检查访问权限";
const BUSY: &str = "RS 钥匙串正在处理其他操作，请稍后重试";

// The file-based Keychain's interaction switch is process-local. Keep all RS writes outside this scope.
static ACCESS: RwLock<()> = RwLock::new(());
static LEGACY_READ: Mutex<()> = Mutex::new(());

fn failure(error: Error) -> String {
    let reason = match error.code() {
        USER_CANCELED => "已取消钥匙串授权",
        AUTH_FAILED => "钥匙串未授权访问，请在模型服务中重新保存密钥",
        INTERACTION_NOT_ALLOWED | INTERACTION_REQUIRED => {
            "钥匙串已锁定或需要授权，请先解锁，或在模型服务中重新保存密钥"
        }
        _ => "无法访问 RS 钥匙串，请检查钥匙串状态",
    };
    format!("{reason}（系统错误 {}）", error.code())
}

fn context() -> Result<Retained<AnyObject>, String> {
    let unavailable = "无法创建非交互式钥匙串查询";
    let class = AnyClass::get(c"LAContext").ok_or(unavailable)?;
    // SAFETY: LAContext inherits NSObject.new and exposes interactionNotAllowed as a BOOL property.
    unsafe {
        let context: Option<Retained<AnyObject>> = msg_send![class, new];
        let context = context.ok_or(unavailable)?;
        let _: () = msg_send![&*context, setInteractionNotAllowed: true];
        Ok(context)
    }
}

fn query(account: &str, data: bool, context: Option<&AnyObject>) -> ItemSearchOptions {
    let mut options = ItemSearchOptions::new();
    options
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .account(account)
        .load_attributes(!data)
        .load_data(data);
    if let Some(context) = context {
        // SAFETY: Retain the fresh LAContext until the query dictionary is dropped.
        let context = unsafe { CFType::wrap_under_get_rule(std::ptr::from_ref(context).cast()) };
        options.local_authentication_context(Some(context));
    }
    options
}

fn result(items: Result<Vec<SearchResult>, Error>) -> Result<Option<SearchResult>, String> {
    match items {
        Ok(mut items) if items.len() == 1 => Ok(items.pop()),
        Ok(_) => Err(INVALID_RESULT.into()),
        Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(failure(error)),
    }
}

fn non_interactive<T>(search: impl FnOnce(&AnyObject) -> Result<T, String>) -> Result<T, String> {
    let _read = ACCESS.try_read().map_err(|_| BUSY)?;
    autoreleasepool(|_| {
        let context = context()?;
        let _serial = LEGACY_READ.lock().map_err(|_| INVALID_RESULT)?;
        // LAContext covers Data Protection. Legacy items require a scoped Keychain Services guard.
        let allowed = SecKeychain::user_interaction_allowed().map_err(failure)?;
        let quiet = allowed
            .then(SecKeychain::disable_user_interaction)
            .transpose()
            .map_err(failure)?;
        let result = search(&context);
        drop(quiet);
        if allowed && !SecKeychain::user_interaction_allowed().map_err(failure)? {
            return Err("未能恢复钥匙串交互状态，请重新打开应用".into());
        }
        result
    })
}

fn has_entry(account: &str, context: &AnyObject) -> Result<bool, String> {
    match result(query(account, false, Some(context)).search())? {
        Some(SearchResult::Dict(_)) => Ok(true),
        None => Ok(false),
        _ => Err(INVALID_RESULT.into()),
    }
}

pub(super) fn contains(account: &str) -> Result<bool, String> {
    non_interactive(|context| has_entry(account, context))
}

fn decode(item: SearchResult) -> Result<String, String> {
    match item {
        SearchResult::Data(bytes) if !bytes.is_empty() => {
            String::from_utf8(bytes).map_err(|_| INVALID_RESULT.into())
        }
        _ => Err(INVALID_RESULT.into()),
    }
}

pub(super) fn read(account: &str) -> Result<Option<String>, String> {
    non_interactive(|context| {
        if !has_entry(account, context)? {
            return Ok(None);
        }
        // Missing data for a known account must never enable an anonymous request.
        let item = result(query(account, true, Some(context)).search())?.ok_or(INVALID_RESULT)?;
        decode(item).map(Some)
    })
}

// Never queue an explicit edit behind a stalled read or another authorization prompt.
fn edit<T>(action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _write = ACCESS.try_write().map_err(|_| BUSY)?;
    action()
}

pub(super) fn modify(
    account: &str,
    needs_current: bool,
    prepare: impl FnOnce(Option<&str>) -> Result<String, String>,
) -> Result<(), String> {
    edit(|| {
        let current = if needs_current {
            result(query(account, true, None).search())?
                .map(decode)
                .transpose()?
        } else {
            None
        };
        write(account, &prepare(current.as_deref())?)
    })
}

pub(super) fn update(account: &str, key: &str) -> Result<(), String> {
    edit(|| write(account, key))
}

fn write(account: &str, key: &str) -> Result<(), String> {
    if key.is_empty() {
        return match passwords::delete_generic_password(SERVICE, account) {
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(()),
            result => result.map_err(failure),
        };
    }
    if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("密钥不能包含空白、控制符或非 ASCII 字符".into());
    }
    passwords::set_generic_password(SERVICE, account, key.as_bytes()).map_err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_context_prohibits_interaction_without_evaluating_a_policy() {
        autoreleasepool(|_| {
            let first = context().unwrap();
            let second = context().unwrap();
            assert_ne!(Retained::as_ptr(&first), Retained::as_ptr(&second));
            // SAFETY: Read the BOOL property only. No policy evaluation or Keychain search.
            let blocked: bool = unsafe { msg_send![&*first, interactionNotAllowed] };
            assert!(blocked);
            let _options = query("isolated-query", true, Some(&first));
        });
    }

    #[test]
    fn blocked_read_refuses_edits_without_leaving_a_delayed_write() {
        let mut writes = 0;
        let reader = ACCESS.read().unwrap();
        let attempt = edit(|| {
            writes += 1;
            Ok(())
        });
        assert_eq!(attempt.unwrap_err(), BUSY);
        drop(reader);
        assert_eq!(writes, 0);
    }

    #[test]
    fn explicit_update_rejects_competing_background_reads_before_query_setup() {
        let _write = ACCESS.write().unwrap();
        let result = non_interactive::<()>(|_| panic!("unexpected search"));
        assert_eq!(result.unwrap_err(), BUSY);
    }

    #[test]
    fn only_item_not_found_is_absence() {
        assert!(
            result(Err(Error::from_code(ITEM_NOT_FOUND)))
                .unwrap()
                .is_none()
        );
        for status in [
            USER_CANCELED,
            AUTH_FAILED,
            INTERACTION_NOT_ALLOWED,
            INTERACTION_REQUIRED,
            -25291,
            -25316,
        ] {
            let message = result(Err(Error::from_code(status))).unwrap_err();
            assert!(message.contains(&status.to_string()));
        }
        assert!(result(Ok(vec![])).is_err());
        assert!(decode(SearchResult::Other).is_err());
        assert!(decode(SearchResult::Data(vec![])).is_err());
        assert!(decode(SearchResult::Data(vec![0xff])).is_err());
    }
}
