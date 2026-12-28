//! Atomic edits for the 2.3.5 library. Content stays in the native topic and message tables.
use super::{DbResult, Invalid, Store, library::select, transact};
use crate::model::{Assistant, Topic};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const UNLINKED: &str = "__unlinked__";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Edit {
    CreateAssistant {
        id: String,
        name: String,
        prompt: String,
    },
    UpdateAssistant {
        id: String,
        name: String,
        prompt: String,
    },
    DeleteAssistant {
        id: String,
        archived: bool,
    },
    DuplicateTopic {
        id: String,
        source_id: String,
        node_id: String,
        name: Option<String>,
    },
    CreateTopic {
        id: String,
        assistant_id: Option<String>,
        name: String,
        created_at: i64,
    },
    UpdateTopic {
        id: String,
        assistant_id: Option<String>,
        name: Option<String>,
    },
    SetArchived {
        id: String,
        archived: bool,
    },
    DeleteTopic {
        id: String,
        archived: bool,
    },
    ActiveNode {
        id: String,
        node_id: String,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct LibraryPatch {
    edits: Vec<Edit>,
    updates: Map<String, Value>,
    deletions: Vec<String>,
}

fn owner<'a>(db: &Connection, id: Option<&'a str>) -> DbResult<&'a str> {
    if let Some(id) = id {
        return Ok(id);
    }
    // Native topics have a non-null owner FK. Unlinked chats need an empty prompt.
    db.execute(
        "INSERT OR IGNORE INTO assistant(id,name,prompt) VALUES (?1,'','')",
        [UNLINKED],
    )?;
    Ok(UNLINKED)
}

fn edit(db: &Connection, op: &Edit) -> DbResult<()> {
    let n = match op {
        Edit::CreateAssistant { id, name, prompt } => db.execute(
            "INSERT INTO assistant(id,name,prompt) VALUES(?1,?2,?3)",
            [id, name, prompt],
        )?,
        Edit::UpdateAssistant { id, name, prompt } => db.execute(
            "UPDATE assistant SET name=?2,prompt=?3 WHERE id=?1",
            [id, name, prompt],
        )?,
        Edit::DeleteAssistant { id, archived } => {
            if id == UNLINKED {
                return Err(Invalid("未关联的对话没有可删除的助手"));
            }
            let active: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM message m JOIN topic t ON m.topic_id=t.id
                 WHERE t.assistant_id=?1 AND m.status IN ('streaming','approval','running'))",
                [id], |row| row.get(0),
            )?;
            if active {
                return Err(Invalid("请先停止生成，再删除助手"));
            }
            db.execute(
                "UPDATE topic SET assistant_id=?1 WHERE assistant_id=?2",
                [owner(db, None)?, id],
            )?;
            db.execute(
                "DELETE FROM assistant WHERE id=?1 AND EXISTS(
                    SELECT 1 FROM records WHERE scope='library' AND key='assistant:'||?1
                       AND value ->> '$.deletedAt' IS NOT NULL) = ?2",
                params![id, archived],
            )?
        }
        Edit::DuplicateTopic { id,source_id,node_id,name } => {
            super::branches::copy_branch_tx(db,source_id,node_id,id,name.as_deref())?;
            return Ok(());
        }
        Edit::CreateTopic {
            id,
            assistant_id,
            name,
            created_at,
        } => db.prepare_cached(
            "INSERT INTO topic(id,assistant_id,title,updated_at) VALUES(?1,?2,?3,?4)",
        )?.execute(params![id, owner(db, assistant_id.as_deref())?, name, created_at])?,
        Edit::UpdateTopic {
            id,
            assistant_id,
            name,
        } => db.execute(
            "UPDATE topic SET assistant_id=?2,title=coalesce(?3,title) WHERE id=?1 AND archived=0",
            params![id, owner(db, assistant_id.as_deref())?, name],
        )?,
        Edit::SetArchived { id, archived } => db.execute(
            "UPDATE topic SET archived=?2 WHERE id=?1 AND archived<>?2 AND (NOT ?2 OR NOT EXISTS(
                 SELECT 1 FROM message WHERE topic_id=?1 AND status IN ('streaming','approval','running')))",
            params![id, archived],
        )?,
        Edit::DeleteTopic { id, archived } => db.execute(
            "DELETE FROM topic WHERE id=?1 AND archived=?2",
            params![id, archived],
        )?,
        Edit::ActiveNode { id, node_id } => db.execute(
            "UPDATE topic SET active_leaf_id=?2 WHERE id=?1 AND archived=0
               AND EXISTS(SELECT 1 FROM message WHERE id=?2 AND topic_id=?1)",
            params![id, node_id],
        )?,
    };
    if n != 1 {
        return Err(Invalid("话题或助手已变更，请刷新后重试"));
    }
    Ok(())
}

