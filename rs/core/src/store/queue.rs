use super::{Invalid, Store, branches::insert_question, messages::insert};
use crate::model::Message;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Store {
    pub(crate) fn enqueue_question(&self, question: &Message) -> Result<(), String> {
        self.write(|db| {
            insert_question(db, question)?;
            if db.execute(
                "UPDATE topic SET updated_at=?1,active_leaf_id=?2 WHERE id=?3 AND archived=0",
                params![question.created_at, question.id, question.topic_id],
            )? != 1
            {
                return Err(Invalid("话题已更改，无法添加问题"));
            }
            Ok(())
        })
    }

    pub(crate) fn start_queued(&self, answer: &Message, later: Option<&str>) -> Result<(), String> {
        self.write(|db|{
            let question_id=answer.parent_id.as_deref().ok_or(Invalid("缺少排队问题"))?;
            let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM message m JOIN topic t ON t.id=m.topic_id
                WHERE m.id=?1 AND m.topic_id=?2 AND m.role='user' AND t.archived=0
                AND NOT EXISTS(SELECT 1 FROM message WHERE parent_id=m.id AND role='assistant'))",
                [question_id,&answer.topic_id],|row|row.get(0))?;
            if !valid {return Err(Invalid("排队问题已变化，请重新发送"));}
            insert(db,answer)?;
            if let Some(next)=later {
                // Preserve the queue order even when the pending user rows arrived before this answer.
                if db.execute("UPDATE message SET payload=json_set(payload,'$.parentId',?1)
                    WHERE id=?2 AND topic_id=?3 AND role='user' AND parent_id=?4",
                    params![answer.id,next,answer.topic_id,question_id])?!=1 {
                    return Err(Invalid("排队问题顺序已变化，请重新发送"));
                }
            }
            db.execute("UPDATE topic SET updated_at=?1,active_leaf_id=CASE WHEN active_leaf_id=?2 THEN ?3 ELSE active_leaf_id END WHERE id=?4",
                params![answer.created_at,question_id,answer.id,answer.topic_id])?;
            Ok(())
        })
    }

    pub(crate) fn append_parallel(&self, anchor: &str, answer: &mut Message) -> Result<(), String> {
        self.write(|db|{
            let model=answer.model.as_ref().ok_or(Invalid("请选择模型"))?;
            let group: Option<String> = db.query_row(
                "SELECT payload ->> '$.groupId' FROM message m JOIN topic t ON t.id=m.topic_id
                 WHERE m.id=?1 AND m.topic_id=?2 AND m.parent_id=?3 AND m.role='assistant' AND t.archived=0",
                params![anchor, answer.topic_id, answer.parent_id], |row| row.get(0),
            ).optional()?.ok_or(Invalid("所选回答已变更"))?;
            let group = if let Some(group) = group {
                group
            } else {
                let group = Uuid::new_v4().to_string();
                if db.execute(
                    "UPDATE message SET payload=json_set(payload,'$.groupId',?1)
                     WHERE id=?2 AND status IN ('streaming','approval','running')",
                    params![group, anchor],
                )? != 1 {
                    return Err(Invalid("所选回答已结束"));
                }
                group
            };
            let (live,duplicate):(bool,bool)=db.query_row(
                "SELECT coalesce(max(status IN ('streaming','approval','running')),0),
                        coalesce(max(payload ->> '$.model.id'=?4),0)
                 FROM message WHERE topic_id=?1 AND parent_id=?2 AND payload ->> '$.groupId'=?3",
                params![answer.topic_id,answer.parent_id,group,model.id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if !live {return Err(Invalid("请选择正在生成的并排组"));}
            if duplicate {return Err(Invalid("此模型已在并排组内"));}
            answer.group_id = Some(group);
            insert(db,answer)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelConfig, Role, Status};
    use std::path::Path;

    #[test]
    fn live_append_preserves_group_during_checkpoints_and_rejects_duplicate_or_finished_anchors() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let question = Message {
            id: "q".into(),
            topic_id: "default".into(),
            ..Default::default()
        };
        let reply = |id: &str, model: &str| Message {
            id: id.into(),
            topic_id: "default".into(),
            parent_id: Some("q".into()),
            role: Role::Assistant,
            status: Status::Streaming,
            model: Some(ModelConfig {
                id: model.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut first = reply("first", "a");
        store
            .begin(Some(&question), std::slice::from_ref(&first))
            .unwrap();
        assert!(
            store
                .append_parallel("first", &mut reply("dup", "a"))
                .is_err()
        );
        assert!(store.message("first").unwrap().group_id.is_none());
        let mut second = reply("second", "b");
        store.append_parallel("first", &mut second).unwrap();
        let group = second.group_id.clone().unwrap();
        assert_eq!(
            store.topic("default").unwrap().active_leaf_id.as_deref(),
            Some("first")
        );
        assert!(first.group_id.is_none());
        first.status = Status::Approval;
        store.save(&mut first).unwrap();
        assert_eq!(first.group_id.as_ref(), Some(&group));
        second.status = Status::Stopped;
        store.save(&mut second).unwrap();
        first.status = Status::Complete;
        store.save(&mut first).unwrap();
        assert_eq!(
            store.message("first").unwrap().group_id.as_ref(),
            Some(&group)
        );
        assert!(
            store
                .append_parallel("second", &mut reply("third", "c"))
                .is_err()
        );
        assert_eq!(store.messages("default").unwrap().len(), 3);
    }
}
