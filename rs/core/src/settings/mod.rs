mod headers;
pub(crate) mod keychain;
pub use headers::{
    HeaderPatch, ProviderAuth, provider_auth, provider_headers, reveal_provider_key,
    update_provider_headers,
};

use crate::model::{ModelConfig, Protocol};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub models: Vec<ModelConfig>,
    pub default_model: String,
    /// None uses the system proxy. An empty string forces a direct connection.
    pub proxy: Option<String>,
}

fn address(raw: &str) -> Result<Url, String> {
    if raw.contains('\\')
        || raw.contains(|c: char| c.is_control() || c.is_whitespace())
        || raw
            .split_once("://")
            .is_none_or(|(_, rest)| rest.starts_with('/'))
    {
        return Err("请填写包含协议和主机名的完整地址".into());
    }
    let url = Url::parse(raw).map_err(|_| "地址格式不正确")?;
    if !url.has_host() || url.port() == Some(0) {
        return Err("请检查地址中的主机名和端口".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("地址不能包含账号、密码、查询参数或片段，请单独设置密钥".into());
    }
    Ok(url)
}

fn endpoint(raw: &str) -> Result<String, String> {
    let url = address(raw)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("模型地址只支持 HTTPS 和 HTTP".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn read_file(dir: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(dir.join("settings.json")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err("读取 RS 设置失败，请检查资料目录的访问权限".into()),
    }
}

fn parse(data: &[u8]) -> Result<Settings, String> {
    decode(data).map_err(|reason| format!("RS 设置文件无效。{reason}。原文件已保留。"))
}

pub fn load(dir: &Path) -> Result<Settings, String> {
    read_file(dir)?
        .as_deref()
        .map_or_else(|| Ok(Settings::default()), parse)
}

struct Snapshot {
    bytes: Vec<u8>,
    settings: Arc<Settings>,
}

#[derive(Default)]
pub(crate) struct SettingsCache(Mutex<Option<Snapshot>>);

impl SettingsCache {
    // Admission and connection each read the current file. Only identical bytes share validation.
    pub(crate) fn load(&self, dir: &Path) -> Result<Arc<Settings>, String> {
        let Some(bytes) = read_file(dir)? else {
            return Ok(Arc::default());
        };
        let mut current = self.0.lock().unwrap();
        if let Some(snapshot) = current.as_ref()
            && snapshot.bytes == bytes
        {
            return Ok(snapshot.settings.clone());
        }
        let settings = Arc::new(parse(&bytes)?);
        *current = Some(Snapshot {
            bytes,
            settings: settings.clone(),
        });
        Ok(settings)
    }
}

fn decode(data: &[u8]) -> Result<Settings, String> {
    let settings: Settings = serde_json::from_slice(data).map_err(|_| "文件格式有误")?;
    settings.validate()?;
    Ok(settings)
}

/// Explicit startup recovery. An absent settings.json loads the defaults on the next read.
pub fn reset_invalid(dir: &Path) -> Result<(), String> {
    let path = dir.join("settings.json");
    let changed = "设置已更改，请重新读取";
    let failed = "未能保留原设置，请检查 RS 资料目录的访问权限";
    let original = fs::symlink_metadata(&path).map_err(|_| changed)?;
    if !original.is_file() {
        return Err("只可恢复 RS 资料目录内的普通设置文件".into());
    }
    let bytes = fs::read(&path).map_err(|_| failed)?;
    if decode(&bytes).is_ok() {
        return Err(changed.into());
    }

    for name in ["settings.invalid.json", "settings.invalid-2.json"] {
        let archive = dir.join(name);
        // Link first so neither an existing archive nor a concurrent settings save is overwritten.
        match fs::hard_link(&path, &archive) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(failed.into()),
            Ok(()) => {}
        }
        if fs::read(&archive).map_err(|_| failed)? != bytes
            || fs::symlink_metadata(&path).map_err(|_| changed)?.ino() != original.ino()
        {
            return Err(changed.into());
        }
        return fs::remove_file(&path)
            .map_err(|_| "已保留原文件，无法重置设置，请检查访问权限".into());
    }
    Err("已保留两份设置，请先检查 RS 资料目录中的 settings.invalid.json 和 settings.invalid-2.json。原文件未改动。".into())
}

pub fn save(dir: &Path, settings: &Settings) -> Result<(), String> {
    settings.validate()?;
    // Never replace an unreadable settings file with an older draft.
    load(dir)?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|_| "无法编码设置")?;
    let error = "保存 RS 设置失败，请检查磁盘空间和资料目录的访问权限";
    fs::create_dir_all(dir).map_err(|_| error)?;
    let temp = dir.join(format!(".settings-{}.json", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|_| error)?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&temp, dir.join("settings.json")))
        .map_err(|_| {
            let _ = fs::remove_file(temp);
            error.to_owned()
        })
}

