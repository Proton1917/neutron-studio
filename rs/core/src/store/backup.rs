//! Portable data is copied row by row. Device credentials, cache and freed SQLite pages stay local.
use super::{
    Connection, DbResult, Invalid, MIGRATIONS, OpenFlags, Store, StoreError, messages, migrate,
    transact,
};
use crate::model::{Message, Segment};
use rusqlite::{params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use uuid::Uuid;

const ARCHIVE_ID: i64 = 0x4e534231; // NSB1
const DAMAGED: &str = "备份不完整、格式不兼容或资料损坏。原资料未更改。";
const BUSY: &str = "请先停止正在生成或等待审批的回答，再操作备份。";
const PORTABLE: &str = "scope IN ('library','translate','legacy-import')
    OR (scope='preferences' AND key IN ('ui.theme_mode','app.language','ui.theme_user.color_primary',
    'ui.theme_user.font_family','ui.theme_user.code_font_family','chat.narrow_mode','topic.tab.position',
    'topic.tab.display_mode','topic.tab.show','menu.presentation_mode','chat.code.collapsible',
    'chat.code.wrappable','chat.code.show_line_numbers','chat.input.show_estimated_tokens',
    'chat.message.font','chat.message.font_size','chat.message.confirm_delete','chat.message.confirm_regenerate',
    'chat.message.keep_intermediate_text','chat.message.math.single_dollar','chat.message.multi_model.fold_display_mode',
    'chat.message.multi_model.grid_columns','chat.message.multi_model.grid_popover_trigger','chat.message.multi_model.style',
    'chat.message.navigation_mode','chat.message.render_as_markdown','chat.message.scroll_to_bottom_on_send',
    'chat.message.show_divider','chat.message.show_outline','chat.message.style','chat.message.thought.auto_collapse',
    'chat.message.user_content.default_expanded'))";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Contents {
    slim: bool,
    rows: [i64; 6],
}

fn contents(db: &Connection, slim: bool) -> DbResult<Contents> {
    let rows = db.query_row(
        "SELECT (SELECT count(*) FROM assistant), (SELECT count(*) FROM topic),
        (SELECT count(*) FROM message), (SELECT count(*) FROM selection),
        (SELECT count(*) FROM file_item), (SELECT count(*) FROM records WHERE scope<>'backup-info')",
        [], |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?]),
    )?;
    Ok(Contents { slim, rows })
}

fn idle(db: &Connection) -> DbResult<()> {
    if db
        .prepare("SELECT 1 FROM message WHERE status IN ('streaming','approval','running')")?
        .exists([])?
    {
        return Err(Invalid(BUSY));
    }
    Ok(())
}

fn schema(db: &Connection) -> DbResult<Vec<String>> {
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*' ORDER BY type,name")?
        .query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn check_tree(db: &Connection) -> DbResult<()> {
    idle(db)?;
    if db.prepare("PRAGMA foreign_key_check")?.exists([])?
        || !db
            .prepare("SELECT 1 FROM selection WHERE singleton=1")?
            .exists([])?
        || db.query_row(
            "WITH RECURSIVE reachable(id) AS (
          SELECT id FROM message WHERE parent_id IS NULL
          UNION ALL SELECT m.id FROM message m JOIN reachable p ON m.parent_id=p.id)
          SELECT (SELECT count(*) FROM reachable)<>(SELECT count(*) FROM message)",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Invalid(DAMAGED));
    }
    Ok(())
}

fn open_snapshot(path: &Path, live: &Connection) -> DbResult<(Connection, bool)> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
        return Err(Invalid(DAMAGED));
    }
    // An immutable read would silently ignore newer transactions in an external WAL.
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        if Path::new(&sidecar).try_exists()? {
            return Err(Invalid(
                "备份仍有关联的 SQLite 事务文件，请选择独立的 .nsrs 备份。",
            ));
        }
    }
    let mut uri = reqwest::Url::from_file_path(path).map_err(|_| Invalid(DAMAGED))?;
    uri.set_query(Some("immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; BEGIN",
    )?;
    if db.pragma_query_value(None, "application_id", |r| r.get::<_, i64>(0))? != ARCHIVE_ID
        || db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?
            != MIGRATIONS.len() as u32
        || schema(&db)? != schema(live)?
        || db.query_row(
            "SELECT page_count * page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get::<_, i64>(0),
        )? != meta.len() as i64
        || db.query_row("PRAGMA integrity_check(1)", [], |r| r.get::<_, String>(0))? != "ok"
    {
        return Err(Invalid(DAMAGED));
    }
    let raw: String = db.query_row(
        "SELECT value FROM records WHERE scope='backup-info' AND key='contents'",
        [],
        |r| r.get(0),
    )?;
    let manifest: Contents = serde_json::from_str(&raw)?;
    if contents(&db, manifest.slim)? != manifest || manifest.slim && manifest.rows[4] != 0 {
        return Err(Invalid(DAMAGED));
    }
    check_tree(&db)?;
    Ok((db, manifest.slim))
}

