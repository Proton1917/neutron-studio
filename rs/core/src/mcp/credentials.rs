//! The server catalog stores field names only. Bind values to the original profile, server and transport.
use super::{Endpoint, Server};
use crate::settings::keychain;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};
use uuid::Uuid;

const INVALID: &str = "MCP 连接配置已变化，请重新填写请求头或环境变量。";
pub type Values = BTreeMap<String, String>;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Fields {
    pub revision: String,
    pub names: Vec<String>,
    #[serde(skip)]
    pub(super) account: String,
}

#[derive(Deserialize)]
pub struct Edit {
    pub id: String,
    pub values: Values,
}

pub(super) fn account(dir: &Path, id: Option<&str>, revision: &str) -> Result<String, String> {
    Uuid::parse_str(revision).map_err(|_| INVALID)?;
    serde_json::to_string(&("mcp", dir, id.ok_or(INVALID)?, revision)).map_err(|_| INVALID.into())
}

pub(super) fn headers(values: &Values) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (key, value) in values {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| "MCP 请求头名称无效。")?;
        if matches!(
            name.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "proxy-authorization"
                | "mcp-session-id"
                | "mcp-protocol-version"
                | "last-event-id"
        ) || headers.contains_key(&name)
        {
            return Err("MCP 请求头重复或与协议保留字段冲突。".into());
        }
        let mut value = HeaderValue::from_str(value).map_err(|_| "MCP 请求头内容无效。")?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

fn validate(endpoint: &Endpoint, values: &Values) -> Result<(), String> {
    if values.is_empty() || values.values().any(|v| v.contains('\0')) {
        return Err(INVALID.into());
    }
    match endpoint {
        Endpoint::Http { url } | Endpoint::Sse { url } => {
            let url = reqwest::Url::parse(url).map_err(|_| INVALID)?;
            if url.scheme() != "https"
                && !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            {
                return Err("自定义 MCP 请求头需要 HTTPS 或本机回环地址。".into());
            }
            headers(values)?;
        }
        Endpoint::Stdio { .. } => {
            for name in values.keys() {
                let key = name.to_ascii_uppercase();
                if key.is_empty()
                    || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    || key.starts_with("DYLD_")
                    || key.starts_with("LD_")
                    || matches!(
                        key.as_str(),
                        "NODE_OPTIONS"
                            | "PATH"
                            | "HOME"
                            | "TMPDIR"
                            | "PYTHONPATH"
                            | "PYTHONHOME"
                            | "BASH_ENV"
                            | "ENV"
                    )
                {
                    return Err("环境变量名称无效或会影响程序加载路径。".into());
                }
            }
        }
    }
    Ok(())
}

fn decode(encoded: &str, endpoint: &Endpoint) -> Result<Values, String> {
    let raw = STANDARD.decode(encoded).map_err(|_| INVALID)?;
    let (saved, values): (Endpoint, Values) = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    if &saved != endpoint {
        return Err(INVALID.into());
    }
    validate(endpoint, &values)?;
    Ok(values)
}

pub(super) async fn read(fields: &Fields, endpoint: &Endpoint) -> Result<Values, String> {
    let account = fields.account.clone();
    if account.is_empty() {
        return Err(INVALID.into());
    }
    let encoded = tokio::task::spawn_blocking(move || keychain::read(&account))
        .await
        .map_err(|_| INVALID)??
        .ok_or(INVALID)?;
    decode(&encoded, endpoint)
}

