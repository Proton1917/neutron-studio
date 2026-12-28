//! Original renderer message operations, backed by the same tree and checkpoints as the engine.
use super::{DbResult, Invalid, Store, messages::insert, search::searchable_text, view::project};
use crate::model::{Attachment, Message, ModelConfig, Role, Segment, Status, Usage, UsageModel};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Request {
    One {
        id: String,
    },
    Tree {
        topic_id: String,
    },
    Page {
        topic_id: String,
        node_id: Option<String>,
        cursor: Option<String>,
        limit: usize,
        include_siblings: bool,
    },
    Path {
        topic_id: String,
        node_id: String,
    },
    Create {
        topic_id: String,
        input: Edit,
    },
    Sibling {
        id: String,
        input: Edit,
    },
    Update {
        id: String,
        input: Edit,
    },
    Reserve {
        id: String,
        activate: bool,
    },
    Delete {
        id: String,
        cascade: bool,
        group: bool,
        clear: bool,
    },
    Clear {
        topic_id: String,
    },
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Edit {
    role: Option<Role>,
    model: Option<ModelConfig>,
    status: Option<Status>,
    parent_id: Option<String>,
    use_root: bool,
    group_id: Option<String>,
    ungroup: bool,
    parts: Option<Vec<Part>>,
    translations: Option<Vec<Value>>,
    clear_error: bool,
    expected_revision: Option<u64>,
    attachments: Option<Vec<Attachment>>,
    context_boundary: bool,
    activate: Option<bool>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Part {
    Text { text: String },
    Thinking { text: String },
    Tool { call_id: String },
    Notice { text: String },
}

fn topic(db: &Connection, topic_id: &str, writable: bool) -> DbResult<Option<String>> {
    let (archived, active): (bool, Option<String>) = db
        .query_row(
            "SELECT archived,active_leaf_id FROM topic WHERE id=?1",
            [topic_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(Invalid("找不到话题"))?;
    if writable && archived {
        return Err(Invalid("请先恢复归档话题"));
    }
    Ok(active)
}

fn touch(db: &Connection, topic_id: &str, active: Option<&str>) -> DbResult<()> {
    db.execute(
        "UPDATE topic SET active_leaf_id=?2,updated_at=?3 WHERE id=?1",
        params![topic_id, active, chrono::Utc::now().timestamp_millis()],
    )?;
    Ok(())
}

fn one(db: &Connection, id: &str) -> DbResult<Value> {
    let mut stmt = db.prepare_cached("SELECT payload FROM message WHERE id=?1")?;
    let mut rows = stmt.query([id])?;
    project(rows.next()?.ok_or(Invalid("找不到消息"))?, true)
}

fn stored(db: &Connection, id: &str) -> DbResult<Message> {
    let mut stmt = db.prepare("SELECT payload FROM message WHERE id=?1")?;
    let mut rows = stmt.query([id])?;
    let row = rows.next()?.ok_or(Invalid("找不到消息"))?;
    Ok(serde_json::from_slice(
        row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?,
    )?)
}

// Read ids first. A cursor is only valid on the requested path, even after a branch switch.
fn ancestry(
    db: &Connection,
    topic_id: &str,
    node_id: &str,
    limit: Option<usize>,
) -> DbResult<Vec<String>> {
    let mut stmt = db.prepare(
        "WITH RECURSIVE chain(id,parent_id) AS (
            SELECT id,parent_id FROM message WHERE id=?1 AND topic_id=?2
            UNION ALL SELECT m.id,m.parent_id FROM chain c JOIN message m ON m.id=c.parent_id
         ) SELECT id FROM chain",
    )?;
    let ids = stmt
        .query_map([node_id, topic_id], |r| r.get(0))?
        .take(limit.unwrap_or(usize::MAX))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Err(Invalid("此消息不属于当前话题"));
    }
    Ok(ids)
}

fn newest_leaf(db: &Connection, topic_id: &str, anchor: Option<&str>) -> DbResult<Option<String>> {
    Ok(db.query_row(
        "WITH RECURSIVE nodes(id) AS (
            SELECT id FROM message WHERE topic_id=?1 AND ((?2 IS NULL AND parent_id IS NULL) OR id=?2)
            UNION ALL SELECT m.id FROM nodes n JOIN message m ON m.parent_id=n.id
        ) SELECT m.id FROM nodes n JOIN message m ON m.id=n.id
          WHERE NOT EXISTS (SELECT 1 FROM message c WHERE c.parent_id=m.id)
          ORDER BY m.payload ->> '$.createdAt' DESC,m.rowid DESC LIMIT 1",
        params![topic_id, anchor], |row| row.get(0),
    ).optional()?)
}

fn page(
    db: &Connection,
    topic_id: &str,
    node_id: Option<String>,
    cursor: Option<String>,
    limit: usize,
    include_siblings: bool,
) -> DbResult<Value> {
    if limit == 0 {
        return Err(Invalid("消息页大小必须为正数"));
    }
    let active = topic(db, topic_id, false)?;
    let Some(end) = node_id.as_ref().or(active.as_ref()) else {
        return Ok(json!({"items": [], "activeNodeId": null}));
    };
    let chain = ancestry(
        db,
        topic_id,
        end,
        cursor.is_none().then_some(limit.saturating_add(1)),
    )?;
    let start = match cursor {
        Some(id) => {
            chain
                .iter()
                .position(|key| *key == id)
                .ok_or(Invalid("消息分页位置已变更"))?
                + 1
        }
        None => 0,
    };
    let stop = start.saturating_add(limit).min(chain.len());
    let mut items = Vec::with_capacity(stop - start);
    let mut entry = db.prepare_cached("SELECT payload FROM message WHERE id=?1")?;
    let mut peers = db.prepare_cached(
        "SELECT payload FROM message WHERE parent_id IS ?1 AND topic_id=?2
        AND id<>?3 AND payload ->> '$.groupId'=?4 ORDER BY rowid",
    )?;
    for id in chain[start..stop].iter().rev() {
        let mut row = entry.query([id])?;
        let msg = project(row.next()?.ok_or(Invalid("找不到消息"))?, true)?;
        let mut group = Vec::new();
        if include_siblings && let Some(group_id) = msg["groupId"].as_str() {
            let mut rows =
                peers.query(params![msg["parentId"].as_str(), topic_id, id, group_id])?;
            while let Some(row) = rows.next()? {
                group.push(project(row, true)?);
            }
        }
        // Move projected rows directly into the response. json! would serialize each nested value again.
        let mut item = serde_json::Map::with_capacity(2);
        item.insert("message".into(), msg);
        item.insert("siblingsGroup".into(), Value::Array(group));
        items.push(Value::Object(item));
    }
    let mut result = json!({"items":[],"activeNodeId":active});
    result["items"] = Value::Array(items);
    if stop < chain.len() {
        result["nextCursor"] = json!(chain[stop - 1]);
    }
    Ok(result)
}

fn tree(db: &Connection, topic_id: &str) -> DbResult<Value> {
    let active = topic(db, topic_id, false)?;
    let mut stmt = db.prepare("SELECT payload FROM message WHERE topic_id=?1 ORDER BY rowid")?;
    let mut rows = stmt.query([topic_id])?;
    let mut nodes = Vec::new();
    while let Some(row) = rows.next()? {
        nodes.push(super::view::branch_node(
            row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?,
        )?);
    }
    Ok(json!({"activeNodeId":active, "nodes":nodes}))
}

fn save_edit(db: &Connection, message: &mut Message) -> DbResult<()> {
    message.revision += 1;
    db.execute(
        "UPDATE message SET payload=?1,searchable_text=?2 WHERE id=?3",
        params![
            serde_json::to_string(&message)?,
            searchable_text(message),
            message.id
        ],
    )?;
    Ok(())
}

fn edit(
    db: &Connection,
    topic_id: &str,
    mut item: Message,
    input: Edit,
    new: bool,
) -> DbResult<Value> {
    let active = topic(db, topic_id, true)?;
    if input
        .expected_revision
        .is_some_and(|revision| revision != item.revision)
    {
        return Err(Invalid("消息已变更，请重新编辑"));
    }
    if item.status.is_active() || input.status.is_some_and(|s| s.is_active()) {
        return Err(Invalid("生成期间无法编辑消息"));
    }
    if input.use_root {
        item.parent_id = None;
    }
    if let Some(parent) = input.parent_id {
        let valid: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM message p WHERE p.id=?1 AND p.topic_id=?2
             AND p.payload ->> '$.awaitingInput' IS NOT 1)",
            params![parent, topic_id],
            |r| r.get(0),
        )?;
        if !valid || (!new && ancestry(db, topic_id, &parent, None)?.contains(&item.id)) {
            return Err(Invalid("无法将这条消息移到指定位置"));
        }
        item.parent_id = Some(parent);
    }
    if input.ungroup {
        item.group_id = None;
    }
    if let Some(group_id) = input.group_id {
        item.group_id = Some(group_id);
    }
    if let Some(translations) = input.translations {
        if translations.iter().any(|p| p["type"] != "data-translation") {
            return Err(Invalid("翻译内容格式不正确"));
        }
        item.translations = translations;
    }
    if input.clear_error {
        item.error = None;
        item.status = Status::Complete;
    }
    if let Some(parts) = input.parts {
        let mut segments = Vec::new();
        for part in parts {
            segments.push(match part {
                Part::Text { text } => Segment::Text { text },
                Part::Thinking { text } => Segment::Thinking { text },
                Part::Notice { text } => Segment::Notice { text },
                // Never accept approval state or tool results from the renderer.
                Part::Tool { call_id } => item
                    .segments
                    .iter()
                    .find(|s| matches!(s, Segment::Tool {call, ..} if call.id == call_id))
                    .ok_or(Invalid("工具记录不存在或已变更"))?
                    .clone(),
            });
        }
        if let Some(attachments) = input.attachments {
            item.attachments = attachments;
        }
        if !input.context_boundary && segments.is_empty() && item.attachments.is_empty() {
            return Err(Invalid("消息内容不能为空"));
        }
        item.context_boundary = input.context_boundary;
        item.awaiting_input = false;
        if item.segments != segments {
            item.segments = segments;
            item.rounds.clear();
            item.pro = None;
            item.error = None;
            item.finish_reason = None;
            item.status = Status::Complete;
        }
    }
    if let Some(status) = input.status {
        item.status = status;
    }
    if new {
        insert(db, &item)?;
    } else {
        save_edit(db, &mut item)?;
    }
    touch(
        db,
        topic_id,
        if input.activate.unwrap_or(new) {
            Some(&item.id)
        } else {
            active.as_deref()
        },
    )?;
    one(db, &item.id)
}