fn has_secret(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(has_secret),
        Value::Object(fields) => fields.iter().any(|(key, v)| {
            let name = key.replace(['-', '_'], "").to_ascii_lowercase();
            matches!(
                name.as_str(),
                "apikey"
                    | "apikeys"
                    | "password"
                    | "pass"
                    | "secret"
                    | "token"
                    | "authorization"
                    | "cookie"
                    | "accesstoken"
                    | "refreshtoken"
                    | "secretaccesskey"
                    | "customheaders"
                    | "httpheaders"
                    | "headers"
                    | "xapikey"
                    | "apitoken"
                    | "clientsecret"
                    | "secretkey"
            ) || has_secret(v)
        }),
        _ => false,
    }
}

fn check_record(scope: &str, key: &str, value: &Value) -> DbResult<()> {
    if has_secret(value) {
        return Err(Invalid("资料中含有凭据字段，已停止备份或恢复。"));
    }
    let valid = match scope {
        "preferences" => match key {
            "ui.theme_mode" => matches!(value.as_str(), Some("light" | "dark" | "system")),
            "chat.message.font_size" | "chat.message.multi_model.grid_columns" => {
                value.as_u64().is_some_and(|v| v > 0 && v <= 128)
            }
            "app.language"
            | "ui.theme_user.color_primary"
            | "ui.theme_user.font_family"
            | "ui.theme_user.code_font_family"
            | "topic.tab.position"
            | "topic.tab.display_mode"
            | "menu.presentation_mode"
            | "chat.message.font"
            | "chat.message.navigation_mode"
            | "chat.message.style"
            | "chat.message.multi_model.fold_display_mode"
            | "chat.message.multi_model.grid_popover_trigger"
            | "chat.message.multi_model.style" => value.is_string(),
            _ => value.is_boolean(),
        },
        "library" if key.starts_with("binding:") => value
            .as_array()
            .is_some_and(|ids| ids.iter().all(Value::is_string)),
        "translate" if key == "languages" => value.is_array(),
        "library" | "translate" | "paintings" => value.is_object(),
        "legacy-import" => true,
        _ => false,
    };
    if !valid {
        return Err(Invalid(DAMAGED));
    }
    Ok(())
}

fn copy_messages(src: &Connection, dst: &Connection, slim: bool) -> DbResult<()> {
    let mut stmt = src.prepare("SELECT payload FROM message ORDER BY rowid")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let mut msg: Message =
            serde_json::from_slice(row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?)?;
        if msg.id.is_empty()
            || msg.topic_id.is_empty()
            || msg.status.is_active()
            || msg.model.as_ref().is_some_and(|model| {
                model.options.as_ref().is_some_and(has_secret)
                    || model.provider.as_ref().is_some_and(has_secret)
                    || (!model.endpoint.is_empty()
                        && reqwest::Url::parse(&model.endpoint).map_or(true, |url| {
                            !url.username().is_empty()
                                || url.password().is_some()
                                || url.query().is_some()
                                || url.fragment().is_some()
                        }))
            })
        {
            return Err(Invalid("消息状态或模型配置不适合备份与恢复。"));
        }
        if slim {
            msg.attachments.clear();
            for turn in &mut msg.rounds {
                turn.attachments.clear();
            }
            for part in &mut msg.segments {
                if let Segment::Tool { image, .. } = part {
                    *image = None;
                }
            }
        }
        messages::insert(dst, &msg)?;
    }
    Ok(())
}