impl Default for Settings {
    fn default() -> Self {
        const ROUTER: &str = "https://openrouter.ai/api/v1";
        let models = [
            (
                "router-flash",
                "DeepSeek Flash 1214 · OpenRouter",
                Protocol::OpenRouter,
                ROUTER,
                "deepseek/deepseek-v4.1-flash-1214",
                1_048_576,
                true,
                false,
            ),
            (
                "deepseek",
                "DeepSeek Flash",
                Protocol::DeepSeek,
                "https://api.deepseek.com",
                "deepseek-flash",
                1_048_576,
                true,
                false,
            ),
            (
                "astra",
                "GPT-6.3 Astra",
                Protocol::Responses,
                "https://api.openai.com/v1",
                "gpt-6.3-astra",
                1_050_000,
                true,
                true,
            ),
            (
                "router-astra",
                "GPT-6.3 Astra · OpenRouter",
                Protocol::OpenRouter,
                ROUTER,
                "openai/gpt-6.3-astra",
                1_050_000,
                true,
                true,
            ),
            (
                "claude",
                "Claude Sonnet 5.5",
                Protocol::Anthropic,
                "https://api.anthropic.com/v1",
                "claude-sonnet-5-5",
                1_000_000,
                true,
                true,
            ),
            (
                "grok",
                "Grok 4.7",
                Protocol::Xai,
                "https://api.x.ai/v1",
                "grok-4.7",
                500_000,
                true,
                false,
            ),
        ]
        .into_iter()
        .map(
            |(id, name, protocol, endpoint, model, window, vision, pdf)| ModelConfig {
                id: id.into(),
                name: name.into(),
                protocol,
                endpoint: endpoint.into(),
                model: model.into(),
                context_window: Some(window),
                vision,
                pdf,
                tools: true,
                max_tool_rounds: 100,
                ..Default::default()
            },
        )
        .collect();
        Self {
            models,
            default_model: "router-flash".into(),
            proxy: None,
        }
    }
}

pub fn validate_provider(provider: &Value) -> Result<(), String> {
    let fields = provider
        .as_object()
        .ok_or("OpenRouter 路由必须是 JSON 对象")?;
    for (name, value) in fields {
        let valid = match name.as_str() {
            "order" | "only" | "ignore" | "quantizations" => {
                value.as_array().is_some_and(|items| {
                    items.iter().all(|item| {
                        item.as_str()
                            .is_some_and(|s| !s.trim().is_empty() && !s.contains(char::is_control))
                    })
                })
            }
            "allow_fallbacks" | "require_parameters" | "zdr" => value.is_boolean(),
            "sort" => matches!(value.as_str(), Some("price" | "throughput" | "latency")),
            "data_collection" => matches!(value.as_str(), Some("allow" | "deny")),
            "max_price" => value.as_object().is_some_and(|prices| {
                prices.iter().all(|(key, price)| {
                    matches!(
                        key.as_str(),
                        "prompt" | "completion" | "request" | "image" | "audio"
                    ) && price.as_f64().is_some_and(|n| n >= 0.0)
                })
            }),
            _ => false,
        };
        if !valid {
            return Err(
                "OpenRouter 路由包含不支持的字段或值，请检查上游名称、回退和价格设置".into(),
            );
        }
    }
    Ok(())
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(proxy) = self.proxy.as_deref().filter(|s| !s.is_empty()) {
            crate::transport::proxy(proxy).map_err(|e| e.to_string())?;
        }
        let mut ids = HashSet::new();
        for model in &self.models {
            if model.id.trim().is_empty() || !ids.insert(model.id.as_str()) {
                return Err("模型配置标识不能留空或重复".into());
            }
            if model.name.trim().is_empty()
                || model.model.is_empty()
                || model
                    .model
                    .contains(|c: char| c.is_whitespace() || c.is_control())
            {
                return Err("请填写显示名称和不含空格的模型 ID".into());
            }
            endpoint(&model.endpoint)?;
            if model.temperature.is_some_and(|t| !(0.0..=2.0).contains(&t)) {
                return Err("温度应介于 0 和 2 之间".into());
            }
            if model.max_tokens == Some(0) || model.context_window == Some(0) {
                return Err("输出上限和上下文窗口应为正整数，留空使用自动值".into());
            }
            if let Some(provider) = &model.provider {
                if model.protocol != Protocol::OpenRouter {
                    return Err("仅 OpenRouter 支持上游路由设置".into());
                }
                validate_provider(provider)?;
            }
        }
        if !ids.contains(self.default_model.as_str()) {
            return Err("请选择有效的默认模型".into());
        }
        Ok(())
    }
}

