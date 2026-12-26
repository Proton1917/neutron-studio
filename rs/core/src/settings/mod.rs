mod keychain;

use crate::model::{ModelConfig, Protocol};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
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
        || !raw
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.starts_with('/'))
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

pub fn load(dir: &Path) -> Result<Settings, String> {
    let data = match fs::read(dir.join("settings.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Settings::default()),
        Err(_) => return Err("读取 RS 设置失败，请检查资料目录的访问权限".into()),
    };
    decode(&data).map_err(|reason| format!("RS 设置文件无效。{reason}。原文件已保留。"))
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

/// Use the original route on continuation, even if the current settings have changed.
pub fn api_key(dir: &Path, model: &ModelConfig) -> Result<String, String> {
    if let Some(key) = keychain::read(&account(dir, model)?)? {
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