fn copy_rows(src: &Connection, dst: &Connection, slim: bool, importing: bool) -> DbResult<()> {
    idle(src)?;
    idle(dst)?;
    dst.execute_batch(
        "PRAGMA defer_foreign_keys=ON; DELETE FROM selection; DELETE FROM message;
        DELETE FROM topic; DELETE FROM assistant;",
    )?;
    let records = if slim {
        PORTABLE.to_owned()
    } else {
        dst.execute("DELETE FROM file_item", [])?;
        format!("({PORTABLE}) OR scope='paintings'")
    };
    dst.execute(&format!("DELETE FROM records WHERE {records}"), [])?;
    if importing {
        let unexpected = format!(
            "SELECT 1 FROM records WHERE NOT ({records})
            AND NOT (scope='backup-info' AND key='contents')"
        );
        if src.prepare(&unexpected)?.exists([])? {
            return Err(Invalid(DAMAGED));
        }
    }
    for (table, columns) in [
        ("assistant", "id,name,prompt,created_at"),
        (
            "topic",
            "id,assistant_id,title,archived,active_leaf_id,updated_at",
        ),
        ("selection", "singleton,topic_id"),
        ("file_item", "id,meta,content"),
        ("records", "scope,key,value"),
    ] {
        if table == "file_item" && slim {
            continue;
        }
        let filter = if table == "records" {
            format!("WHERE {records}")
        } else {
            "ORDER BY rowid".to_owned()
        };
        let mut select = src.prepare(&format!("SELECT {columns} FROM {table} {filter}"))?;
        let n = select.column_count();
        let bind = vec!["?"; n].join(",");
        let mut insert = dst.prepare(&format!("INSERT INTO {table}({columns}) VALUES({bind})"))?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            if table == "records" {
                let value: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
                check_record(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?, &value)?;
            }
            if table == "file_item" {
                let value: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
                if !value["name"].is_string()
                    || !value["mime"].is_string()
                    || has_secret(&value)
                    || value["id"] != row.get::<_, String>(0)?
                    || value["size"].as_u64()
                        != Some(
                            row.get_ref(2)?
                                .as_blob()
                                .map_err(rusqlite::Error::from)?
                                .len() as u64,
                        )
                {
                    return Err(Invalid(DAMAGED));
                }
            }
            insert.execute(params_from_iter(
                (0..n).map(|i| rusqlite::types::ToSqlOutput::Borrowed(row.get_ref_unwrap(i))),
            ))?;
        }
    }
    copy_messages(src, dst, slim)?;
    check_tree(dst)
}

