use super::{
    DbResult, Invalid, Store,
    library::topic,
    messages::{PATH_SQL, delete_subtree, insert, mark_unconfirmed_tools},
    search::searchable_text,
};
use crate::model::{Message, Status, Topic};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) fn insert_question(db: &Connection, user: &Message) -> DbResult<()> {
    if user.awaiting_input {
        if user.segments.is_empty() && user.attachments.is_empty() {
            return Err(Invalid("请输入问题或添加附件"));
        }
        let changed = db.execute(
            "UPDATE message SET payload=json_remove(?1,'$.awaitingInput'),searchable_text=?2
             WHERE id=?3 AND topic_id=?4 AND parent_id=?5 AND role='user'
               AND payload ->> '$.awaitingInput' = 1
               AND NOT EXISTS(SELECT 1 FROM message WHERE parent_id=?3)
               AND EXISTS(SELECT 1 FROM topic WHERE id=?4 AND active_leaf_id=?3)",
            params![
                serde_json::to_string(user)?,
                searchable_text(user),
                user.id,
                user.topic_id,
                user.parent_id
            ],
        )?;
        if changed == 0 {
            return Err(Invalid("待输入分支已变更，请重新选择分支"));
        }
        return Ok(());
    }
    if let Some(parent) = &user.parent_id {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM message WHERE id=?1 AND topic_id=?2
               AND (role='assistant' OR payload ->> '$.awaitingInput' IS NOT 1))",
            [parent, &user.topic_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(Invalid("父消息不属于此话题或仍在等待输入"));
        }
    }
    insert(db, user)
}

