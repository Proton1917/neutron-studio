use super::{Server, credentials, find_tool, validate};
use crate::settings::keychain;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use uuid::Uuid;

pub fn load(dir: &Path) -> Result<Vec<Server>, String> {
    let path = dir.join("mcp.json");
    match fs::read(path) {
        Ok(data) => {
            let mut list: Vec<Server> = serde_json::from_slice(&data)
                .map_err(|_| "MCP 设置文件格式错误，原文件已保留。")?;
            validate(&list)?;
            for server in &mut list {
                if let Some(fields) = &mut server.config.fields {
                    fields.account =
                        credentials::account(dir, server.id.as_deref(), &fields.revision)?;
                }
            }
            Ok(list)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err("无法读取 MCP 设置。".into()),
    }
}

pub fn save(dir: &Path, list: &[Server]) -> Result<(), String> {
    save_permissions(dir, list, None)
}

pub fn save_permissions(dir: &Path, list: &[Server], grant: Option<&str>) -> Result<(), String> {
    match save_edit(dir, list, grant, None)? {
        Some(warning) => Err(warning),
        None => Ok(()),
    }
}

pub fn save_edit(
    dir: &Path,
    list: &[Server],
    grant: Option<&str>,
    edit: Option<credentials::Edit>,
) -> Result<Option<String>, String> {
    static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = WRITE.lock().map_err(|_| "MCP 配置锁不可用。")?;
    validate(list)?;
    let previous = load(dir)?;
    for server in list {
        for tool in &server.tools {
            let prior = find_tool(&previous, &tool.alias);
            if let Some((origin, original)) = prior
                && (origin.id != server.id
                    || origin.config.endpoint != server.config.endpoint
                    || origin.config.fields.as_ref().map(|f| &f.revision)
                        != server.config.fields.as_ref().map(|f| &f.revision)
                    || !original.same_definition(tool))
            {
                return Err("工具来源或定义已变更，请重新发现。".into());
            }
            if tool.auto_approve
                && !(server.enabled
                    && server.id.is_some()
                    && tool.allows_automatic()
                    && prior.is_some_and(|(_, old)| {
                        old.allows_automatic() || grant == Some(tool.alias.as_str())
                    }))
            {
                return Err("请重新确认该工具的自动批准设置。".into());
            }
        }
    }
    let change = credentials::prepare(dir, &previous, list, edit, keychain::read)?;
    if let Some((account, value)) = &change {
        keychain::update(account, value)?;
    }
    let temp = dir.join(format!(".mcp-{}.json", Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&serde_json::to_vec(list)?)?;
        file.sync_all()?;
        fs::rename(&temp, dir.join("mcp.json"))
    })();
    let mut warning = None;
    if result.is_ok() {
        for server in previous {
            if let Some(old) = server.config.fields
                && !list.iter().any(|s| {
                    s.id == server.id
                        && s.config
                            .fields
                            .as_ref()
                            .is_some_and(|f| f.revision == old.revision)
                })
                && let Err(error) = keychain::update(&old.account, "")
            {
                warning = Some(format!("MCP 设置已保存，旧的钥匙串条目未清除。{error}"));
            }
        }
    } else if let Some((account, _)) = change {
        let _ = keychain::update(&account, "");
    }
    result.map(|_| warning).map_err(|_| {
        let _ = fs::remove_file(&temp);
        "无法保存 MCP 设置。".into()
    })
}