fn grouped_source(db: &Connection, id: &str) -> DbResult<Message> {
    let mut source = stored(db, id)?;
    if source.status.is_active() || source.awaiting_input || source.context_boundary {
        return Err(Invalid("这条消息暂不能作为编辑分支"));
    }
    if source.group_id.is_none() {
        source.group_id = Some(Uuid::new_v4().to_string());
        save_edit(db, &mut source)?;
    }
    Ok(source)
}

fn sibling(db: &Connection, id: &str, input: Edit) -> DbResult<Value> {
    let source = grouped_source(db, id)?;
    let item = Message {
        id: Uuid::new_v4().to_string(),
        topic_id: source.topic_id.clone(),
        parent_id: source.parent_id,
        role: source.role,
        group_id: source.group_id,
        model: source.model,
        attachments: source.attachments,
        created_at: chrono::Utc::now().timestamp_millis(),
        ..Default::default()
    };
    edit(db, &source.topic_id, item, input, true)
}

fn remove(db: &Connection, id: &str, cascade: bool, group: bool, clear: bool) -> DbResult<Value> {
    let selected = stored(db, id)?;
    let topic_id = &selected.topic_id;
    let active = topic(db, topic_id, true)?;
    let parent = selected.parent_id.as_deref();
    let mut ids = vec![id.to_string()];
    let mut next = parent.map(String::from);
    if group && selected.role != Role::Assistant {
        return Err(Invalid("请选择助手回答组"));
    }
    if selected.role == Role::Assistant
        && let Some(group_id) = &selected.group_id
    {
        let mut peers = db.prepare(
            "SELECT id FROM message WHERE topic_id=?1 AND parent_id IS ?2
            AND payload ->> '$.groupId'=?3 AND role='assistant' ORDER BY rowid",
        )?;
        let siblings = peers
            .query_map(params![topic_id, parent, group_id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        if group {
            ids = siblings;
        } else if !cascade
            && siblings.len() > 1
            && let Some(leaf) = active.as_deref()
            && ancestry(db, topic_id, leaf, None)?
                .iter()
                .any(|key| key == id)
        {
            let index = siblings
                .iter()
                .position(|key| key == id)
                .ok_or(Invalid("回答组已变更"))?;
            next = siblings
                .get(index + 1)
                .or_else(|| siblings.get(index - 1))
                .cloned();
        }
    }
    let mut moved = Vec::<String>::new();
    if cascade {
        let mut subtree = db.prepare(
            "WITH RECURSIVE nodes(id) AS (
            SELECT ?1 UNION ALL SELECT m.id FROM nodes n JOIN message m ON m.parent_id=n.id
        ) SELECT id FROM nodes",
        )?;
        ids = subtree
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    } else {
        for deleted in &ids {
            let mut children =
                db.prepare("SELECT id,status FROM message WHERE parent_id=?1 ORDER BY rowid")?;
            let mut rows = children.query([deleted])?;
            while let Some(row) = rows.next()? {
                if matches!(
                    row.get::<_, String>(1)?.as_str(),
                    "streaming" | "approval" | "running"
                ) {
                    return Err(Invalid("请先停止正在生成的回答"));
                }
                moved.push(row.get(0)?);
            }
            db.execute("UPDATE message SET payload=json_set(payload,'$.parentId',?1,'$.revision',revision+1)
                WHERE parent_id=?2", params![next, deleted])?;
        }
    }
    let mut delete = db.prepare("DELETE FROM message WHERE id=?1")?;
    for key in &ids {
        delete.execute([key])?;
    }
    let mut result = json!({"topicId":topic_id, "deletedIds":ids, "reparentedIds":moved});
    let leaf = if active.as_ref().is_some_and(|v| ids.contains(v)) {
        let leaf = if clear {
            None
        } else {
            newest_leaf(db, topic_id, next.as_deref())?
        };
        result["newActiveNodeId"] = json!(leaf);
        leaf
    } else {
        active
    };
    touch(db, topic_id, leaf.as_deref())?;
    Ok(result)
}

impl Store {
    pub(crate) fn begin_fork(
        &self,
        source_id: &str,
        question: &mut Message,
        answers: &[Message],
    ) -> Result<(), String> {
        self.write(|db| {
            let source = grouped_source(db, source_id)?;
            if source.role != Role::User
                || source.topic_id != question.topic_id
                || source.parent_id != question.parent_id
            {
                return Err(Invalid("原问题或分支已变更，请重新编辑"));
            }
            question.group_id = source.group_id;
            question.model = source.model;
            let selected = answers
                .len()
                .checked_sub(1)
                .ok_or(Invalid("请选择回答模型"))?;
            Self::insert_turn(db, Some(question), answers, selected, None)
        })
    }

    /// Match 2.3.5 regeneration grouping. Set it on the jobs too, so later checkpoints retain it.
    pub(crate) fn begin_chat(
        &self,
        question: Option<&Message>,
        answers: &mut [Message],
        initial_title: Option<&str>,
    ) -> Result<(), String> {
        self.write(|db| {
            let selected = answers.len().checked_sub(1).ok_or(Invalid("请选择回答模型"))?;
            if question.is_none() {
                let first = &answers[0];
                let parent = first.parent_id.as_deref().ok_or(Invalid("回答缺少原问题"))?;
                let existing: Option<String> = if answers.len() == 1 {
                    db.query_row(
                        "SELECT payload ->> '$.groupId' FROM message WHERE parent_id=?1 AND topic_id=?2
                           AND role='assistant' AND payload ->> '$.groupId' IS NOT NULL ORDER BY rowid LIMIT 1",
                        [parent,&first.topic_id],|row|row.get(0),
                    ).optional()?
                } else { None };
                let group = existing.or_else(|| first.group_id.clone()).unwrap_or_else(|| Uuid::new_v4().to_string());
                db.execute(
                    "UPDATE message SET payload=json_set(payload,'$.groupId',?1,'$.revision',revision+1)
                     WHERE parent_id=?2 AND topic_id=?3 AND role='assistant' AND payload ->> '$.groupId' IS NULL",
                    params![group,parent,first.topic_id],
                )?;
                for answer in answers.iter_mut() { answer.group_id = Some(group.clone()); }
            }
            Self::insert_turn(db,question,answers,selected,initial_title)
        })
    }

    pub fn message_data(&self, request: Value) -> Result<Value, String> {
        let request: Request = serde_json::from_value(request).map_err(|e| e.to_string())?;
        match request {
            Request::One { id } => self.read(|db| one(db, &id)),
            Request::Reserve { id, activate } => {
                let message = self.message(&id)?;
                let slot = self.reserve_input(&message.topic_id, &id, activate)?;
                self.read(|db| one(db, &slot))
            }
            Request::Create { topic_id, input } => self.write(|db| {
                let mut item = Message {
                    id: Uuid::new_v4().to_string(),
                    topic_id: topic_id.clone(),
                    role: input.role.unwrap_or_default(),
                    model: input.model.clone(),
                    created_at: chrono::Utc::now().timestamp_millis(),
                    ..Default::default()
                };
                if !input.use_root && input.parent_id.is_none() {
                    item.parent_id = topic(db, &topic_id, true)?;
                }
                edit(db, &topic_id, item, input, true)
            }),
            Request::Sibling { id, input } => self.write(|db| sibling(db, &id, input)),
            Request::Update { id, input } => self.write(|db| {
                let item = stored(db, &id)?;
                edit(db, &item.topic_id.clone(), item, input, false)
            }),
            Request::Delete {
                id,
                cascade,
                group,
                clear,
            } => self.write(|db| remove(db, &id, cascade, group, clear)),
            Request::Clear { topic_id } => self.write(|db| {
                topic(db, &topic_id, true)?;
                let mut delete =
                    db.prepare("DELETE FROM message WHERE topic_id=?1 RETURNING id")?;
                let ids = delete
                    .query_map([&topic_id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                touch(db, &topic_id, None)?;
                Ok(json!({"topicId":topic_id, "deletedIds": ids}))
            }),
            read => self.read(|db| {
                let tx = db.unchecked_transaction()?;
                let out = match read {
                    Request::Tree { topic_id } => tree(&tx, &topic_id)?,
                    Request::Page {
                        topic_id,
                        node_id,
                        cursor,
                        limit,
                        include_siblings,
                    } => page(&tx, &topic_id, node_id, cursor, limit, include_siblings)?,
                    Request::Path { topic_id, node_id } => {
                        let leaf = newest_leaf(&tx, &topic_id, Some(&node_id))?
                            .ok_or(Invalid("找不到指定话题中的消息"))?;
                        Value::Array(
                            ancestry(&tx, &topic_id, &leaf, None)?
                                .iter()
                                .rev()
                                .map(|id| one(&tx, id))
                                .collect::<DbResult<_>>()?,
                        )
                    }
                    _ => unreachable!(),
                };
                tx.commit()?;
                Ok(out)
            }),
        }
    }

    pub fn usage_records(
        &self,
        from: Option<i64>,
        to: Option<i64>,
        message_id: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Meter {
            created_at: i64,
            usage: Usage,
            round_usage: Vec<Usage>,
            usage_pricing: Option<Value>,
            #[serde(default)]
            summary_models: std::collections::BTreeMap<usize, UsageModel>,
            timings: Option<crate::model::MessageTimings>,
            model: Option<ModelConfig>,
        }
        self.read(|db| {
            let mut stmt = db.prepare("SELECT m.id,m.payload,a.id,a.name,m.rowid FROM message m
                JOIN topic t ON m.topic_id=t.id JOIN assistant a ON t.assistant_id=a.id
                WHERE m.role='assistant' AND (?1 IS NULL OR m.id=?1)
                AND (m.payload ->> '$.createdAt' BETWEEN ?2 AND ?3
                OR EXISTS (SELECT 1 FROM json_each(m.payload,'$.timings.rounds') r
                    WHERE r.value ->> '$.completedAt' BETWEEN ?2 AND ?3))")?;
            let mut rows = stmt.query(params![message_id,from.unwrap_or(0),to.unwrap_or(i64::MAX)])?;
            let mut records = Vec::new();
            while let Some(row) = rows.next()? {
                let m: Meter = serde_json::from_slice(row.get_ref(1)?.as_bytes().map_err(rusqlite::Error::from)?)?;
                if m.round_usage.is_empty() && m.usage == Usage::default() { continue; }
                let model = m.model.unwrap_or_default();
                let mut entry = json!({
                    "id": row.get::<_,String>(0)?, "createdAt":m.created_at, "row":row.get::<_,i64>(4)?,
                    "sourceId":row.get::<_,String>(2)?, "sourceName":row.get::<_,String>(3)?,
                    "usage":m.usage,"roundUsage":m.round_usage,
                    "configId":model.id,"modelId":model.model,"name":model.name,"protocol":model.protocol
                });
                if let Some(pricing) = m.usage_pricing {
                    entry["usagePricing"] = pricing;
                }
                if !m.summary_models.is_empty() {
                    entry["summaryModels"] = json!(m.summary_models);
                }
                if let Some(timings) = m.timings {
                    entry["roundTimings"] = json!(timings.rounds);
                }
                records.push(entry);
            }
            Ok(records)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn create(db: &Store, role: &str, text: &str) -> String {
        db.message_data(json!({"kind":"create","topicId":"default","input":{
            "role":role, "parts":[{"kind":"text","text":text}]
        }}))
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .into()
    }

    #[test]
    fn edit_keeps_original_and_pages_do_not_cross_branches() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("data-api-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.sqlite");
        let db = Store::open(&path).unwrap();
        let original = create(&db, "user", "矩形覆盖");
        let answer = create(&db, "assistant", "7 个");
        let edited = db
            .message_data(json!({"kind":"sibling","id":original,"input":{
                "parts":[{"kind":"text","text":"改题"}]
            }}))
            .unwrap();
        assert!(edited["groupId"].is_string());
        let next = create(&db, "assistant", "新解");
        drop(db);
        let db = Store::open(&path).unwrap();
        let page = |cursor: Option<String>| {
            db.message_data(json!({"kind":"page","topicId":"default",
            "limit":1,"cursor":cursor,"includeSiblings":true}))
        };
        let newest = page(None).unwrap();
        assert_eq!(newest["items"][0]["message"]["id"], next);
        assert_eq!(newest["nextCursor"], next);
        let prior = page(Some(next.clone())).unwrap();
        assert_eq!(prior["items"][0]["message"]["id"], edited["id"]);
        assert_eq!(prior["items"][0]["siblingsGroup"][0]["id"], original);
        assert!(prior.get("nextCursor").is_none());
        assert!(page(Some(answer.clone())).is_err());
        let found = db
            .message_data(json!({"kind":"path","topicId":"default","nodeId":original}))
            .unwrap();
        assert_eq!(found[1]["id"], answer);
        assert_eq!(db.topic("default").unwrap().active_leaf_id, Some(next));
        assert_eq!(db.search("改题").unwrap().len(), 1);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn splicing_an_active_reply_moves_children_and_preserves_recorded_tool_usage() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let q = create(&db, "user", "题");
        let reply = |id: &str| Message {
            id: id.into(),
            topic_id: "default".into(),
            parent_id: Some(q.clone()),
            role: Role::Assistant,
            group_id: Some("peers".into()),
            usage: Usage {
                input: 7,
                output: 5,
                ..Default::default()
            },
            rounds: vec![crate::model::Turn {
                text: "private".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        db.begin(None, &[reply("a"), reply("b")]).unwrap();
        let child = create(&db, "user", "追问");
        let remove = |id: &str, group: bool| {
            db.message_data(
                json!({"kind":"delete","id":id,"group":group,"clear":false,"cascade":false}),
            )
        };
        let result = remove("a", false).unwrap();
        assert_eq!(result["reparentedIds"], json!([child]));
        assert_eq!(db.message(&child).unwrap().parent_id.as_deref(), Some("b"));
        let usage = db.usage_records(None, None, Some("b")).unwrap();
        assert_eq!(usage[0]["usage"]["input"], 7);
        assert!(!usage[0].to_string().contains("private"));
        remove("b", true).unwrap();
        assert_eq!(db.message(&child).unwrap().parent_id, Some(q));
        assert_eq!(db.topic("default").unwrap().active_leaf_id, Some(child));
    }

    #[test]
    fn regenerate_keeps_one_switchable_group_across_checkpoints_and_rolls_back_failed_forks() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let q = create(&db, "user", "原问题");
        let mut answer = Message {
            id: "first".into(),
            topic_id: "default".into(),
            parent_id: Some(q),
            role: Role::Assistant,
            ..Default::default()
        };
        db.begin(None, std::slice::from_ref(&answer)).unwrap();
        assert!(
            db.begin_chat(None, std::slice::from_mut(&mut answer), None)
                .is_err()
        );
        assert!(db.message("first").unwrap().group_id.is_none());
        let mut original_group = None;
        for id in ["second", "third"] {
            answer.id = id.into();
            answer.revision = 0;
            answer.group_id = None;
            db.begin_chat(None, std::slice::from_mut(&mut answer), None)
                .unwrap();
            db.save(&mut answer).unwrap();
            let group = db.message("first").unwrap().group_id.unwrap();
            assert_eq!(answer.group_id.as_deref(), Some(group.as_str()));
            assert_eq!(original_group.get_or_insert(group.clone()), &group);
        }
        let page = db
            .message_data(
                json!({"kind":"page","topicId":"default","limit":1,"includeSiblings":true}),
            )
            .unwrap();
        let item = &page["items"][0];
        assert_eq!(item["message"]["id"], "third");
        assert_eq!(item["siblingsGroup"][0]["id"], "first");
        assert_eq!(item["siblingsGroup"][1]["id"], "second");
        let mut pair = [answer.clone(), answer];
        for (i, item) in pair.iter_mut().enumerate() {
            item.id = format!("parallel-{i}");
            item.group_id = Some("fresh".into());
        }
        db.begin_chat(None, &mut pair, None).unwrap();
        assert_eq!(
            db.topic("default").unwrap().active_leaf_id.as_deref(),
            Some("parallel-1")
        );
        assert_eq!(db.message("first").unwrap().group_id, original_group);
        assert_eq!(
            db.message("parallel-0").unwrap().group_id.as_deref(),
            Some("fresh")
        );
    }

    #[test]
    fn later_peer_can_inherit_older_followups_without_reordering_history() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let q = create(&db, "user", "第一题");
        let reply = |id: &str| Message {
            id: id.into(),
            topic_id: "default".into(),
            parent_id: Some(q.clone()),
            role: Role::Assistant,
            group_id: Some("peers".into()),
            ..Default::default()
        };
        db.begin(None, &[reply("a")]).unwrap();
        let followup = create(&db, "user", "追问");
        let end = create(&db, "assistant", "回答追问");
        db.begin(None, &[reply("b")]).unwrap();
        db.select_branch("default", &end).unwrap();
        db.message_data(
            json!({"kind":"delete","id":"a","group":false,"clear":false,"cascade":false}),
        )
        .unwrap();
        assert_eq!(
            db.path(&end)
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            [q, "b".into(), followup, end]
        );
    }

    #[test]
    fn translation_only_writes_keep_the_checkpoint_and_tool_results() {
        use crate::model::{ToolCall, ToolStatus, Turn};
        let db = Store::open(Path::new(":memory:")).unwrap();
        let q = create(&db, "user", "计算");
        let answer = Message {
            id: "a".into(),
            topic_id: "default".into(),
            parent_id: Some(q),
            role: Role::Assistant,
            rounds: vec![Turn {
                text: "saved".into(),
                ..Default::default()
            }],
            segments: vec![
                Segment::Tool {
                    call: ToolCall {
                        id: "call".into(),
                        name: "python_execute".into(),
                        ..Default::default()
                    },
                    status: ToolStatus::Success,
                    approved: Some(true),
                    result: Some("120".into()),
                    image: None,
                    progress: None,
                },
                Segment::Text {
                    text: "120 permutations".into(),
                },
            ],
            status: Status::Stopped,
            ..Default::default()
        };
        db.begin(None, std::slice::from_ref(&answer)).unwrap();
        let change = json!({"kind":"update","id":"a","input":{"expectedRevision":0,
            "translations":[{"type":"data-translation","data":{"content":"120 个排列","targetLanguage":"zh-CN"}}]}});
        let output = db.message_data(change.clone()).unwrap();
        assert_eq!(output["translations"][0]["data"]["content"], "120 个排列");
        assert_eq!(output["status"], "stopped");
        assert!(output.get("rounds").is_none());
        let saved = db.message("a").unwrap();
        assert_eq!(saved.rounds, answer.rounds);
        assert_eq!(saved.segments, answer.segments);
        assert!(db.message_data(change).is_err());
    }

    #[test]
    fn boundary_resets_history_and_failed_clear_is_atomic() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        create(&db, "user", "不再发送");
        create(&db, "assistant", "之前的回答");
        db.message_data(json!({"kind":"create","topicId":"default","input":{
            "role":"user","parts":[],"contextBoundary":true
        }}))
        .unwrap();
        let q = create(&db, "user", "新上下文");
        let history = db.history(&q, &ModelConfig::default()).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].text, "新上下文");
        let mut answer = Message {
            id: "running".into(),
            topic_id: "default".into(),
            parent_id: Some(q),
            role: Role::Assistant,
            status: Status::Streaming,
            ..Default::default()
        };
        db.begin(None, std::slice::from_ref(&answer)).unwrap();
        let clear = || db.message_data(json!({"kind":"clear","topicId":"default"}));
        assert!(clear().is_err());
        assert_eq!(db.messages("default").unwrap().len(), 5);
        answer.status = Status::Complete;
        db.save(&mut answer).unwrap();
        assert_eq!(clear().unwrap()["deletedIds"].as_array().unwrap().len(), 5);
        assert!(db.topic("default").unwrap().active_leaf_id.is_none());
    }
}
