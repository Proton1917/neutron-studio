//! Materialize only the selected message's managed files. No legacy path becomes an RS file handle.
use crate::{
    attachments::{DOCX_MIME, MAX_ATTACHMENT_BYTES, read_docx},
    model::Attachment,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct ImportedFiles {
    pub attachments: Vec<Attachment>,
    pub missing: Vec<String>,
    pub tool_images: HashMap<String, String>,
    pub tool_outputs: HashMap<String, Value>,
}

pub(super) fn display_name(part: &Value) -> &str {
    part["filename"].as_str().and_then(name).unwrap_or("附件")
}

struct Source<'a> {
    db: &'a Connection,
    path: &'a Path,
    message: &'a str,
}

fn name(value: &str) -> Option<&str> {
    value.rsplit(['/', '\\']).next().filter(|n| {
        !n.trim().is_empty() && !matches!(*n, "." | "..") && !n.contains(char::is_control)
    })
}

fn bytes(path: &Path, size: i64) -> Option<Vec<u8>> {
    if !(1..=MAX_ATTACHMENT_BYTES as i64).contains(&size) {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let before = file.metadata().ok()?;
    if !before.is_file() || before.nlink() != 1 || before.len() != size as u64 {
        return None;
    }
    let mut data = Vec::with_capacity(size as usize);
    (&file).take(size as u64 + 1).read_to_end(&mut data).ok()?;
    let after = file.metadata().ok()?;
    (data.len() == size as usize
        && after.len() == before.len()
        && after.modified().ok()? == before.modified().ok()?)
    .then_some(data)
}

impl Source<'_> {
    fn managed(
        &self,
        id: &str,
        role: &str,
        blob: bool,
    ) -> rusqlite::Result<Option<(String, Vec<u8>)>> {
        if id.len() != 36 || Uuid::try_parse(id).is_err() {
            return Ok(None);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT f.* FROM chat_message_file_ref r JOIN file_entry f ON f.id = r.file_entry_id
             WHERE r.source_id=?1 AND r.role=?2 AND f.id=?3 AND f.origin='internal'
               AND f.deleted_at IS NULL AND f.external_path IS NULL",
        )?;
        let row = stmt
            .query_row([self.message, role, id], |r| {
                let ext: Option<String> = r.get("ext")?;
                let ext = ext.unwrap_or_default();
                if ext.contains(['/', '\\', '.', '\0'])
                    || ext.contains(char::is_whitespace)
                    || (blob
                        && (ext != "txt"
                            || r.get::<_, String>("cleanup_policy").as_deref()
                                != Ok("delete_when_unreferenced")))
                {
                    return Ok(None);
                }
                let stem: String = r.get("name")?;
                let suffix = if ext.is_empty() {
                    String::new()
                } else {
                    format!(".{ext}")
                };
                let label = format!("{stem}{suffix}");
                let size = r.get("size")?;
                let Some(directory) = self.path.parent() else {
                    return Ok(None);
                };
                let path = directory.join("Files").join(format!("{id}{suffix}"));
                Ok(bytes(&path, size).map(|data| (label, data)))
            })
            .optional()?;
        Ok(row.flatten())
    }

    fn file(&self, part: &Value) -> rusqlite::Result<Result<Attachment, &'static str>> {
        let label = part["filename"].as_str().and_then(name);
        let parsed = if let Some(id) = part["providerMetadata"]["cherry"]["fileEntryId"].as_str() {
            let Some((stored, bytes)) = self.managed(id, "attachment", false)? else {
                return Ok(Err("旧版附件缺失、不可读取或超过大小限制。"));
            };
            attachment(
                label.or_else(|| name(&stored)),
                part["mediaType"].as_str().unwrap_or_default(),
                bytes,
            )
        } else {
            let url = part["url"].as_str().unwrap_or_default();
            if !url.starts_with("data:") {
                return Ok(Err("旧版资料中没有可读取的附件副本。"));
            }
            inline(url).and_then(|(hint, raw)| attachment(label, hint, raw))
        };
        Ok(parsed.ok_or("旧版附件损坏、内容为空或格式不支持。"))
    }

    fn blob_text(&self, blob: &Value, imported: &mut ImportedFiles) -> rusqlite::Result<String> {
        let id = blob["fileEntryId"].as_str().unwrap_or_default();
        if let Some((_, data)) = self.managed(id, "tool_output", true)?
            && let Ok(text) = String::from_utf8(data)
        {
            return Ok(text);
        }
        imported.missing.push("工具输出.txt".into());
        let head = blob["head"].as_str().unwrap_or_default();
        let tail = blob["tail"].as_str().unwrap_or_default();
        Ok(format!(
            "{head}\n\n[旧版工具输出缺失，仅保留摘录]\n\n{tail}"
        ))
    }

    fn output(&self, reference: &Value, imported: &mut ImportedFiles) -> rusqlite::Result<Value> {
        Ok(match reference["shape"].as_str() {
            Some("entities") => {
                let mut result = reference["skeleton"].clone();
                for blob in array(&reference["blobRefs"]) {
                    let key = blob["key"].as_str().unwrap_or_default();
                    if let Some(field) = result.pointer_mut(key).filter(|field| field.is_string()) {
                        *field = Value::String(self.blob_text(blob, imported)?);
                    }
                }
                result
            }
            Some("mcp-content") => {
                let mut result = json!({"content":[{"type":"text", "text":self.blob_text(reference,imported)?}]});
                if let Some(meta) = reference.get("metadata") {
                    result["metadata"] = meta.clone()
                }
                result
            }
            Some("text") => Value::String(self.blob_text(reference, imported)?),
            _ => {
                imported.missing.push("工具输出.txt".into());
                Value::String("旧版工具输出格式无法识别。".into())
            }
        })
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn decode(data: &str) -> Option<Vec<u8>> {
    if data.len() > MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let decoded = STANDARD.decode(data).ok()?;
    (decoded.len() <= MAX_ATTACHMENT_BYTES).then_some(decoded)
}

fn inline(url: &str) -> Option<(&str, Vec<u8>)> {
    let (media, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    Some((media, decode(data)?))
}

fn binary_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if data.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}

fn attachment(label: Option<&str>, hint: &str, data: Vec<u8>) -> Option<Attachment> {
    if hint == DOCX_MIME
        || label
            .and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("docx"))
    {
        let data = STANDARD.encode(data);
        read_docx(&data, false).ok()?;
        return Some(Attachment {
            layout: None,
            name: label.unwrap_or("附件.docx").into(),
            mime: DOCX_MIME.into(),
            data,
        });
    }
    if let Some(mime) = binary_type(&data) {
        let ext = mime.split_once('/')?.1;
        let name = label
            .map(str::to_owned)
            .unwrap_or_else(|| format!("附件.{ext}"));
        let data = STANDARD.encode(data);
        if mime == "application/pdf" {
            crate::attachments::read_pdf(&data, false).ok()?;
        }
        return Some(Attachment {
            layout: None,
            name,
            mime: mime.into(),
            data,
        });
    }
    let label = label.unwrap_or("附件.txt");
    let ext = label
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if hint.starts_with("image/")
        || hint == "application/pdf"
        || matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "pdf"
        )
    {
        return None;
    }
    const TEXT: &[&str] = &[
        "txt", "md", "markdown", "csv", "tsv", "tex", "json", "jsonl", "xml", "yaml", "yml", "log",
        "py", "js", "ts", "rs",
    ];
    if !hint.starts_with("text/")
        && !matches!(hint, "application/json" | "application/xml")
        && !TEXT.contains(&ext.as_str())
    {
        return None;
    }
    let data = String::from_utf8(data).ok()?;
    if data.contains('\0') || data.trim().is_empty() {
        return None;
    }
    Some(Attachment {
        layout: None,
        name: label.into(),
        mime: "text/plain".into(),
        data,
    })
}

