use crate::{settings::keychain, store::Store};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use uuid::Uuid;

const PREFIX: &str = "RS-WEB-KEY-";
const INVALID: &str = "搜索服务密钥已失效，请重新填写。";

fn account(dir: &Path, provider: &str, cfg: &Value, reference: &str) -> Result<String, String> {
    if reference
        .strip_prefix(PREFIX)
        .and_then(|id| Uuid::parse_str(id).ok())
        .is_none()
    {
        return Err(INVALID.into());
    }
    serde_json::to_string(&(
        "web",
        dir,
        provider,
        &cfg["capabilities"],
        &cfg["basicAuthUsername"],
        reference,
    ))
    .map_err(|_| INVALID.into())
}

fn refs(cfg: &Value) -> Vec<&str> {
    cfg["apiKeys"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(cfg.get("basicAuthPassword"))
        .filter_map(Value::as_str)
        .filter(|key| !key.is_empty())
        .collect()
}

pub fn protect(store: &Store, dir: &Path, mut overrides: Value) -> Result<Value, String> {
    const KEY: &str = "chat.web_search.provider_overrides";
    let old = store.record("preferences", KEY)?.unwrap_or(json!({}));
    let mut additions = vec![];
    let mut removals = vec![];
    for (id, cfg) in overrides.as_object_mut().ok_or(INVALID)? {
        let prior = &old[id];
        if prior == cfg {
            continue;
        }
        let cfg_fields = cfg.as_object().ok_or(INVALID)?;
        if cfg_fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "apiKeys" | "capabilities" | "basicAuthPassword" | "basicAuthUsername" | "engines"
            )
        }) || cfg.get("apiKeys").is_some_and(|v| !v.is_array())
            || cfg.get("basicAuthPassword").is_some_and(|v| !v.is_string())
            || (id == "searxng"
                && cfg
                    .get("apiKeys")
                    .is_some_and(|v| v.as_array().is_some_and(|keys| !keys.is_empty())))
            || (id != "searxng"
                && cfg["basicAuthPassword"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()))
        {
            return Err(INVALID.into());
        }
        let same = prior["capabilities"] == cfg["capabilities"]
            && prior["basicAuthUsername"] == cfg["basicAuthUsername"];
        for (feature, settings) in cfg["capabilities"].as_object().into_iter().flatten() {
            if let Some(host) = settings["apiHost"].as_str().filter(|h| !h.is_empty()) {
                super::Service {
                    id: id.clone(),
                    host: host.into(),
                }
                .validate(feature, cfg)?;
            }
        }
        let mut secure = |raw: &str| -> Result<String, String> {
            if raw.is_empty() {
                return Ok(String::new());
            }
            if raw.starts_with(PREFIX) {
                if !refs(prior).contains(&raw) {
                    return Err(INVALID.into());
                }
                return Ok(if same { raw.to_string() } else { String::new() });
            }
            if raw.starts_with("RS-KEYCHAIN-")
                || raw.len() > 8192
                || raw.chars().any(char::is_control)
            {
                return Err("请单独填写网络搜索服务的凭据。".into());
            }
            let tag = format!("{PREFIX}{}", Uuid::new_v4());
            additions.push((account(dir, id, cfg, &tag)?, STANDARD.encode(raw)));
            Ok(tag)
        };
        let mut keys = vec![];
        for v in cfg["apiKeys"].as_array().into_iter().flatten() {
            let key = secure(v.as_str().ok_or(INVALID)?)?;
            if !key.is_empty() {
                keys.push(key);
            }
        }
        let pass = secure(cfg["basicAuthPassword"].as_str().unwrap_or(""))?;
        if cfg.get("apiKeys").is_some() {
            cfg["apiKeys"] = json!(keys);
        }
        if cfg.get("basicAuthPassword").is_some() {
            cfg["basicAuthPassword"] = json!(pass);
        }
        for key in refs(prior) {
            if !refs(cfg).contains(&key) {
                removals.push(account(dir, id, prior, key)?);
            }
        }
    }
    let mut saved = Vec::new();
    let save = (|| {
        for (name, value) in &additions {
            keychain::update(name, value)?;
            saved.push(name);
        }
        store.patch_records(
            "preferences",
            &[(KEY.into(), overrides.clone())].into_iter().collect(),
            &[],
        )
    })();
    if let Err(error) = save {
        for key in saved {
            let _ = keychain::update(key, "");
        }
        return Err(error);
    }
    for name in removals {
        keychain::update(&name, "")?;
    }
    Ok(overrides)
}

pub(super) async fn load(
    dir: &Path,
    provider: &str,
    cfg: &Value,
) -> Result<Option<String>, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let candidates = refs(cfg);
    if candidates.is_empty() {
        return Ok(None);
    }
    let chosen = candidates[NEXT.fetch_add(1, Ordering::Relaxed) % candidates.len()];
    let name = account(dir, provider, cfg, chosen)?;
    tokio::task::spawn_blocking(move || {
        let value = keychain::read(&name)?.ok_or(INVALID)?;
        let raw = STANDARD.decode(value).map_err(|_| INVALID)?;
        String::from_utf8(raw)
            .map(Some)
            .map_err(|_| INVALID.to_owned())
    })
    .await
    .map_err(|_| INVALID)?
}