// Only the leased writer needs triggers. The reader observes the counter and rows in the same transaction.
pub(super) fn track_library(writer: &Connection) -> DbResult<()> {
    for table in ["assistant", "topic", "records"] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            let when = match (table, event) {
                ("records", "DELETE") => "WHEN OLD.scope='library'",
                ("records", "UPDATE") => {
                    "WHEN (OLD.scope='library' OR NEW.scope='library') AND (OLD.value<>NEW.value OR OLD.key<>NEW.key OR OLD.scope<>NEW.scope)"
                }
                ("records", _) => "WHEN NEW.scope='library'",
                _ => "",
            };
            writer.execute_batch(&format!(
                "CREATE TEMP TRIGGER library_{table}_{event} AFTER {event} ON main.{table} {when}
                 BEGIN
                   INSERT INTO records(scope,key,value) VALUES ('library-version','current','1')
                   ON CONFLICT(scope,key) DO UPDATE SET value=CAST(records.value+1 AS TEXT);
                 END;"
            ))?;
        }
    }
    Ok(())
}

fn revision(db: &Connection) -> DbResult<u64> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT CAST(value AS INTEGER) FROM records
         WHERE scope='library-version' AND key='current'),0)",
        [],
        |row| row.get::<_, i64>(0),
    )? as u64)
}

