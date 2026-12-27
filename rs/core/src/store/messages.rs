use super::{DbResult, Invalid, Store, StoreError, library::select, search::searchable_text};
use crate::{
    model::{Attachment, Message, ModelConfig, Role, Segment, Status, ToolStatus, Turn},
    recovery,
};
use rusqlite::{Connection, Params, params};
use serde::{Deserialize, de::IgnoredAny};

// Persisted steer questions can precede their future assistant parent. Sort IDs only.
pub(super) const PATH_SQL: &str = "WITH RECURSIVE chain(seq,parent_id,n) AS (
    SELECT rowid,parent_id,1 FROM message WHERE id=?1
    UNION ALL
    SELECT m.rowid,m.parent_id,c.n+1 FROM chain c JOIN message m ON m.id=c.parent_id
 ) SELECT m.payload FROM (SELECT seq FROM chain ORDER BY n DESC LIMIT -1) c CROSS JOIN message m ON m.rowid=c.seq";

fn rows(db: &Connection, sql: &str, args: impl Params) -> DbResult<Vec<Message>> {
    let mut query = db.prepare(sql)?;
    let mut rows = query.query(args)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(serde_json::from_str(
            row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?,
        )?);
    }
    Ok(result)
}

pub(super) fn insert(db: &Connection, message: &Message) -> DbResult<()> {
    db.execute(
        "INSERT INTO message(payload,searchable_text) VALUES (?1,?2)",
        params![serde_json::to_string(message)?, searchable_text(message)],
    )?;
    Ok(())
}

// Avoid materializing the coordinator's private routes and tool output images for previous answers.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct HistoryRow {
    role: Role,
    awaiting_input: bool,
    context_boundary: bool,
    status: Status,
    model: Option<ModelConfig>,
    segments: Vec<HistoryPart>,
    attachments: Vec<Attachment>,
    rounds: Vec<Turn>,
    pro: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct HistoryPart {
    kind: String,
    text: Option<String>,
}

impl From<HistoryRow> for Message {
    fn from(row: HistoryRow) -> Self {
        Self {
            role: row.role,
            status: row.status,
            model: row.model,
            segments: row
                .segments
                .into_iter()
                .filter(|s| s.kind == "text")
                .filter_map(|s| s.text.map(|text| Segment::Text { text }))
                .collect(),
            attachments: row.attachments,
            rounds: row.rounds,
            pro: row.pro.map(|_| serde_json::Value::Null),
            ..Default::default()
        }
    }
}

pub(super) fn checkpoint(db: &Connection, message: &mut Message) -> DbResult<()> {
    let previous = i64::try_from(message.revision).map_err(|_| Invalid("消息版本超出范围"))?;
    // A live single reply can acquire a group while the provider still owns its old snapshot.
    if message.group_id.is_none() {
        message.group_id = db
            .prepare_cached(
                "SELECT (SELECT payload ->> '$.groupId' FROM message WHERE id=?1 AND revision=?2)",
            )?
            .query_row(params![message.id, previous], |row| row.get(0))?;
    }
    message.revision += 1;
    let changed = db.execute(
        "UPDATE message SET payload=?1,searchable_text=?2
         WHERE id=?3 AND revision=?4 AND topic_id=?5 AND parent_id IS ?6
         AND role='assistant' AND role=(?1 ->> '$.role')
         AND (NOT ?7 OR status IN ('streaming','approval','running')
              OR EXISTS (SELECT 1 FROM topic WHERE id=?5 AND archived=0))",
        params![
            serde_json::to_string(message)?,
            searchable_text(message),
            message.id,
            previous,
            message.topic_id,
            message.parent_id,
            message.status.is_active()
        ],
    )?;
    if changed == 0 {
        return Err(Invalid("回答已变更、删除或话题已归档，请重新打开话题"));
    }
    Ok(())
}

pub(super) fn mark_unconfirmed_tools(message: &mut Message) {
    for segment in &mut message.segments {
        if let Segment::Tool { status, .. } = segment
            && *status == ToolStatus::Running
        {
            *status = ToolStatus::Uncertain;
            message.error = Some("工具执行结果未保存，请先核实是否已执行".into());
        }
    }
}

