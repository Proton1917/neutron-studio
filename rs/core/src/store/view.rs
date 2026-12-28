use super::{DbResult, Invalid, Store, library::branch_leaf, messages::PATH_SQL};
use crate::{
    model::{Message, Role, Status},
    recovery,
};
use rusqlite::Connection;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{borrow::Cow, collections::HashMap, fmt};

#[derive(Deserialize, Serialize)]
struct FilePreview {
    name: String,
    mime: String,
    #[serde(skip_deserializing)]
    data: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Routes {
    #[serde(skip_serializing_if = "Option::is_none")]
    routes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary_usage: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    synthesis_usage: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_tokens: Option<Value>,
}

// Read display fields in one pass. Ignored values are scanned without allocating their contents.
struct Preview {
    selected: bool,
}

impl<'de> Visitor<'de> for Preview {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("消息对象")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(key) = input.next_key::<&str>()? {
            let value = match key {
                "id" | "topicId" | "parentId" | "role" | "createdAt" | "revision" | "attemptId"
                | "sequence" | "groupId" | "model" | "status" | "usage" | "remainingRounds"
                | "contextBoundary" | "awaitingInput" => input.next_value()?,
                "segments" | "roundUsage" | "usagePricing" | "summaryModels" | "finishReason"
                | "error" | "translations" | "timings"
                    if self.selected =>
                {
                    input.next_value()?
                }
                "attachments" if self.selected => {
                    serde_json::to_value(input.next_value::<Vec<FilePreview>>()?)
                        .map_err(A::Error::custom)?
                }
                "pro" if self.selected => {
                    serde_json::to_value(input.next_value::<Option<Routes>>()?)
                        .map_err(A::Error::custom)?
                }
                _ => {
                    input.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            fields.insert(key.to_owned(), value);
        }
        if !self.selected {
            for key in ["attachments", "segments", "roundUsage"] {
                fields.insert(key.into(), Value::Array(Vec::new()));
            }
            for key in ["pro", "error", "finishReason"] {
                fields.insert(key.into(), Value::Null);
            }
        }
        Ok(Value::Object(fields))
    }
}

pub(super) fn project(row: &rusqlite::Row<'_>, selected: bool) -> DbResult<Value> {
    let payload = row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?;
    let mut view =
        serde_json::Deserializer::from_slice(payload).deserialize_map(Preview { selected })?;
    // Only unfinished tool answers need private call history to determine whether they can resume.
    if selected
        && matches!(
            view["status"].as_str(),
            Some("stopped" | "interrupted" | "error" | "length")
        )
        && view["segments"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p["kind"] == "tool"))
        && recovery::check_tool_resume(&serde_json::from_slice::<Message>(payload)?).is_err()
    {
        view["toolResumeBlocked"] = Value::Bool(true);
    }
    Ok(view)
}

fn topic_view(db: &Connection, topic_id: &str) -> DbResult<Vec<Value>> {
    let mut statement = db.prepare(
        "WITH RECURSIVE branch(seq,parent_id) AS (
             SELECT m.rowid,m.parent_id FROM topic t JOIN message m ON m.id=t.active_leaf_id WHERE t.id=?1
             UNION ALL
             SELECT m.rowid,m.parent_id FROM message m JOIN branch b ON m.id=b.parent_id
         )
         SELECT m.payload,m.rowid,m.rowid IS b.seq FROM message m
         LEFT JOIN branch b ON m.parent_id IS b.parent_id
         WHERE m.topic_id=?1 AND (b.seq IS NOT NULL OR m.status IN ('streaming','approval','running'))
         ORDER BY m.rowid",
    )?;
    let mut rows = statement.query([topic_id])?;
    let mut result = Vec::new();
    let mut groups = HashMap::new();
    let mut others = Vec::new();
    while let Some(row) = rows.next()? {
        let selected: bool = row.get(2)?;
        let view = project(row, selected)?;
        if let (Some(parent), Some(group)) = (view["parentId"].as_str(), view["groupId"].as_str()) {
            if selected {
                groups.insert(parent.to_owned(), group.to_owned());
            } else {
                others.push((result.len(), row.get::<_, i64>(1)?));
            }
        }
        result.push(view);
    }
    // A parallel answer may have been inserted before its selected peer.
    if !groups.is_empty() && !others.is_empty() {
        let mut detail = db.prepare("SELECT payload FROM message WHERE rowid=?1")?;
        for (index, seq) in others {
            let peer = &result[index];
            let group = peer["parentId"].as_str().and_then(|id| groups.get(id));
            if group.map(String::as_str) == peer["groupId"].as_str() {
                let mut row = detail.query([seq])?;
                result[index] = project(row.next()?.ok_or(Invalid("找不到消息"))?, true)?;
            }
        }
    }
    Ok(result)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub context_boundary: bool,
    pub role: Role,
    pub status: Status,
    pub created_at: i64,
    pub model: Option<String>,
    pub preview: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_input: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutlineRow<'a> {
    id: String,
    parent_id: Option<String>,
    group_id: Option<String>,
    #[serde(default)]
    context_boundary: bool,
    role: Role,
    status: Status,
    created_at: i64,
    model: Option<ModelId>,
    #[serde(borrow)]
    segments: Vec<Part<'a>>,
    error: Option<String>,
    #[serde(default)]
    awaiting_input: bool,
}

