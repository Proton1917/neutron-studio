use super::{account, key_account, keychain, probe_key, stored_keys};
use crate::model::{ModelConfig, Protocol};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::{collections::BTreeMap, path::Path};

pub type HeaderPatch = BTreeMap<String, Option<String>>;
type Headers = BTreeMap<String, String>;

#[derive(Default)]
pub struct ProviderAuth {
    pub key: String,
    pub headers: HeaderMap,
}

fn target(account: &str) -> String {
    format!("rs-http-headers-v1/{account}")
}

fn checked(input: &Headers, protocol: Protocol) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (name, value) in input {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "请求头名称无效")?;
        if matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "proxy-authorization"
                | "proxy-connection"
                | "keep-alive"
                | "upgrade"
                | "trailer"
                | "te"
        ) {
            return Err("不能通过供应商请求头修改目标主机、代理认证或 HTTP 传输控制".into());
        }
        let mut value = HeaderValue::from_str(value).map_err(|_| "请求头值包含无效字符")?;
        value
            .to_str()
            .map_err(|_| "请求头值仅支持可打印的 ASCII 字符")?;
        value.set_sensitive(true);
        if headers
            .try_insert(name, value)
            .map_err(|_| "请求头过多")?
            .is_some()
        {
            return Err("请求头名称重复，名称不区分大小写".into());
        }
    }
    if protocol == Protocol::OpenRouter
        && !headers.contains_key("x-openrouter-title")
        && let Some(title) = headers.get("x-title").cloned()
    {
        headers.insert("x-openrouter-title", title);
    }
    Ok(headers)
}

fn decode(stored: Option<&str>) -> Result<Headers, String> {
    let Some(stored) = stored else {
        return Ok(Headers::new());
    };
    let invalid = "RS 钥匙串中的请求头格式无效";
    serde_json::from_slice(&STANDARD.decode(stored).map_err(|_| invalid)?)
        .map_err(|_| invalid.into())
}

fn apply(stored: Option<&str>, patch: HeaderPatch, protocol: Protocol) -> Result<String, String> {
    let mut headers = decode(stored)?;
    for (name, value) in patch {
        if let Some(value) = value {
            headers.insert(name, value);
        } else {
            headers.remove(&name);
        }
    }
    if headers.is_empty() {
        return Ok(String::new());
    }
    checked(&headers, protocol)?;
    Ok(STANDARD.encode(serde_json::to_vec(&headers).map_err(|_| "无法保存请求头")?))
}

pub fn update_provider_headers(
    dir: &Path,
    model: &ModelConfig,
    patch: Option<HeaderPatch>,
) -> Result<(), String> {
    let account = target(&key_account(dir, model)?);
    let Some(patch) = patch else {
        return keychain::update(&account, "");
    };
    if patch.is_empty() {
        return Ok(());
    }
    keychain::modify(&account, true, |stored| {
        apply(stored, patch, model.protocol)
    })
}

pub fn provider_headers(dir: &Path, model: &ModelConfig, reveal: bool) -> Result<Headers, String> {
    let mut headers = decode(keychain::read(&target(&key_account(dir, model)?))?.as_deref())?;
    if !reveal {
        for value in headers.values_mut() {
            *value = "••••••••".into();
        }
    }
    Ok(headers)
}

pub fn reveal_provider_key(dir: &Path, model: &ModelConfig, id: &str) -> Result<String, String> {
    stored_keys(&key_account(dir, model)?)?
        .into_iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.key)
        .ok_or_else(|| "密钥已不存在，请刷新后重试".into())
}

pub fn provider_auth(
    dir: &Path,
    model: &ModelConfig,
    selected: Option<&str>,
) -> Result<ProviderAuth, String> {
    // A resumed turn keeps its original endpoint even after the active configuration changes.
    let raw = keychain::read(&target(&account(dir, model)?))?;
    let headers = checked(&decode(raw.as_deref())?, model.protocol)?;
    let key = probe_key(dir, model, selected)?;
    Ok(ProviderAuth { key, headers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn header_storage_preserves_unedited_fields_and_is_scoped_to_the_original_address() {
        let p = Protocol::OpenRouter;
        let initial =
            serde_json::from_value(json!({"X-Title":"Test App", "X-Sample":"private"})).unwrap();
        let stored = apply(None, initial, p).unwrap();
        assert!(!stored.contains("private"));
        let saved = decode(Some(&stored)).unwrap();
        let headers = checked(&saved, p).unwrap();
        assert_eq!(headers["x-openrouter-title"], "Test App");
        assert!(headers["x-sample"].is_sensitive());
        assert!(!format!("{headers:?}").contains("private"));

        let patch = serde_json::from_value(json!({"X-Title":null, "X-Second":"another"})).unwrap();
        let edited = apply(Some(&stored), patch, p).unwrap();
        let reopened = decode(Some(&edited)).unwrap();
        assert_eq!(reopened["X-Sample"], "private");
        assert!(!reopened.contains_key("X-Title"));
        let delete = reopened.into_keys().map(|name| (name, None)).collect();
        assert!(apply(Some(&edited), delete, p).unwrap().is_empty());

        let dir = Path::new("settings");
        let mut model = super::super::Settings::default().models.remove(0);
        let first = account(dir, &model).unwrap();
        assert_ne!(target(&first), first);
        model.endpoint.push_str("/new");
        assert_ne!(target(&account(dir, &model).unwrap()), target(&first));
    }

    #[test]
    fn rejects_conflicting_names_and_transport_controls_without_echoing_values() {
        for patch in [
            json!({"X-Token":"private\r\nOther: true"}),
            json!({"X-Token":"private", "x-token":"private"}),
            json!({"Host":"private"}),
            json!({"proxy-authorization":"private"}),
            json!({"Connection":"private"}),
            json!({"bad name":"private"}),
        ] {
            let error =
                apply(None, serde_json::from_value(patch).unwrap(), Protocol::Chat).unwrap_err();
            assert!(!error.contains("private"));
        }
    }
}