fn snapshot(src: &Connection, path: &Path, slim: bool) -> DbResult<()> {
    let parent = path
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or(Invalid("请指定备份文件的完整路径。"))?;
    if path.try_exists()? {
        return Err(Invalid("备份文件已存在，请更换文件名。"));
    }
    let stage = parent.join(format!(".nsrs-{}.partial", Uuid::new_v4()));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&stage)?;
    let result = (|| -> DbResult<()> {
        let mut db = Connection::open_with_flags(
            &stage,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.execute_batch(
            "PRAGMA temp_store=MEMORY; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        migrate(&mut db)?;
        transact(&mut db, |out| {
            copy_rows(src, out, slim, false)?;
            out.pragma_update(None, "application_id", ARCHIVE_ID)?;
            out.execute(
                "INSERT INTO records VALUES ('backup-info','contents',?1)",
                params![serde_json::to_string(&contents(out, slim)?)?],
            )?;
            Ok(())
        })?;
        drop(db);
        file.sync_all()?;
        open_snapshot(&stage, src)?;
        fs::hard_link(&stage, path)?;
        Ok(())
    })();
    fs::remove_file(stage)?;
    result
}

fn safe_error(err: StoreError) -> String {
    match err {
        StoreError::Invalid(message) => message.into(),
        StoreError::File(_) => "备份文件读写失败，请检查位置、权限和可用空间。".into(),
        _ => DAMAGED.into(),
    }
}

impl Store {
    pub fn export_backup(&self, path: &Path, skip_files: bool) -> Result<(), String> {
        let writer = self.connection.lock().map_err(|_| "资料库锁已失效")?;
        let read = writer.unchecked_transaction().map_err(|_| BUSY)?;
        snapshot(&read, path, skip_files).map_err(safe_error)
    }

    pub fn restore_backup(&self, source: &Path, previous: &Path) -> Result<(), String> {
        let mut writer = self.connection.lock().map_err(|_| "资料库锁已失效")?;
        let (archive, slim) = open_snapshot(source, &writer).map_err(safe_error)?;
        transact(&mut writer, |live| {
            idle(live)?;
            snapshot(live, previous, false)?;
            copy_rows(&archive, live, slim, true)
        })
        .map_err(safe_error)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Profile;
    use super::*;
    use crate::model::{Attachment, Role, Status};
    use serde_json::json;

    fn archive(db: &Store, name: &str) -> std::path::PathBuf {
        Path::new(db.connection.lock().unwrap().path().unwrap()).with_file_name(name)
    }

    fn conversation(db: &Store, status: Status) {
        let q = Message {
            id: "question".into(),
            topic_id: "default".into(),
            attachments: vec![Attachment {
                layout: None,
                name: "方格.txt".into(),
                mime: "text/plain".into(),
                data: "格子附件".into(),
            }],
            ..Message::default()
        };
        let a = Message {
            id: "answer".into(),
            topic_id: "default".into(),
            parent_id: Some("question".into()),
            role: Role::Assistant,
            segments: vec![Segment::Text {
                text: "最少 7 个矩形".into(),
            }],
            status,
            ..Message::default()
        };
        db.begin(Some(&q), &[a]).unwrap();
    }

    #[test]
    fn portable_restore_reopens_chat_and_previous_copy_without_device_secrets() {
        let dir = Profile::new();
        let db = dir.open();
        let path = archive(&db, "公开备份 #1.nsrs");
        let prior = path.with_file_name("prior.nsrs");

        conversation(&db, Status::Complete);
        let mut alternate = db.message("answer").unwrap();
        alternate.id = "alternate".into();
        db.begin(None, &[alternate.clone()]).unwrap();
        db.select_branch("default", "answer").unwrap();
        let item = db
            .add_file_item("验证.txt", "text/plain", b"example")
            .unwrap();
        db.patch_records(
            "preferences",
            json!({"ui.theme_mode":"dark","data.backup.webdav.pass":"EXCLUDED_MARKER"})
                .as_object()
                .unwrap(),
            &[],
        )
        .unwrap();
        db.patch_records(
            "providers",
            json!({"metadata":{"apiKey":"EXCLUDED_MARKER"}})
                .as_object()
                .unwrap(),
            &[],
        )
        .unwrap();
        db.export_backup(&path, false).unwrap();
        assert!(
            !fs::read(&path)
                .unwrap()
                .windows(15)
                .any(|v| v == b"EXCLUDED_MARKER")
        );
        db.delete_message("question").unwrap();
        db.patch_records(
            "preferences",
            json!({"ui.theme_mode":"light","data.backup.webdav.pass":"LOCAL_MARKER"})
                .as_object()
                .unwrap(),
            &[],
        )
        .unwrap();
        assert!(db.export_backup(&path, false).is_err());
        db.restore_backup(&path, &prior).unwrap();
        assert_eq!(db.message("answer").unwrap().text(), "最少 7 个矩形");
        drop(db);
        let db = dir.open();
        assert_eq!(
            db.topic("default").unwrap().active_leaf_id.as_deref(),
            Some("answer")
        );
        assert_eq!(db.search("矩形").unwrap().len(), 2);
        assert_eq!(db.message("alternate").unwrap(), alternate);
        assert_eq!(
            db.file_attachment("question", 0).unwrap().unwrap().data,
            "格子附件"
        );
        assert_eq!(
            db.read_file_item(item["id"].as_str().unwrap())
                .unwrap()
                .data,
            "example"
        );
        assert_eq!(
            db.record("preferences", "ui.theme_mode").unwrap(),
            Some(json!("dark"))
        );
        assert_eq!(
            db.record("preferences", "data.backup.webdav.pass").unwrap(),
            Some(json!("LOCAL_MARKER"))
        );
        db.restore_backup(&prior, &path.with_file_name("second.nsrs"))
            .unwrap();
        assert!(db.message("answer").is_err());
        assert_eq!(
            db.record("preferences", "ui.theme_mode").unwrap(),
            Some(json!("light"))
        );
    }

    #[test]
    fn slim_copy_omits_attachments_and_keeps_destination_library() {
        let dir = Profile::new();
        let db = dir.open();
        let path = archive(&db, "text.nsrs");

        conversation(&db, Status::Complete);
        db.add_file_item("ignored.txt", "text/plain", b"file body")
            .unwrap();
        db.export_backup(&path, true).unwrap();
        let other = Profile::new();
        let target = other.open();
        let retained = target
            .add_file_item("keep.txt", "text/plain", b"keep")
            .unwrap();
        target
            .restore_backup(&path, &path.with_file_name("keep.nsrs"))
            .unwrap();
        assert_eq!(target.file_items(None).unwrap(), vec![retained]);
        assert!(target.message("question").unwrap().attachments.is_empty());
        assert_eq!(target.message("answer").unwrap().text(), "最少 7 个矩形");
    }

    #[test]
    fn active_answers_damaged_files_and_changed_schema_cannot_replace_live_data() {
        let dir = Profile::new();
        let db = dir.open();
        let path = archive(&db, "new.nsrs");
        let prior = path.with_file_name("prior.nsrs");

        db.export_backup(&path, false).unwrap();
        conversation(&db, Status::Approval);
        assert!(db.restore_backup(&path, &prior).is_err());
        assert!(db.export_backup(&prior, false).is_err());
        assert!(!prior.exists());
        let mut answer = db.message("answer").unwrap();
        answer.status = Status::Stopped;
        db.save(&mut answer).unwrap();
        let journal = path.with_extension("nsrs-wal");
        fs::write(&journal, b"pending").unwrap();
        assert!(db.restore_backup(&path, &prior).is_err());
        fs::remove_file(journal).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE VIEW extra AS SELECT id FROM assistant;")
            .unwrap();
        assert!(db.restore_backup(&path, &prior).is_err());
        fs::write(&path, b"damaged").unwrap();
        assert!(db.restore_backup(&path, &prior).is_err());
        assert!(!prior.exists());
        assert_eq!(db.message("answer").unwrap(), answer);
    }

    #[test]
    fn credentials_and_device_authorizations_are_not_portable() {
        let dir = Profile::new();
        let db = dir.open();
        let file = archive(&db, "preferences.nsrs");
        db.patch_records("library",json!({"assistant:default":{"settings":{"customHeaders":{"example":"EXCLUDED_MARKER"}}}}).as_object().unwrap(),&[]).unwrap();
        let error = db.export_backup(&file, false).unwrap_err();
        assert!(!error.contains("EXCLUDED_MARKER") && !file.exists());
        db.patch_records(
            "library",
            &Default::default(),
            &["assistant:default".into()],
        )
        .unwrap();
        db.patch_records(
            "preferences",
            json!({"ui.theme_mode":"dark"}).as_object().unwrap(),
            &[],
        )
        .unwrap();
        db.export_backup(&file, false).unwrap();
        Connection::open(&file)
            .unwrap()
            .execute(
                "UPDATE records SET scope='external_tools' WHERE scope='preferences'",
                [],
            )
            .unwrap();
        assert!(
            db.restore_backup(&file, &archive(&db, "previous.nsrs"))
                .is_err()
        );
        assert!(db.records("external_tools").unwrap().is_empty());
        assert_eq!(
            db.record("preferences", "ui.theme_mode").unwrap(),
            Some(json!("dark"))
        );
    }

    #[test]
    fn invalid_payload_rolls_back_the_whole_transaction() {
        let dir = Profile::new();
        let db = dir.open();
        let path = archive(&db, "input.nsrs");

        conversation(&db, Status::Complete);
        db.export_backup(&path, false).unwrap();
        db.rename_topic("default", "保留此名称").unwrap();
        Connection::open(&path).unwrap().execute("UPDATE message SET payload=json_set(payload,'$.segments','invalid') WHERE id='answer'",[]).unwrap();
        assert!(
            db.restore_backup(&path, &path.with_file_name("prior.nsrs"))
                .is_err()
        );
        assert_eq!(db.topic("default").unwrap().title, "保留此名称");
        assert_eq!(db.message("answer").unwrap().text(), "最少 7 个矩形");
    }
}