pub(super) fn prepare(
    dir: &Path,
    old: &[Server],
    next: &[Server],
    edit: Option<Edit>,
    read: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Option<(String, String)>, String> {
    let mut change = None;
    for server in next {
        let Some(fields) = &server.config.fields else {
            continue;
        };
        let prior = old.iter().find(|s| s.id == server.id);
        let previous = prior.and_then(|s| s.config.fields.as_ref());
        let target = account(dir, server.id.as_deref(), &fields.revision)?;
        if let Some(saved) = previous
            && saved.revision == fields.revision
        {
            if saved.names != fields.names
                || prior.unwrap().config.endpoint != server.config.endpoint
            {
                return Err(INVALID.into());
            }
            continue;
        }
        let update = edit
            .as_ref()
            .filter(|e| Some(&e.id) == server.id.as_ref())
            .ok_or(INVALID)?;
        let mut values = update.values.clone();
        if values.keys().ne(fields.names.iter()) {
            return Err(INVALID.into());
        }
        if values.values().any(|v| v == "••••••••") {
            let source = &previous.ok_or(INVALID)?.account;
            let stored = decode(&read(source)?.ok_or(INVALID)?, &server.config.endpoint)?;
            for (key, value) in &mut values {
                if value == "••••••••" {
                    *value = stored.get(key).ok_or(INVALID)?.clone();
                }
            }
        }
        validate(&server.config.endpoint, &values)?;
        let payload =
            serde_json::to_vec(&(&server.config.endpoint, values)).map_err(|_| INVALID)?;
        change = Some((target, STANDARD.encode(payload)));
    }
    if edit.is_some() != change.is_some() {
        return Err(INVALID.into());
    }
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_server_and_endpoint_scope_are_preserved_without_plaintext_metadata() {
        let dir = Path::new("example");
        let id = Uuid::new_v4().to_string();
        let mut server:Server=serde_json::from_value(json!({
            "id":id,"enabled":true,"tools":[],"resources":[],
            "config":{"name":"math","timeoutSecs":5,"endpoint":{"type":"http","url":"https://example.invalid/mcp"},
             "fields":{"revision":Uuid::new_v4().to_string(),"names":["Authorization"]}}
        })).unwrap();
        let values = Values::from([("Authorization".into(), "Bearer public-example".into())]);
        let change = Edit {
            id: id.clone(),
            values: values.clone(),
        };
        let (key, encoded) = prepare(
            dir,
            &[],
            std::slice::from_ref(&server),
            Some(change),
            |_| unreachable!(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(decode(&encoded, &server.config.endpoint).unwrap(), values);
        let revision = &server.config.fields.as_ref().unwrap().revision;
        assert_ne!(
            key,
            account(Path::new("different"), Some(&id), revision).unwrap()
        );
        assert!(
            !serde_json::to_string(&server)
                .unwrap()
                .contains("public-example")
        );
        let mut altered = server.clone();
        altered.id = Some(Uuid::new_v4().to_string());
        assert_ne!(key, account(dir, altered.id.as_deref(), revision).unwrap());
        altered.config.endpoint = Endpoint::Http {
            url: "https://different.invalid/mcp".into(),
        };
        assert!(decode(&encoded, &altered.config.endpoint).is_err());
        server.config.fields.as_mut().unwrap().account = key.clone();
        let mut updated = server.clone();
        let fields = updated.config.fields.as_mut().unwrap();
        fields.revision = Uuid::new_v4().to_string();
        fields.names.push("X-Example".into());
        let edit = Edit {
            id,
            values: Values::from([
                ("Authorization".into(), "••••••••".into()),
                ("X-Example".into(), "new value".into()),
            ]),
        };
        let (_, updated) = prepare(dir, &[server.clone()], &[updated], Some(edit), |k| {
            assert_eq!(k, key);
            Ok(Some(encoded.clone()))
        })
        .unwrap()
        .unwrap();
        let result = decode(&updated, &server.config.endpoint).unwrap();
        assert_eq!(result["Authorization"], "Bearer public-example");
        assert_eq!(result["X-Example"], "new value");
    }

    #[test]
    fn rejects_reserved_or_ambiguous_fields() {
        for name in [
            "Host",
            "mcp-session-id",
            "MCP-Protocol-Version",
            "Content-Length",
        ] {
            assert!(headers(&Values::from([(name.into(), "example".into())])).is_err());
        }
        assert!(
            headers(&Values::from([
                ("X-Key".into(), "a".into()),
                ("x-key".into(), "b".into())
            ]))
            .is_err()
        );
        let endpoint = Endpoint::Stdio {
            registry_url: None,
            command: "example".into(),
            args: vec![],
        };
        for name in ["DYLD_INSERT_LIBRARIES", "NODE_OPTIONS", "PATH", "bad=name"] {
            assert!(validate(&endpoint, &Values::from([(name.into(), "example".into())])).is_err());
        }
    }
}