pub(super) fn recover_interrupted(db: &Connection) -> DbResult<()> {
    for mut message in rows(
        db,
        "SELECT payload FROM message WHERE status IN ('streaming','approval','running')",
        [],
    )? {
        message.status = Status::Interrupted;
        message.error = Some("上次生成被中断，已保留最后一次保存的进度".into());
        mark_unconfirmed_tools(&mut message);
        checkpoint(db, &mut message)?;
    }
    Ok(())
}

impl Store {
    /// Reserve a question and all its answers together. Regeneration reuses an existing question.
    pub fn begin(&self, question: Option<&Message>, answers: &[Message]) -> Result<(), String> {
        let title = question.map(|q| q.text().trim().chars().take(32).collect::<String>());
        self.write(|db| Self::insert_turn(db, question, answers, 0, title.as_deref()))
    }

    pub(super) fn insert_turn(
        db: &Connection,
        question: Option<&Message>,
        answers: &[Message],
        selected: usize,
        initial_title: Option<&str>,
    ) -> DbResult<()> {
        let first = answers.get(selected).ok_or(Invalid("请选择回答模型"))?;
        let question_id = first
            .parent_id
            .as_deref()
            .ok_or(Invalid("回答缺少原问题"))?;
        let topic_id = &first.topic_id;
        if let Some(user) = question {
            if user.role != Role::User
                || user.id != question_id
                || user.topic_id != *topic_id
                || user.status.is_active()
            {
                return Err(Invalid("问题和回答不匹配"));
            }
            super::branches::insert_question(db, user)?;
        } else {
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM message WHERE id=?1 AND topic_id=?2 AND role='user'
                         AND payload ->> '$.awaitingInput' IS NOT 1)",
                [question_id, topic_id],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(Invalid("找不到原问题"));
            }
        }
        for answer in answers {
            if answer.role != Role::Assistant
                || answer.parent_id != first.parent_id
                || answer.topic_id != *topic_id
            {
                return Err(Invalid("并行回答必须属于同一个问题"));
            }
            insert(db, answer)?;
        }
        let title = initial_title
            .filter(|s| !s.trim().is_empty() && question.is_some_and(|q| q.parent_id.is_none()));
        let activated = db.execute(
            "UPDATE topic SET active_leaf_id=?1,updated_at=?2,
                title=CASE WHEN ?3 IS NOT NULL AND active_leaf_id IS NULL AND title IN ('','新话题')
                    AND NOT EXISTS (SELECT 1 FROM records WHERE scope='library' AND key='topic:' || ?4
                        AND value ->> '$.isNameManuallyEdited' = 1)
                    THEN ?3 ELSE title END
             WHERE id=?4 AND archived=0",
            params![first.id, chrono::Utc::now().timestamp_millis(), title, topic_id],
        )?;
        if activated == 0 {
            return Err(Invalid("请先恢复归档话题"));
        }
        select(db, topic_id)
    }

    pub fn save(&self, message: &mut Message) -> Result<(), String> {
        let previous = message.revision;
        let result = self.write(|db| checkpoint(db, message));
        if result.is_err() {
            message.revision = previous;
        }
        result
    }

    pub fn message(&self, id: &str) -> Result<Message, String> {
        self.read(|db| {
            rows(db, "SELECT payload FROM message WHERE id=?1", [id])?
                .pop()
                .ok_or(Invalid("找不到消息"))
        })
    }

    pub fn messages(&self, topic_id: &str) -> Result<Vec<Message>, String> {
        self.read(|db| {
            rows(
                db,
                "SELECT payload FROM message WHERE topic_id=?1 ORDER BY rowid",
                [topic_id],
            )
        })
    }

    pub fn path(&self, id: &str) -> Result<Vec<Message>, String> {
        self.read(|db| {
            let path = rows(db, PATH_SQL, [id])?;
            if path.is_empty() {
                return Err(Invalid("找不到消息"));
            }
            Ok(path)
        })
    }

    /// Build the model context one row at a time, ending at the submitted question.
    pub fn history(&self, question_id: &str, model: &ModelConfig) -> Result<Vec<Turn>, String> {
        self.history_window(question_id, model, None, true)
    }

    pub fn history_window(
        &self,
        anchor: &str,
        model: &ModelConfig,
        max_messages: Option<usize>,
        require_question: bool,
    ) -> Result<Vec<Turn>, String> {
        self.history_windows(anchor, &[model], max_messages, require_question)
            .map(|mut rows| rows.remove(0))
    }

    /// A parallel submission shares one branch snapshot and decodes each saved row only once.
    pub(crate) fn history_windows(
        &self,
        anchor: &str,
        models: &[&ModelConfig],
        max_messages: Option<usize>,
        require_question: bool,
    ) -> Result<Vec<Vec<Turn>>, String> {
        let mut contexts = vec![Vec::new(); models.len()];
        if max_messages == Some(0) {
            return Ok(contexts);
        }
        self.read(|db| {
            // Walk IDs only. A window that starts at an assistant reply also retains its user prompt.
            let mut query = db.prepare_cached("WITH RECURSIVE chain(seq,parent_id,role,n) AS (
                SELECT rowid,parent_id,role,1 FROM message WHERE id=?1
                UNION ALL
                SELECT m.rowid,m.parent_id,m.role,c.n+1 FROM chain c JOIN message m ON m.id=c.parent_id
                WHERE ?2 IS NULL OR c.n<?2 OR c.role<>'user'
            ) SELECT m.payload FROM (SELECT seq FROM chain ORDER BY n DESC LIMIT -1) c CROSS JOIN message m ON m.rowid=c.seq")?;
            let mut rows = query.query(params![anchor, max_messages.map(|v| v.min(i64::MAX as usize) as i64)])?;
            let mut ends_at_question = false;
            while let Some(row) = rows.next()? {
                let prior: HistoryRow = serde_json::from_slice(
                    row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?,
                )?;
                if prior.context_boundary {
                    contexts.iter_mut().for_each(Vec::clear);
                    ends_at_question = false;
                    continue;
                }
                ends_at_question = prior.role == Role::User && !prior.awaiting_input;
                if prior.awaiting_input { continue; }
                let message = prior.into();
                for (model, turns) in models.iter().zip(&mut contexts) {
                    recovery::append_history(turns, &message, model, false)
                        .map_err(StoreError::History)?;
                }
            }
            if require_question && !ends_at_question {
                return Err(Invalid("找不到原问题"));
            }
            Ok(contexts)
        })
    }

    pub fn delete_message(&self, id: &str) -> Result<(), String> {
        self.write(|db| delete_subtree(db, id))
    }
}