fn add_image(
    imported: &mut ImportedFiles,
    call: Option<&str>,
    image: Option<Attachment>,
    label: Option<&str>,
) {
    let Some(image) = image.filter(|item| item.mime.starts_with("image/")) else {
        imported.missing.push(label.unwrap_or("图片").into());
        return;
    };
    if let Some(id) = call
        && !imported.tool_images.contains_key(id)
    {
        imported.tool_images.insert(
            id.into(),
            format!("data:{};base64,{}", image.mime, image.data),
        );
    } else {
        imported.attachments.push(image);
    }
}

// Keep image bytes out of the serialized tool text. A tool segment can display one image.
fn tool_images(output: &mut Value, call: &str, imported: &mut ImportedFiles) -> bool {
    if matches!(output["type"].as_str(), Some("image" | "image-data")) && output["data"].is_string()
    {
        let data = output["data"].as_str().unwrap_or_default();
        let image = decode(data).and_then(|v| attachment(None, "image/*", v));
        add_image(imported, Some(call), image, None);
        output.as_object_mut().unwrap().remove("data");
        return true;
    }
    match output {
        Value::Array(items) => items.iter_mut().fold(false, |changed, value| {
            tool_images(value, call, imported) || changed
        }),
        Value::Object(fields) => fields.values_mut().fold(false, |changed, value| {
            tool_images(value, call, imported) || changed
        }),
        _ => false,
    }
}

