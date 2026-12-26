use super::{Server, validate};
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
            let list: Vec<Server> = serde_json::from_slice(&data)
                .map_err(|_| "MCP 设置文件格式错误，原文件已保留。")?;
            validate(&list)?;
            Ok(list)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err("无法读取 MCP 设置。".into()),
    }
}

pub fn save(dir: &Path, list: &[Server]) -> Result<(), String> {
    validate(list)?;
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
    result.map_err(|_| {
        let _ = fs::remove_file(&temp);
        "无法保存 MCP 设置。".into()
    })
}