impl Store {
    /// Resolve the question ID before creating answers. The write validates the slot again.
    pub fn prepare_question(&self, question: &mut Message) -> Result<(), String> {
        self.read(|db| {
            let Some(parent) = question.parent_id.as_deref() else {
                return Ok(());
            };
            let (anchor, reserved_at): (Option<String>, Option<i64>) = db.query_row(
                "SELECT m.parent_id, CASE WHEN m.role='user' AND m.payload ->> '$.awaitingInput' = 1
                     THEN m.payload ->> '$.createdAt' END
                 FROM message m JOIN topic t ON t.active_leaf_id=m.id AND t.id=m.topic_id
                 WHERE m.id=?1 AND m.topic_id=?2",
                [parent, &question.topic_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?.ok_or(Invalid("分支已变更，请重新打开话题"))?;
            if let Some(created_at) = reserved_at {
                question.awaiting_input = true;
                question.id = parent.to_owned();
                question.parent_id = anchor;
                question.created_at = created_at;
            }
            Ok(())
        })
    }

    pub fn reserve_branch(&self, topic_id: &str, message_id: &str) -> Result<(), String> {
        self.reserve_input(topic_id, message_id, true).map(|_| ())
    }

    pub(super) fn reserve_input(
        &self,
        topic_id: &str,
        message_id: &str,
        activate: bool,
    ) -> Result<String, String> {
        self.write(|db| {
            let has_child: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM message WHERE parent_id=?1)
                 FROM message m JOIN topic t ON t.id=m.topic_id
                 WHERE m.id=?1 AND m.topic_id=?2 AND m.role='assistant' AND t.archived=0",
                [message_id, topic_id],
                |row| row.get(0),
            ).optional()?.ok_or(Invalid("请选择未归档话题中的助手回答"))?;
            let mut slot = Message {
                id: Uuid::new_v4().to_string(),
                topic_id: topic_id.to_owned(),
                parent_id: Some(message_id.to_owned()),
                awaiting_input: true,
                created_at: chrono::Utc::now().timestamp_millis(),
                ..Default::default()
            };
            // A leaf needs two empty children for the user to be able to choose a branch.
            if !has_child {
                insert(db, &slot)?;
                slot.id = Uuid::new_v4().to_string();
            }
            insert(db, &slot)?;
            db.execute(
                "UPDATE topic SET updated_at=?2, active_leaf_id=CASE WHEN NOT ?4 OR EXISTS (
                    SELECT 1 FROM message WHERE topic_id=?1 AND status IN ('streaming','approval','running')
                 ) THEN active_leaf_id ELSE ?3 END WHERE id=?1",
                params![topic_id, slot.created_at, slot.id, activate],
            )?;
            Ok(slot.id)
        })
    }

    /// Copy exactly the root-to-node path, leaving the original selection and usage in place.
    pub fn copy_branch(&self, topic_id: &str, message_id: &str) -> Result<Topic, String> {
        self.write(|db| copy_branch_tx(db, topic_id, message_id, &Uuid::new_v4().to_string(), None))
    }

    /// Only delete the exact leaf-to-fork range the user confirmed, under the write lock.
    pub fn delete_branch(
        &self,
        topic_id: &str,
        message_id: &str,
        awaiting_input_only: bool,
        range_ids: &[String],
    ) -> Result<(), String> {
        self.write(|db| {
            let changed = || Invalid("分支已变更或不是独立路径，请重新选择");
            let leaf = range_ids.first().ok_or_else(changed)?;
            if !range_ids.iter().any(|id| id == message_id) {
                return Err(changed());
            }
            let empty: bool = db
                .query_row(
                    "SELECT CASE WHEN ?3 THEN payload ->> '$.awaitingInput' IS 1 ELSE 0 END
                 FROM message WHERE id=?1 AND topic_id=?2
                   AND NOT EXISTS(SELECT 1 FROM message WHERE parent_id=?1)",
                    params![leaf, topic_id, awaiting_input_only],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(changed)?;
            if awaiting_input_only {
                if !empty || range_ids.len() != 1 {
                    return Err(changed());
                }
                return delete_subtree(db, leaf);
            }
            let mut check = db.prepare(
                "SELECT m.parent_id, EXISTS(SELECT 1 FROM message s
                   WHERE s.parent_id IS m.parent_id AND s.topic_id=m.topic_id AND s.id<>m.id)
                 FROM message m WHERE m.id=?1 AND m.topic_id=?2",
            )?;
            for (index, id) in range_ids.iter().enumerate() {
                let (parent, fork): (Option<String>, bool) =
                    check.query_row([id, topic_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                if fork && index + 1 == range_ids.len() {
                    return delete_subtree(db, id);
                }
                if fork || parent.as_ref() != range_ids.get(index + 1) {
                    return Err(changed());
                }
            }
            Err(changed())
        })
    }
}

pub(super) fn copy_branch_tx(
    db: &Connection,
    topic_id: &str,
    message_id: &str,
    id: &str,
    name: Option<&str>,
) -> DbResult<Topic> {
    let now = chrono::Utc::now().timestamp_millis();
    let copied = db.execute(
        "INSERT INTO topic(id,assistant_id,title,updated_at)
         SELECT ?3,t.assistant_id,coalesce(?5,t.title),?4 FROM topic t JOIN message m ON t.id=m.topic_id
         WHERE t.id=?1 AND m.id=?2",
        params![topic_id, message_id, id, now, name],
    )?;
    if copied == 0 {
        return Err(Invalid("找不到此话题中的消息"));
    }
    let mut query = db.prepare(PATH_SQL)?;
    let mut rows = query.query([message_id])?;
    let mut parent = None;
    while let Some(row) = rows.next()? {
        let mut item: Message =
            serde_json::from_slice(row.get_ref(0)?.as_bytes().map_err(rusqlite::Error::from)?)?;
        item.id = Uuid::new_v4().to_string();
        id.clone_into(&mut item.topic_id);
        item.parent_id = parent;
        item.created_at = now;
        item.revision = 0;
        item.sequence = 0;
        item.attempt_id.clear();
        item.group_id = None;
        item.usage = Default::default();
        item.round_usage.clear();
        item.summary_models.clear();
        if item.status.is_active() {
            item.status = Status::Error;
            item.error = Some("原回答仍在生成，已复制保存的进度".into());
            mark_unconfirmed_tools(&mut item);
        }
        insert(db, &item)?;
        parent = Some(item.id);
    }
    Ok(db.query_row(
        "UPDATE topic SET active_leaf_id=?2 WHERE id=?1 RETURNING *",
        params![id, parent],
        topic,
    )?)
}