fn metadata(db: &Connection, key: &str, value: &Value) -> DbResult<()> {
    db.prepare_cached(
        "INSERT INTO records(scope,key,value) VALUES('library',?1,?2)
         ON CONFLICT(scope,key) DO UPDATE SET value=excluded.value WHERE records.value<>excluded.value",
    )?.execute(params![key, serde_json::to_string(value)?])?;
    Ok(())
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryIndex {
    pub assistants: Vec<Assistant>,
    pub topics: Vec<Topic>,
    pub topic_id: Option<String>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub records: Map<String, Value>,
    pub revision: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

impl Store {
    /// Data and revision belong to one SQLite snapshot. Message-only views always read their exact IDs.
    pub fn library_index(
        &self,
        topic_id: Option<&str>,
        assistant_id: Option<&str>,
        previous: Option<u64>,
        selection_only: bool,
    ) -> Result<LibraryIndex, String> {
        if selection_only {
            return Ok(LibraryIndex {
                topic_id: self.selected_topic()?,
                ..Default::default()
            });
        }
        self.read(|db| {
            let tx = db.unchecked_transaction()?;
            let mut index = LibraryIndex::default();
            if topic_id.is_some() || assistant_id.is_some() {
                if let Some(id) = topic_id
                    && let Some(t) = tx
                        .query_row(
                            "SELECT * FROM topic WHERE id=?1",
                            [id],
                            super::library::topic,
                        )
                        .optional()?
                {
                    index.topics.push(t);
                }
                let owner = index
                    .topics
                    .first()
                    .map(|t| t.assistant_id.as_str())
                    .or(assistant_id);
                if let Some(id) = owner
                    && id != UNLINKED
                    && let Some(a) = tx
                        .query_row(
                            "SELECT * FROM assistant WHERE id=?1",
                            [id],
                            super::library::assistant,
                        )
                        .optional()?
                {
                    index.assistants.push(a);
                }
                let mut details = tx.prepare_cached(
                    "SELECT key,value FROM records WHERE scope='library'
                      AND key IN ('topic:'||?1, 'assistant:'||?2)",
                )?;
                let mut rows = details.query(params![topic_id, owner])?;
                while let Some(row) = rows.next()? {
                    let value = row.get_ref(1)?.as_bytes().map_err(rusqlite::Error::from)?;
                    index
                        .records
                        .insert(row.get(0)?, serde_json::from_slice(value)?);
                }
            } else {
                index.topic_id = super::library::selected_topic(&tx)?;
                index.revision = revision(&tx)?;
                index.unchanged = previous == Some(index.revision);
                if !index.unchanged {
                    index.assistants = tx
                        .prepare("SELECT * FROM assistant ORDER BY rowid")?
                        .query_map([], super::library::assistant)?
                        .collect::<rusqlite::Result<_>>()?;
                    index.topics = tx
                        .prepare("SELECT * FROM topic ORDER BY updated_at DESC,rowid DESC")?
                        .query_map([], super::library::topic)?
                        .collect::<rusqlite::Result<_>>()?;
                    let mut details =
                        tx.prepare("SELECT key,value FROM records WHERE scope='library'")?;
                    let mut rows = details.query([])?;
                    while let Some(row) = rows.next()? {
                        let value = row.get_ref(1)?.as_bytes().map_err(rusqlite::Error::from)?;
                        index
                            .records
                            .insert(row.get(0)?, serde_json::from_slice(value)?);
                    }
                }
            }
            tx.commit()?;
            Ok(index)
        })
    }

    pub fn library_patch(&self, changes: LibraryPatch) -> Result<(), String> {
        self.library_patch_delta(changes, None).map(drop)
    }

    /// Return one replacement row only when no other edit occurred since the caller's snapshot.
    pub fn library_patch_delta(
        &self,
        changes: LibraryPatch,
        previous: Option<u64>,
    ) -> Result<Option<(u64, Topic)>, String> {
        self.write(|db| {
            let single = match changes.edits.as_slice() {
                [
                    Edit::UpdateTopic { id, .. }
                    | Edit::SetArchived { id, .. }
                    | Edit::ActiveNode { id, .. },
                ] if previous.is_some()
                    && changes.deletions.is_empty()
                    && changes.updates.len() == 1
                    && changes.updates.contains_key(&format!("topic:{id}"))
                    && previous == Some(revision(db)?) =>
                {
                    Some(id)
                }
                _ => None,
            };
            for op in &changes.edits {
                edit(db, op)?;
            }
            for (key, value) in changes.updates {
                metadata(db, &key, &value)?;
            }
            for key in changes.deletions {
                db.execute(
                    "DELETE FROM records WHERE scope='library' AND key=?1",
                    [key],
                )?;
            }
            if let Some(id) = single {
                let topic = db.query_row(
                    "SELECT * FROM topic WHERE id=?1",
                    [id],
                    super::library::topic,
                )?;
                return Ok(Some((revision(db)?, topic)));
            }
            Ok(None)
        })
    }

    pub fn library_stats(&self, assistant_id: &str) -> Result<Value, String> {
        self.read(|db| {
            let now = chrono::Utc::now().timestamp_millis();
            let mut query = db.prepare(
                "SELECT t.id,t.title,t.updated_at,count(m.id),
                    coalesce(sum(CASE WHEN m.role='assistant' AND
                       (m.payload ->> '$.createdAt') BETWEEN ?2 AND ?3
                       THEN (m.payload ->> '$.usage.input') + (m.payload ->> '$.usage.output') END),0)
                 FROM topic t LEFT JOIN message m ON m.topic_id=t.id
                 WHERE t.assistant_id=?1 AND t.archived=0 GROUP BY t.id
                 ORDER BY t.updated_at DESC,t.id",
            )?;
            let mut rows = query.query(params![assistant_id, now - 7 * 86_400_000, now])?;
            let mut recent = Vec::new();
            let (mut topics, mut messages, mut tokens) = (0i64, 0i64, 0i64);
            while let Some(row) = rows.next()? {
                topics += 1;
                let count: i64 = row.get(3)?;
                messages += count;
                tokens += row.get::<_, i64>(4)?;
                if recent.len() < 5 {
                    let date = chrono::DateTime::from_timestamp_millis(row.get(2)?)
                        .ok_or(Invalid("话题时间无效"))?;
                    recent.push(json!({
                        "id":row.get::<_,String>(0)?, "name":row.get::<_,String>(1)?,
                        "lastActivityAt":date.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                        "messageCount":count,
                    }));
                }
            }
            Ok(json!({"topicCount":topics,"messageCount":messages,"recentTokens":tokens,"recentTopics":recent}))
        })
    }

    /// The assistant profile only includes files from successful generate_image calls.
    pub fn assistant_images(&self, assistant_id: &str) -> Result<Vec<Value>, String> {
        self.read(|db| {
            let mut files = db.prepare(
                "SELECT meta ->> '$.name', length(content) FROM file_item
                 WHERE id=?1 AND meta ->> '$.deletedAt' IS NULL AND meta ->> '$.mime' LIKE 'image/%'",
            )?;
            let mut query = db.prepare(
                "SELECT t.id,t.title,m.payload ->> '$.createdAt',s.value ->> '$.result'
                 FROM topic t JOIN message m ON m.topic_id=t.id, json_each(m.payload,'$.segments') s
                 WHERE t.assistant_id=?1 AND t.archived=0 AND m.role='assistant'
                   AND instr(m.searchable_text,'generate_image')>0 AND s.value ->> '$.kind'='tool'
                   AND s.value ->> '$.call.name'='generate_image' AND s.value ->> '$.status'='success'
                 ORDER BY 3 DESC,m.rowid DESC",
            )?;
            let mut rows = query.query([assistant_id])?;
            let mut seen = std::collections::HashSet::new();
            let mut images = Vec::new();
            while let Some(row) = rows.next()? {
                let Some(raw) = row.get::<_, Option<String>>(3)? else { continue; };
                let Ok(output) = serde_json::from_str::<Value>(&raw) else { continue; };
                let Some(entries) = output.get("content").unwrap_or(&output).as_array() else { continue; };
                let source: String = row.get(0)?;
                for item in entries {
                    let (Some(id), Some(_)) = (item["id"].as_str(), item["name"].as_str()) else { continue; };
                    let key = format!("{source}/{id}");
                    if !seen.insert(key.clone()) { continue; }
                    let file = files.query_row([id], |r| Ok((r.get::<_,String>(0)?, r.get::<_,i64>(1)?))).optional()?;
                    let Some((title, size)) = file else { continue; };
                    let stamp = chrono::DateTime::from_timestamp_millis(row.get(2)?)
                        .ok_or(Invalid("消息时间无效"))?;
                    images.push(json!({
                        "id": key, "sourceId": source, "sourceName": row.get::<_, String>(1)?,
                        "fileEntryId": id, "title": title, "size": size, "kind": "media",
                        "reportedAt": stamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    }));
                }
            }
            Ok(images)
        })
    }

    pub fn create_temporary_topic(
        &self,
        topic: &Topic,
        assistant: Option<&Assistant>,
    ) -> Result<(), String> {
        if self.reader.is_some() || topic.id == "default" {
            return Err("临时对话只能在内存中创建".into());
        }
        self.write(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER IF NOT EXISTS release_temporary_owner
                 AFTER DELETE ON main.topic WHEN OLD.assistant_id<>'default'
                 BEGIN
                    DELETE FROM assistant WHERE id=OLD.assistant_id
                      AND NOT EXISTS (SELECT 1 FROM topic WHERE assistant_id=OLD.assistant_id);
                 END;",
            )?;
            if let Some(a) = assistant {
                db.execute(
                    "INSERT INTO assistant(id,name,prompt) VALUES(?1,?2,?3)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name,prompt=excluded.prompt",
                    params![a.id, a.name, a.prompt],
                )?;
            }
            edit(
                db,
                &Edit::CreateTopic {
                    id: topic.id.clone(),
                    assistant_id: assistant.map(|a| a.id.clone()),
                    name: topic.title.clone(),
                    created_at: topic.updated_at,
                },
            )
        })
    }

    /// Close admission now. Keep live rows until the engine commits their final cancellation.
    pub fn discard_temporary_topic(&self, id: &str) -> Result<(), String> {
        if self.reader.is_some() || id == "default" {
            return Err("只能关闭临时话题".into());
        }
        self.write(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER IF NOT EXISTS release_closed_topic
                 AFTER UPDATE OF payload ON main.message
                 WHEN OLD.status IN ('streaming','approval','running')
                   AND NEW.status NOT IN ('streaming','approval','running')
                 BEGIN
                     DELETE FROM topic WHERE id=NEW.topic_id AND archived=1 AND id<>'default'
                       AND NOT EXISTS (SELECT 1 FROM message WHERE topic_id=NEW.topic_id
                         AND status IN ('streaming','approval','running'));
                 END;",
            )?;
            let active = db.execute(
                "UPDATE topic SET archived=1 WHERE id=?1 AND EXISTS(
                    SELECT 1 FROM message WHERE topic_id=?1 AND status IN ('streaming','approval','running'))",
                [id],
            )?;
            if active == 0 {
                db.execute("DELETE FROM topic WHERE id=?1", [id])?;
            }
            Ok(())
        })
    }

    /// Hold the in-memory writer until the persistent transaction commits. Failed saves remain recoverable.
    pub fn persist_temporary_topic(
        &self,
        memory: &Store,
        id: &str,
        extras: &Value,
    ) -> Result<(), String> {
        if memory.reader.is_some() || std::ptr::eq(self, memory) || id == "default" {
            return Err("无效的临时话题".into());
        }
        memory.write(|source| {
            let topic = source.query_row("SELECT * FROM topic WHERE id=?1 AND archived=0", [id], super::library::topic)
                .optional()?.ok_or(Invalid("临时话题已关闭"))?;
            let active: bool = source.query_row(
                "SELECT EXISTS(SELECT 1 FROM message WHERE topic_id=?1 AND status IN ('streaming','approval','running'))",
                [id],|row|row.get(0),
            )?;
            if active {
                return Err(Invalid("请等回答完成或停止后再保存临时话题"));
            }
            let mut dst = self.connection.lock().map_err(|_| Invalid("资料库锁已失效"))?;
            transact(&mut dst, |db| {
                let origin: Option<String> = db.query_row(
                    "SELECT id FROM assistant WHERE id=?1", [&topic.assistant_id], |row| row.get(0),
                ).optional()?;
                db.execute(
                    "INSERT INTO topic(id,assistant_id,title,active_leaf_id,updated_at) VALUES(?1,?2,?3,?4,?5)",
                    params![topic.id, owner(db, origin.as_deref())?, topic.title, topic.active_leaf_id, topic.updated_at],
                )?;
                let mut query = source.prepare(
                    "SELECT payload,searchable_text FROM message WHERE topic_id=?1 ORDER BY rowid",
                )?;
                let mut rows = query.query([id])?;
                let mut save = db.prepare("INSERT INTO message(payload,searchable_text) VALUES(?1,?2)")?;
                while let Some(row) = rows.next()? {
                    save.execute(params![row.get::<_, String>(0)?, row.get::<_, String>(1)?])?;
                }
                metadata(db, &format!("topic:{id}"), extras)?;
                select(db, id)?;
                source.execute("DELETE FROM topic WHERE id=?1", [id])?;
                Ok(())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Message, Role, Segment, Status};
    use std::path::Path;

    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.context/tmp")
                .join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn open(&self) -> Store {
            Store::open(&self.0.join("library.sqlite")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn patch(db: &Store, value: Value) -> Result<(), String> {
        db.library_patch(serde_json::from_value(value).unwrap())
    }

    fn send(db: &Store, id: &str) -> Message {
        let q = Message {
            id: "original-question".into(),
            topic_id: id.into(),
            segments: vec![Segment::Text {
                text: "从空位继续".into(),
            }],
            ..Default::default()
        };
        let mut a = Message {
            id: "answer".into(),
            role: Role::Assistant,
            topic_id: id.into(),
            parent_id: Some(q.id.clone()),
            status: Status::Streaming,
            created_at: chrono::Utc::now().timestamp_millis(),
            ..Default::default()
        };
        a.usage.input = 20;
        a.usage.output = 8;
        db.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
        a
    }

    #[test]
    fn single_topic_delta_requires_the_matching_base_and_no_other_changes() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let catalog = || db.library_index(None, None, None, false).unwrap();
        let update = |archived, extra| {
            let mut changes = json!({"edits":[{"op":"setArchived","id":"default","archived":archived}],
                "updates":{"topic:default":{"orderKey":"a0"}}});
            if extra {
                changes["deletions"] = json!(["pin:test"]);
            }
            serde_json::from_value(changes).unwrap()
        };
        let start = catalog().revision;
        let (revision, topic) = db
            .library_patch_delta(update(true, false), Some(start))
            .unwrap()
            .unwrap();
        assert!(topic.archived);
        assert!(
            db.library_index(None, None, Some(revision), false)
                .unwrap()
                .unchanged
        );
        db.create_topic("default", "并发新增").unwrap();
        assert!(
            db.library_patch_delta(update(false, false), Some(revision))
                .unwrap()
                .is_none()
        );
        let fresh = catalog();
        assert_eq!(fresh.topics.len(), 2);
        assert!(fresh.topics.iter().all(|t| !t.archived));
        assert!(
            db.library_patch_delta(update(true, true), Some(fresh.revision))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn catalog_clock_tracks_committed_rows_and_metadata_not_answer_checkpoints() {
        let dir = Fixture::new();
        let db = dir.open();
        let other = db.create_assistant_with_topic("几何", "独立助手").unwrap();
        let mut live = send(&db, "default");
        let original = db.library_index(None, None, None, false).unwrap();
        let refresh = |revision| db.library_index(None, None, Some(revision), false).unwrap();
        live.sequence += 1;
        db.save(&mut live).unwrap();
        db.patch_records("cache", &Map::from_iter([("ui".into(), json!(1))]), &[])
            .unwrap();
        db.select_topic(&other.id).unwrap();
        let saved = refresh(original.revision);
        assert!(saved.unchanged && saved.topics.is_empty() && saved.records.is_empty());
        assert_eq!(saved.topic_id.as_ref(), Some(&other.id));
        let selected = db.library_index(None, None, None, true).unwrap();
        assert_eq!(selected.topic_id, saved.topic_id);
        assert!(selected.assistants.is_empty() && selected.topics.is_empty());

        let mut writer = db.connection.lock().unwrap();
        let tx = writer.transaction().unwrap();
        tx.execute("UPDATE topic SET title='新名称' WHERE id='default'", [])
            .unwrap();
        metadata(&tx, "topic:default", &json!({"orderKey":"a0"})).unwrap();
        metadata(&tx, "assistant:default", &json!({"emoji":"📐"})).unwrap();
        metadata(&tx, "group:test", &json!({"name":"分组"})).unwrap();
        assert!(refresh(original.revision).unchanged);
        let previous = db
            .library_index(Some("default"), None, None, false)
            .unwrap();
        assert_ne!(previous.topics[0].title, "新名称");
        assert!(previous.records.is_empty());
        tx.commit().unwrap();
        drop(writer);

        let current = refresh(original.revision);
        assert!(!current.unchanged);
        assert_eq!(current.records.len(), 3);
        let detail = db
            .library_index(Some("default"), None, Some(current.revision), false)
            .unwrap();
        assert_eq!(detail.topics.len(), 1);
        assert_eq!(detail.assistants.len(), 1);
        assert_eq!(detail.records.len(), 2);
        assert_eq!(detail.records["assistant:default"]["emoji"], "📐");
        assert_eq!(detail.topics[0].title, "新名称");
        assert_eq!(detail.topics[0].active_leaf_id.as_deref(), Some("answer"));
        let author = db
            .library_index(None, Some("default"), None, false)
            .unwrap();
        assert!(author.topics.is_empty());
        assert_eq!(author.records.len(), 1);
        assert_eq!(author.assistants, detail.assistants);

        assert!(patch(&db, json!({"edits":[{"op":"updateTopic","assistantId":"default","id":"default","name":"未提交"}],"updates":{"":0}})).is_err());
        assert!(refresh(current.revision).unchanged);
        patch(&db, json!({"deletions":["group:test"]})).unwrap();
        let removed = refresh(current.revision);
        assert!(!removed.unchanged && !removed.records.contains_key("group:test"));
        drop(db);
        let db = dir.open();
        assert!(
            db.library_index(None, None, Some(removed.revision), false)
                .unwrap()
                .unchanged
        );
        db.archive_topic("default", true).unwrap();
        let archived = db
            .library_index(None, None, Some(removed.revision), false)
            .unwrap();
        assert!(!archived.unchanged);
        assert!(
            archived
                .topics
                .iter()
                .any(|t| t.id == "default" && t.archived)
        );
    }

    #[test]
    fn branch_activation_without_a_timestamp_change_still_advances_the_catalog() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let mut answer = send(&db, "default");
        answer.status = Status::Complete;
        db.save(&mut answer).unwrap();
        answer.id = "second".into();
        db.begin(None, &[answer]).unwrap();
        let before = db.library_index(None, None, None, false).unwrap();
        db.select_branch("default", "answer").unwrap();
        let after = db
            .library_index(None, None, Some(before.revision), false)
            .unwrap();
        assert_eq!(before.topics[0].updated_at, after.topics[0].updated_at);
        assert_eq!(after.topics[0].active_leaf_id.as_deref(), Some("answer"));
        assert_ne!(before.revision, after.revision);
    }

    #[test]
    fn moving_and_removing_an_assistant_preserves_the_conversation_and_checks_the_trash_state() {
        let dir = Fixture::new();
        let db = dir.open();
        let create = json!({"op":"createAssistant","id":"owner","name":"几何","prompt":"证明"});
        let change = json!({"op":"updateTopic","id":"default","assistantId":"owner"});
        assert!(patch(&db, json!({"edits":[create,change],"updates":{"":{}}})).is_err());
        assert!(db.assistant("owner").is_err());
        assert_eq!(db.topic("default").unwrap().assistant_id, "default");
        patch(
            &db,
            json!({"edits":[create,change],"updates":{"topic:default":{"orderKey":"a0"}}}),
        )
        .unwrap();
        let mut a = send(&db, "default");
        let archive = json!({"op":"setArchived","id":"default","archived":true});
        assert!(patch(&db, json!({"edits":[archive]})).is_err());
        a.status = Status::Complete;
        db.save(&mut a).unwrap();
        let stats = db.library_stats("owner").unwrap();
        assert_eq!(stats["messageCount"], 2);
        assert_eq!(stats["recentTokens"], 28);
        let deletion = json!({"op":"deleteAssistant","id":"owner","archived":true});
        assert!(patch(&db, json!({"edits":[deletion]})).is_err());
        assert_eq!(db.topic("default").unwrap().assistant_id, "owner");
        patch(&db,json!({"edits":[archive],"updates":{"assistant:owner":{"deletedAt":"2026-12-26T12:35:00Z"}}})).unwrap();
        patch(
            &db,
            json!({"edits":[deletion],"deletions":["assistant:owner"]}),
        )
        .unwrap();
        drop(db);
        let db = dir.open();
        let t = db.topic("default").unwrap();
        assert!(t.archived);
        assert_eq!(t.assistant_id, UNLINKED);
        assert_eq!(db.assistant(UNLINKED).unwrap().prompt, "");
        assert_eq!(db.message("answer").unwrap(), a);
        assert_eq!(
            db.record("library", "topic:default").unwrap().unwrap()["orderKey"],
            "a0"
        );
    }

    #[test]
    fn profile_images_require_a_saved_success_and_a_live_file_and_topic() {
        use crate::model::{ToolCall, ToolStatus};
        let db = Store::open(Path::new(":memory:")).unwrap();
        let bytes = include_bytes!("../../../../build/icons/128x128.png");
        let file = db.add_file_item("正方形.png", "image/png", bytes).unwrap();
        let mut a = send(&db, "default");
        a.status = Status::Complete;
        a.segments = vec![Segment::Tool {
            call: ToolCall {
                name: "generate_image".into(),
                ..Default::default()
            },
            approved: Some(true),
            image: None,
            progress: None,
            status: ToolStatus::Success,
            result: Some(json!({"content":[file,file]}).to_string()),
        }];
        db.save(&mut a).unwrap();
        let outputs = db.assistant_images("default").unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0]["title"], "正方形.png");
        assert_eq!(outputs[0]["size"], bytes.len());
        db.archive_topic("default", true).unwrap();
        assert!(db.assistant_images("default").unwrap().is_empty());
        db.archive_topic("default", false).unwrap();
        db.update_file_item(file["id"].as_str().unwrap(), "trash", None)
            .unwrap();
        assert!(db.assistant_images("default").unwrap().is_empty());
    }

    #[test]
    fn duplicate_and_metadata_commit_as_one_operation_and_reopen_on_the_right_branch() {
        let dir = Fixture::new();
        let db = dir.open();
        let mut reply = send(&db, "default");
        reply.status = Status::Complete;
        db.save(&mut reply).unwrap();
        let copy = json!({"op":"duplicateTopic","id":"copy","sourceId":"default","nodeId":"answer","name":"副本"});
        assert!(patch(&db, json!({"edits":[copy],"updates":{"":{}}})).is_err());
        assert!(db.topic("copy").is_err());
        patch(
            &db,
            json!({"edits":[copy],"updates":{"topic:copy":{"modelId":"openrouter::model"}}}),
        )
        .unwrap();
        let cloned = db.topic("copy").unwrap();
        assert_eq!(cloned.title, "副本");
        assert_eq!(db.selected_topic().unwrap().as_deref(), Some("default"));
        let copied = cloned.active_leaf_id.unwrap();
        assert_ne!(copied, reply.id);
        assert!(
            patch(
                &db,
                json!({"edits":[{"op":"activeNode","id":"default","nodeId":copied}]})
            )
            .is_err()
        );
        drop(db);
        let db = dir.open();
        assert_eq!(db.path(&copied).unwrap()[0].text(), "从空位继续");
        assert_eq!(
            db.record("library", "topic:copy").unwrap().unwrap()["modelId"],
            "openrouter::model"
        );
        assert_eq!(
            db.topic("default").unwrap().active_leaf_id.as_deref(),
            Some("answer")
        );
    }

    #[test]
    fn closing_a_temporary_topic_waits_for_all_pending_answers_and_releases_only_its_owner() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let assistant = Assistant {
            id: "quick".into(),
            name: "快捷助手".into(),
            ..Default::default()
        };
        for id in ["old", "new"] {
            db.create_temporary_topic(
                &Topic {
                    id: id.into(),
                    ..Default::default()
                },
                Some(&assistant),
            )
            .unwrap();
        }
        let mut first = send(&db, "old");
        let mut second = first.clone();
        second.id = "second".into();
        second.status = Status::Approval;
        db.begin(None, std::slice::from_ref(&second)).unwrap();
        db.discard_temporary_topic("old").unwrap();
        assert!(db.topic("old").unwrap().archived);
        let owner = Fixture::new();
        let persistent = owner.open();
        assert!(
            persistent
                .persist_temporary_topic(&db, "old", &json!({}))
                .is_err()
        );
        assert!(persistent.discard_temporary_topic("default").is_err());
        first.status = Status::Stopped;
        db.save(&mut first).unwrap();
        assert!(db.contains_message("second"));
        assert!(db.topic("old").is_ok());
        second.status = Status::Stopped;
        db.save(&mut second).unwrap();
        assert!(db.topic("old").is_err());
        assert!(db.messages("old").unwrap().is_empty());
        assert!(db.topic("new").is_ok());
        assert!(db.assistant("quick").is_ok());
        db.discard_temporary_topic("old").unwrap();
        db.discard_temporary_topic("new").unwrap();
        assert!(db.assistant("quick").is_err());
    }

    #[test]
    fn temporary_turns_preserve_branches_and_attachments_only_on_explicit_save() {
        use crate::model::Attachment;
        use base64::{Engine, engine::general_purpose::STANDARD};
        let dir = Fixture::new();
        let persistent = dir.open();
        let memory = Store::open(Path::new(":memory:")).unwrap();
        let assistant = persistent.assistant("default").unwrap();
        let initial = persistent.library_index(None, None, None, false).unwrap();
        let topic = Topic {
            id: "quick".into(),
            title: "临时题".into(),
            ..Default::default()
        };
        memory
            .create_temporary_topic(&topic, Some(&assistant))
            .unwrap();
        let png = STANDARD.encode(include_bytes!("../../../../build/icons/128x128.png"));
        let file = Attachment {
            layout: None,
            name: "方格.png".into(),
            mime: "image/png".into(),
            data: png.clone(),
        };
        for turn in 1..=3 {
            let q = Message {
                id: format!("q{turn}"),
                topic_id: topic.id.clone(),
                parent_id: memory.topic(&topic.id).unwrap().active_leaf_id,
                segments: vec![Segment::Text {
                    text: format!("暂存第{turn}轮"),
                }],
                attachments: if turn == 1 {
                    vec![file.clone()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            };
            let mut a = Message {
                id: format!("a{turn}"),
                topic_id: topic.id.clone(),
                parent_id: Some(q.id.clone()),
                role: Role::Assistant,
                status: Status::Streaming,
                ..Default::default()
            };
            memory.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
            a.segments.push(Segment::Text {
                text: format!("第{turn}轮回复"),
            });
            a.status = Status::Complete;
            memory.save(&mut a).unwrap();
            assert_eq!(memory.path(&a.id).unwrap().len(), turn * 2);
            assert!(persistent.search("暂存").unwrap().is_empty());
            assert!(persistent.file_index(None).unwrap().is_empty());
            assert!(
                persistent
                    .library_index(None, None, Some(initial.revision), false)
                    .unwrap()
                    .unchanged
            );
        }
        let mut alt = memory.message("a1").unwrap();
        alt.id = "alternative".into();
        alt.segments = vec![Segment::Text {
            text: "另一分支".into(),
        }];
        memory.begin(None, &[alt]).unwrap();
        memory.select_branch("quick", "a1").unwrap();
        let all = memory.messages("quick").unwrap();
        assert_eq!(all.len(), 7);
        assert!(persistent.records("cache").unwrap().is_empty());
        assert!(persistent.records("notifications").unwrap().is_empty());
        assert!(persistent.records("preferences").unwrap().is_empty());
        let extras = json!({"modelId":"openrouter::flash","orderKey":"a1"});
        persistent
            .persist_temporary_topic(&memory, "quick", &extras)
            .unwrap();
        assert!(memory.topic("quick").is_err());
        assert!(
            persistent
                .persist_temporary_topic(&memory, "quick", &extras)
                .is_err()
        );
        drop(persistent);
        let db = dir.open();
        assert_eq!(db.selected_topic().unwrap().as_deref(), Some("quick"));
        assert_eq!(
            db.topic("quick").unwrap().active_leaf_id.as_deref(),
            Some("a3")
        );
        assert_eq!(db.path("a3").unwrap().len(), 6);
        assert_eq!(db.path("alternative").unwrap().len(), 2);
        assert_eq!(db.messages("quick").unwrap(), all);
        assert_eq!(db.file_attachment("q1", 0).unwrap(), Some(file));
        assert_eq!(db.image("q1", 0).unwrap(), png);
        assert_eq!(db.search("暂存").unwrap().len(), 3);
        assert_eq!(db.record("library", "topic:quick").unwrap(), Some(extras));
    }

    #[test]
    fn temporary_chats_retain_their_turns_in_memory_until_persistence_commits() {
        let dir = Fixture::new();
        let db = dir.open();
        let memory = Store::open(Path::new(":memory:")).unwrap();
        let topic = Topic {
            id: "temporary".into(),
            title: "临时会话".into(),
            ..Default::default()
        };
        memory.create_temporary_topic(&topic, None).unwrap();
        let mut a = send(&memory, &topic.id);
        let extra = json!({"orderKey":"a1"});
        assert!(
            db.persist_temporary_topic(&memory, &topic.id, &extra)
                .is_err()
        );
        assert!(db.topic(&topic.id).is_err());
        assert!(db.search("从空位继续").unwrap().is_empty());
        assert_eq!(memory.message("answer").unwrap(), a);
        a.status = Status::Stopped;
        memory.save(&mut a).unwrap();
        db.persist_temporary_topic(&memory, &topic.id, &extra)
            .unwrap();
        assert!(memory.topic(&topic.id).is_err());
        drop(db);
        let db = dir.open();
        assert_eq!(db.message("answer").unwrap(), a);
        assert_eq!(db.search("从空位继续").unwrap().len(), 1);
        assert_eq!(
            db.record("library", "topic:temporary").unwrap(),
            Some(extra)
        );
    }
}