/// Read only the selected part, using its position before display-only filtering.
pub fn preview(
    path: &Path,
    topic_id: &str,
    message_id: &str,
    index: u32,
) -> Result<Attachment, String> {
    super::read(path, |db| {
        let raw: String = db.query_row(
            "SELECT m.data FROM message m JOIN topic t ON t.id=m.topic_id
             WHERE m.topic_id=?1 AND m.id=?2 AND m.deleted_at IS NULL AND m.role!='root'",
            [topic_id, message_id],
            |row| row.get(0),
        )?;
        let data: Value = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let Some(part) = array(&data["parts"])
            .get(index as usize)
            .filter(|p| p["type"] == "file")
        else {
            return Ok(Err("旧版附件已变更，请刷新后重试。"));
        };
        Source {
            db,
            path,
            message: message_id,
        }
        .file(part)
    })?
    .data
    .map_err(str::to_owned)
}

pub(crate) fn collect(
    db: &Connection,
    db_path: &Path,
    source_message_id: &str,
    data: &Value,
) -> rusqlite::Result<ImportedFiles> {
    let source = Source {
        db,
        path: db_path,
        message: source_message_id,
    };
    let mut imported = ImportedFiles::default();
    let mut generated = HashSet::new();
    let mut active = HashSet::new();
    // Some v2 imports predate the composer snapshot. A present snapshot excludes removed tokens.
    let mut snapshot = false;
    let parts = array(&data["parts"]);
    for text in parts.iter().filter(|p| p["type"] == "text") {
        if let Some(tokens) = text["providerMetadata"]["cherry"]["composer"]["tokens"].as_array() {
            snapshot = true;
            for token in tokens {
                if token["kind"] == "file"
                    && let Some(key) = token["id"].as_str()
                {
                    active.insert(key);
                }
            }
        }
    }
    for part in parts {
        let kind = part["type"].as_str().unwrap_or_default();
        if kind == "file" {
            let meta = &part["providerMetadata"]["cherry"];
            if snapshot
                && let Some(id) = meta["fileTokenSourceId"].as_str()
                && !active.contains(format!("file:{id}").as_str())
            {
                continue;
            }
            match source.file(part)? {
                Ok(file) => imported.attachments.push(file),
                Err(_) => imported.missing.push(display_name(part).into()),
            }
            continue;
        }
        if !(kind == "dynamic-tool" || kind.starts_with("tool-"))
            || part["state"] != "output-available"
        {
            continue;
        }
        let Some(call) = part["toolCallId"].as_str() else {
            continue;
        };
        let output = &part["output"];
        if let Some(reference) = output.get("$persistedToolOutput") {
            let result = source.output(reference, &mut imported)?;
            imported.tool_outputs.insert(call.into(), result);
        } else if part["toolName"] == "generate_image" || kind == "tool-generate_image" {
            for item in array(output) {
                if let Some(id) = item["id"].as_str()
                    && generated.insert(id)
                {
                    let label = item["name"].as_str().and_then(name);
                    let image = source
                        .managed(id, "tool_output", false)?
                        .and_then(|(_, bytes)| attachment(label, "image/*", bytes));
                    add_image(&mut imported, Some(call), image, label);
                }
            }
        } else if output.is_object() || output.is_array() {
            let mut value = output.clone();
            if tool_images(&mut value, call, &mut imported) {
                imported.tool_outputs.insert(call.into(), value);
            }
        }
    }
    for item in array(&data["proGeneratedImageFileIds"]) {
        if let Some(id) = item.as_str()
            && generated.insert(id)
        {
            let image = source
                .managed(id, "tool_output", false)?
                .and_then(|(stored, bytes)| attachment(name(&stored), "image/*", bytes));
            add_image(&mut imported, None, image, None);
        }
    }
    for file in array(&data["importedHistory"]["missingFiles"]) {
        imported.missing.push(
            file["name"]
                .as_str()
                .and_then(name)
                .unwrap_or("附件")
                .into(),
        );
    }
    Ok(imported)
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
