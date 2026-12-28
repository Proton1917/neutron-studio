use super::{Invalid, Store};
use crate::{attachments::DOCX_MIME, model::Attachment};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

impl Store {
    /// Files added directly to the library own a blob. Message references never create one.
    pub fn add_file_item(&self, name: &str, mime: &str, content: &[u8]) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = chrono::Utc::now().timestamp_millis();
        let meta = json!({
            "id": id, "name": name, "mime": mime, "size": content.len(),
            "createdAt": now, "updatedAt": now
        });
        self.write(|db| {
            db.execute(
                "INSERT INTO file_item(id,meta,content) VALUES(?1,?2,?3)",
                (&id, meta.to_string(), content),
            )?;
            Ok(meta)
        })
    }

    pub fn file_items(&self, id: Option<&str>) -> Result<Vec<Value>, String> {
        self.read(|db| {
            let mut stmt = db.prepare(if id.is_some() {
                "SELECT meta FROM file_item WHERE id=?1"
            } else {
                "SELECT meta FROM file_item"
            })?;
            let mut rows = stmt.query(rusqlite::params_from_iter(id))?;
            let mut items = Vec::new();
            while let Some(row) = rows.next()? {
                items.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
            }
            Ok(items)
        })
    }

    pub fn read_file_item(&self, id: &str) -> Result<Attachment, String> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        self.read(|db| {
            let (name, mime, bytes): (String, String, Vec<u8>) = db
                .query_row(
                    "SELECT meta ->> '$.name',meta ->> '$.mime',content FROM file_item WHERE id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?
                .ok_or(Invalid("文件已删除或不存在。"))?;
            let data = if mime.starts_with("text/") {
                String::from_utf8(bytes).map_err(|_| Invalid("文件不是有效的 UTF-8 文本。"))?
            } else {
                STANDARD.encode(bytes)
            };
            Ok(Attachment {
                name,
                mime,
                data,
                layout: None,
            })
        })
    }

    pub fn update_file_item(
        &self,
        id: &str,
        action: &str,
        name: Option<&str>,
    ) -> Result<Value, String> {
        self.write(|db| {
            let raw: String = db
                .query_row("SELECT meta FROM file_item WHERE id=?1", [id], |r| r.get(0))
                .optional()?
                .ok_or(Invalid("文件已删除，或该附件由原对话管理。"))?;
            let mut meta: Value = serde_json::from_str(&raw)?;
            let archived = meta.get("deletedAt").is_some();
            let now = chrono::Utc::now().timestamp_millis();
            match action {
                "trash" if !archived => meta["deletedAt"] = json!(now),
                "restore" if archived => {
                    meta.as_object_mut()
                        .ok_or(Invalid("文件元数据无效。"))?
                        .remove("deletedAt");
                }
                "delete" if archived => {
                    let used: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM records AS p, json_each(p.value,'$.files') AS roles,
                                json_each(roles.value) AS f
                            WHERE p.scope='paintings' AND roles.key IN ('input','output') AND f.value=?1)",
                        [id], |r| r.get(0))?;
                    if used { return Err(Invalid("仍有绘图引用此文件，已保留。")); }
                    db.execute("DELETE FROM file_item WHERE id=?1", [id])?;
                    return Ok(Value::Null);
                }
                "rename" if !archived => {
                    let stem = name.ok_or(Invalid("请输入文件名。"))?;
                    let old =
                        std::path::Path::new(meta["name"].as_str().ok_or(Invalid("文件名无效。"))?);
                    let full = old
                        .extension()
                        .and_then(|e| e.to_str())
                        .map_or_else(|| stem.to_owned(), |ext| format!("{stem}.{ext}"));
                    if full.len() > 255
                        || stem.trim().is_empty()
                        || matches!(stem, "." | "..")
                        || stem.contains(['/', '\\', ':'])
                        || stem.chars().any(char::is_control)
                    {
                        return Err(Invalid("文件名无效。"));
                    }
                    meta["name"] = json!(full);
                }
                _ => return Err(Invalid("操作与文件当前状态不符。")),
            }
            meta["updatedAt"] = json!(now);
            db.execute(
                "UPDATE file_item SET meta=?2 WHERE id=?1",
                (id, meta.to_string()),
            )?;
            Ok(meta)
        })
    }

    /// A file reference always addresses one slot in an existing message.
    pub fn file_attachment(
        &self,
        message_id: &str,
        index: u32,
    ) -> Result<Option<Attachment>, String> {
        self.read(|db| {
            let raw = db
                .query_row(
                    "SELECT payload -> ?2 FROM message WHERE id=?1",
                    (message_id, format!("$.attachments[{index}]")),
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten();
            Ok(raw.as_deref().map(serde_json::from_str).transpose()?)
        })
    }

    /// Read sizes in SQLite so a library listing never transfers or decodes the attachments.
    pub fn file_index(&self, message_id: Option<&str>) -> Result<Vec<Value>, String> {
        self.read(|db| {
            let mut sql = String::from(
                "SELECT m.id, f.key, m.payload ->> '$.createdAt', f.value ->> '$.name',
                    f.value ->> '$.mime', CASE WHEN f.value ->> '$.mime' LIKE 'image/%'
                        OR f.value ->> '$.mime' IN ('application/pdf',?1)
                      THEN length(f.value ->> '$.data') / 4 * 3 -
                        CASE WHEN substr(f.value ->> '$.data',-2) = '==' THEN 2
                             WHEN substr(f.value ->> '$.data',-1) = '=' THEN 1 ELSE 0 END
                      ELSE length(CAST(f.value ->> '$.data' AS BLOB)) END
                  FROM message AS m, json_each(m.payload,'$.attachments') AS f",
            );
            if message_id.is_some() {
                sql.push_str(" WHERE m.id=?2");
            }
            let mut stmt = db.prepare(&sql)?;
            let params = std::iter::once(DOCX_MIME).chain(message_id);
            let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
                Ok(json!({
                    "messageId": row.get::<_, String>(0)?,
                    "index": row.get::<_, u32>(1)?,
                    "createdAt": row.get::<_, i64>(2)?,
                    "name": row.get::<_, String>(3)?,
                    "mime": row.get::<_, String>(4)?,
                    "size": row.get::<_, i64>(5)?,
                }))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Message, Role};
    use std::path::Path;

    #[test]
    fn manual_file_restores_original_bytes_and_must_be_archived_before_delete() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let bytes = "甲\r\n乙".as_bytes();
        let file = store
            .add_file_item("样本.txt", "text/plain", bytes)
            .unwrap();
        let id = file["id"].as_str().unwrap();
        assert!(store.update_file_item(id, "delete", None).is_err());
        assert!(
            store
                .update_file_item(id, "rename", Some("../escape"))
                .is_err()
        );
        assert_eq!(
            store
                .update_file_item(id, "rename", Some("新文件"))
                .unwrap()["name"],
            "新文件.txt"
        );
        assert!(store.update_file_item(id, "trash", None).unwrap()["deletedAt"].is_number());
        assert!(
            store
                .update_file_item(id, "restore", None)
                .unwrap()
                .get("deletedAt")
                .is_none()
        );
        assert_eq!(store.read_file_item(id).unwrap().data.as_bytes(), bytes);
        assert_eq!(store.file_items(None).unwrap().len(), 1);
        store.update_file_item(id, "trash", None).unwrap();
        let mut paintings = serde_json::Map::new();
        paintings.insert("img".into(), json!({"files":{"input":[id],"output":[]}}));
        store.patch_records("paintings", &paintings, &[]).unwrap();
        assert!(store.update_file_item(id, "delete", None).is_err());
        store
            .patch_records("paintings", &serde_json::Map::new(), &["img".into()])
            .unwrap();
        store.update_file_item(id, "delete", None).unwrap();
        assert!(store.read_file_item(id).is_err());
        assert!(store.file_items(None).unwrap().is_empty());
    }

    #[test]
    fn file_refs_follow_message_lifetime_and_keep_binary_sizes_and_utf8() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let q = Message {
            id: "公开".into(),
            topic_id: "default".into(),
            attachments: [
                ("01.txt", "text/plain", "甲行\n乙行\n"),
                ("02.png", "image/png", "YQ=="),
                ("03.pdf", "application/pdf", "YWI="),
                ("03.pdf", "text/plain", "甲乙"),
            ]
            .map(|(name, mime, data)| Attachment {
                layout: None,
                name: name.into(),
                mime: mime.into(),
                data: data.into(),
            })
            .into(),
            ..Default::default()
        };
        store
            .begin(
                Some(&q),
                &[Message {
                    id: "答".into(),
                    topic_id: q.topic_id.clone(),
                    parent_id: Some(q.id.clone()),
                    role: Role::Assistant,
                    ..Default::default()
                }],
            )
            .unwrap();
        let entries = store.file_index(None).unwrap();
        assert_eq!(entries, store.file_index(Some(&q.id)).unwrap());
        assert_eq!(entries.len(), 4);
        for (i, size) in [14, 1, 2, 6].into_iter().enumerate() {
            assert_eq!(entries[i]["size"], size);
            assert!(entries[i].get("data").is_none());
            assert_eq!(
                store.file_attachment(&q.id, i as u32).unwrap().unwrap(),
                q.attachments[i]
            );
        }
        assert!(store.file_attachment(&q.id, u32::MAX).unwrap().is_none());
        assert!(store.file_index(Some("not-here")).unwrap().is_empty());
        store.delete_message(&q.id).unwrap();
        assert!(store.file_index(None).unwrap().is_empty());
        assert!(store.file_attachment(&q.id, 0).unwrap().is_none());
    }
}