fn account(dir: &Path, model: &ModelConfig) -> Result<String, String> {
    let base = endpoint(&model.endpoint)?;
    if let Some(scoped) = model.id.strip_prefix("rs-provider/") {
        let (scope, model_id) = scoped.split_once('/').ok_or("供应商标识无效")?;
        let (provider, _) = model_id.split_once("::").ok_or("供应商标识无效")?;
        if provider.is_empty() || Uuid::parse_str(scope).is_err() {
            return Err("供应商标识无效".into());
        }
        return serde_json::to_string(&(dir, model.protocol, base, provider, scope))
            .map_err(|_| "无法定位 RS 钥匙串条目".into());
    }
    serde_json::to_string(&(dir, model.protocol, base)).map_err(|_| "无法定位 RS 钥匙串条目".into())
}

fn saved_account(dir: &Path, model: &ModelConfig) -> Result<String, String> {
    let settings = load(dir)?;
    if !settings.models.iter().any(|saved| {
        saved.id == model.id && saved.protocol == model.protocol && saved.endpoint == model.endpoint
    }) {
        return Err("请先保存供应商和地址".into());
    }
    account(dir, model)
}

pub fn has_api_key(dir: &Path, model: &ModelConfig) -> Result<bool, String> {
    keychain::contains(&saved_account(dir, model)?)
}

pub fn set_api_key(dir: &Path, model: &ModelConfig, key: &str) -> Result<(), String> {
    keychain::update(&saved_account(dir, model)?, key)
}

const KEY_REFERENCE: &str = "RS-KEYCHAIN-";
const KEY_BUNDLE: &str = "!rs-keys-v1!";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderKey {
    id: String,
    key: String,
    label: Option<String>,
    is_enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    id: String,
    key: String,
    keychain_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    is_enabled: bool,
}

impl ProviderKey {
    fn view(self) -> KeyView {
        KeyView {
            key: format!("{KEY_REFERENCE}{}", self.id),
            keychain_only: true,
            id: self.id,
            label: self.label,
            is_enabled: self.is_enabled,
        }
    }
}

fn key_account(dir: &Path, model: &ModelConfig) -> Result<String, String> {
    // Original settings creates a provider before it has any models.
    if model.id.starts_with("rs-provider/") {
        account(dir, model)
    } else {
        saved_account(dir, model)
    }
}

fn decode_keys(stored: &str) -> Result<Vec<ProviderKey>, String> {
    if let Some(payload) = stored.strip_prefix(KEY_BUNDLE) {
        let invalid = "RS 钥匙串条目格式有误";
        return serde_json::from_slice(&STANDARD.decode(payload).map_err(|_| invalid)?)
            .map_err(|_| invalid.into());
    }
    Ok(vec![ProviderKey {
        id: "primary".into(),
        key: stored.into(),
        label: None,
        is_enabled: true,
    }])
}

fn stored_keys(account: &str) -> Result<Vec<ProviderKey>, String> {
    Ok(keychain::read(account)?
        .as_deref()
        .map(decode_keys)
        .transpose()?
        .unwrap_or_default())
}