#[derive(Deserialize)]
struct ModelId {
    model: String,
}

#[derive(Deserialize)]
struct Part<'a> {
    kind: &'a str,
    #[serde(default, borrow)]
    text: Cow<'a, str>,
}

pub(super) fn branch_node(payload: &[u8]) -> DbResult<BranchNode> {
    let row: OutlineRow = serde_json::from_slice(payload)?;
    let text = row
        .segments
        .iter()
        .filter(|part| matches!(part.kind, "text" | "notice"))
        .map(|part| part.text.trim())
        .find(|part| !part.is_empty())
        .or_else(|| row.error.as_deref().map(str::trim))
        .unwrap_or_default();
    // Match the 50 UTF-16 unit limit of the tree, keeping split surrogate pairs intact.
    let mut preview = String::new();
    let mut units = 0;
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > 50 {
            preview.push_str("...");
            break;
        }
        preview.push(ch);
    }
    Ok(BranchNode {
        id: row.id,
        parent_id: row.parent_id,
        group_id: row.group_id,
        context_boundary: row.context_boundary,
        role: row.role,
        status: row.status,
        created_at: row.created_at,
        model: row.model.map(|m| m.model),
        preview,
        awaiting_input: row.awaiting_input,
    })
}

impl Store {
    /// All nodes in insertion order. Fetch only while the branch navigator is open.
    pub fn branch_outline(&self, topic_id: &str) -> Result<Vec<BranchNode>, String> {
        self.read(|db| {
            let mut statement =
                db.prepare("SELECT payload FROM message WHERE topic_id=?1 ORDER BY rowid")?;
            let mut rows = statement.query([topic_id])?;
            let mut nodes = Vec::new();
            while let Some(row) = rows.next()? {
                nodes.push(branch_node(
                    row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?,
                )?);
            }
            Ok(nodes)
        })
    }

    /// Preview a node or the exact path that selecting it would open, without moving the selection.
    pub fn search_preview(
        &self,
        topic_id: &str,
        message_id: &str,
        single: bool,
    ) -> Result<Vec<Value>, String> {
        self.read(|db| {
            if single {
                let mut statement =
                    db.prepare("SELECT payload FROM message WHERE id=?1 AND topic_id=?2")?;
                let mut rows = statement.query([message_id, topic_id])?;
                return Ok(vec![project(
                    rows.next()?.ok_or(Invalid("找不到消息"))?,
                    true,
                )?]);
            }
            let tx = db.unchecked_transaction()?;
            let leaf = branch_leaf(&tx, topic_id, message_id)?;
            let mut result = Vec::new();
            {
                let mut statement = tx.prepare(PATH_SQL)?;
                let mut rows = statement.query([leaf])?;
                while let Some(row) = rows.next()? {
                    result.push(project(row, true)?);
                }
            }
            tx.commit()?;
            Ok(result)
        })
    }

    pub fn reservation_view(
        &self,
        question_id: &str,
        answer_ids: &[String],
    ) -> Result<Vec<Value>, String> {
        self.read(|db| {
            let snapshot = db.unchecked_transaction()?;
            let mut result = Vec::with_capacity(answer_ids.len() + 1);
            {
                let mut stmt =
                    snapshot.prepare_cached("SELECT payload FROM message WHERE id=?1")?;
                for id in std::iter::once(question_id).chain(answer_ids.iter().map(String::as_str))
                {
                    let mut rows = stmt.query([id])?;
                    let row = rows.next()?.ok_or(Invalid("找不到刚保存的消息"))?;
                    result.push(project(row, true)?);
                }
            }
            snapshot.commit()?;
            Ok(result)
        })
    }

    /// The original renderer fetches historical rows by page. Only live jobs need reattachment.
    pub fn live_answers(&self, topic_id: &str) -> Result<Vec<Value>, String> {
        self.read(|db|{
            let mut query=db.prepare_cached(
                "SELECT payload FROM message WHERE topic_id=?1 AND status IN ('streaming','approval','running') ORDER BY rowid"
            )?;
            let mut rows=query.query([topic_id])?;
            let mut active=Vec::new();
            while let Some(row)=rows.next()? {
                active.push(project(row,true)?);
            }
            Ok(active)
        })
    }

    /// Expose the selected branch, its navigation siblings and other active jobs.
    pub fn view(&self, topic_id: &str) -> Result<Vec<Value>, String> {
        self.read(|db| {
            let tx = db.unchecked_transaction()?;
            let view = topic_view(&tx, topic_id)?;
            tx.commit()?;
            Ok(view)
        })
    }

    pub fn image(&self, message_id: &str, index: usize) -> Result<String, String> {
        // SQLite parses JSON array indexes as u32 and wraps larger values.
        let index = u32::try_from(index).map_err(|_| "图片附件序号超出范围")?;
        self.read(|db| {
            let mut statement = db.prepare(
                "SELECT payload ->> (?2 || '.data') FROM message
                 WHERE id=?1 AND lower(payload ->> (?2 || '.mime'))
                    IN ('image/png','image/jpeg','image/gif','image/webp')",
            )?;
            let path = format!("$.attachments[{index}]");
            let mut rows = statement.query([message_id, &path])?;
            Ok(rows.next()?.ok_or(Invalid("找不到图片附件"))?.get(0)?)
        })
    }
}
