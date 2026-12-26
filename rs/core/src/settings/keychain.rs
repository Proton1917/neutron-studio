use security_framework::{
    base::Error,
    item::{ItemClass, ItemSearchOptions},
    passwords::{self, PasswordOptions},
};

const SERVICE: &str = "com.proton1917.neutronstudio.rs.providers";
const ITEM_NOT_FOUND: i32 = -25300;

fn failure(error: Error) -> String {
    format!(
        "无法访问 RS 钥匙串，请检查钥匙串是否已解锁（系统错误 {}）",
        error.code()
    )
}

pub(super) fn contains(account: &str) -> Result<bool, String> {
    // Only query metadata. Opening the settings pane never retrieves a password.
    match ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(SERVICE)
        .account(account)
        .load_attributes(true)
        .search()
    {
        Ok(items) => Ok(!items.is_empty()),
        Err(error) if error.code() == ITEM_NOT_FOUND => Ok(false),
        Err(error) => Err(failure(error)),
    }
}

pub(super) fn read(account: &str) -> Result<Option<String>, String> {
    let options = PasswordOptions::new_generic_password(SERVICE, account);
    match passwords::generic_password(options) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "无法读取密钥，请重新设置".to_owned()),
        Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(failure(error)),
    }
}

pub(super) fn update(account: &str, key: &str) -> Result<(), String> {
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