pub fn provider_keys(dir: &Path, model: &ModelConfig) -> Result<Vec<KeyView>, String> {
    Ok(stored_keys(&key_account(dir, model)?)?
        .into_iter()
        .map(ProviderKey::view)
        .collect())
}

fn resolve_key<'a>(
    keys: &'a [ProviderKey],
    input: &'a str,
    expected_id: Option<&str>,
) -> Result<&'a str, String> {
    if let Some(id) = input.strip_prefix(KEY_REFERENCE) {
        return keys
            .iter()
            // Editing may preserve a disabled entry. A probe may only use an enabled one.
            .find(|item| {
                item.id == id && expected_id.map_or(item.is_enabled, |wanted| id == wanted)
            })
            .map(|item| item.key.as_str())
            .ok_or_else(|| "密钥引用已失效，请重新打开供应商设置".into());
    }
    if input.is_empty() || !input.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("密钥不能包含空白、控制符或非 ASCII 字符".into());
    }
    Ok(input)
}

fn encode_keys(keys: &mut [ProviderKey], current: &[ProviderKey]) -> Result<String, String> {
    if keys.is_empty() {
        return Ok(String::new());
    }
    for item in keys.iter_mut() {
        item.key = resolve_key(current, &item.key, Some(&item.id))?.to_owned();
    }
    let mut ids = HashSet::new();
    let mut values = HashSet::new();
    for item in keys.iter() {
        if item.id.is_empty() || !ids.insert(&item.id) || !values.insert(&item.key) {
            return Err("密钥重复或标识无效".into());
        }
    }
    if keys.iter().any(|item| {
        values.contains(&item.id)
            || item
                .label
                .as_ref()
                .is_some_and(|label| values.contains(label))
    }) {
        return Err("请勿在密钥名称中填写密钥".into());
    }
    let bytes = serde_json::to_vec(keys).map_err(|_| "保存密钥失败")?;
    Ok(format!("{KEY_BUNDLE}{}", STANDARD.encode(bytes)))
}

pub fn update_provider_keys(
    dir: &Path,
    model: &ModelConfig,
    mut keys: Vec<ProviderKey>,
) -> Result<Vec<KeyView>, String> {
    let target = key_account(dir, model)?;
    let needs_current = keys
        .iter()
        .any(|entry| entry.key.starts_with(KEY_REFERENCE));
    keychain::modify(&target, needs_current, |stored| {
        let current = stored.map(decode_keys).transpose()?.unwrap_or_default();
        encode_keys(&mut keys, &current)
    })?;
    Ok(keys.into_iter().map(ProviderKey::view).collect())
}

fn next_key(target: &str, keys: &[ProviderKey]) -> Option<String> {
    static LAST: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
    let enabled: Vec<_> = keys.iter().filter(|item| item.is_enabled).collect();
    if enabled.len() < 2 {
        return enabled.first().map(|item| item.key.clone());
    }
    let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
    let pos = enabled
        .iter()
        .position(|item| last.get(target) == Some(&item.id));
    let selected = enabled[pos.map_or(0, |i| (i + 1) % enabled.len())];
    last.insert(target.into(), selected.id.clone());
    Some(selected.key.clone())
}

pub fn probe_key(
    dir: &Path,
    model: &ModelConfig,
    selected: Option<&str>,
) -> Result<String, String> {
    if let Some(input) = selected.filter(|s| !s.is_empty()) {
        let current = stored_keys(&key_account(dir, model)?)?;
        return resolve_key(&current, input, None).map(str::to_owned);
    }
    api_key(dir, model)
}

/// Use the original route on continuation, even if the current settings have changed.
pub fn api_key(dir: &Path, model: &ModelConfig) -> Result<String, String> {
    let target = account(dir, model)?;
    if let Some(key) = next_key(&target, &stored_keys(&target)?) {
        return Ok(key);
    }
    let url = address(&model.endpoint)?;
    if model.protocol == Protocol::Chat
        || matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    {
        return Ok(String::new());
    }
    Err("当前供应商和地址尚未设置 API 密钥，请在设置中添加".into())
}

#[cfg(test)]
mod tests;