pub(super) fn delete_subtree(db: &Connection, id: &str) -> DbResult<()> {
    let (topic_id, parent, archived): (String, Option<String>, bool) = db.query_row(
        "SELECT m.topic_id,m.parent_id,t.archived FROM message m
         JOIN topic t ON t.id=m.topic_id WHERE m.id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if archived {
        return Err(Invalid("请先恢复归档话题"));
    }
    // Delete the subtree with one statement instead of recursive FK cascades (SQLite depth limit).
    db.execute(
        "WITH RECURSIVE subtree(id) AS (
             SELECT ?1 UNION ALL
             SELECT m.id FROM subtree s JOIN message m ON m.parent_id=s.id
         ) DELETE FROM message WHERE id IN (SELECT id FROM subtree)",
        [id],
    )?;
    db.execute(
        "WITH RECURSIVE siblings(id,seq) AS (
             SELECT id,rowid FROM message WHERE topic_id=?1 AND parent_id IS ?2
             UNION ALL
             SELECT m.id,m.rowid FROM siblings s JOIN message m ON m.parent_id=s.id
         )
         UPDATE topic SET active_leaf_id=COALESCE((SELECT id FROM siblings ORDER BY seq DESC LIMIT 1),?2)
         WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM message WHERE id=topic.active_leaf_id)",
        params![topic_id, parent],
    )?;
    Ok(())
}
