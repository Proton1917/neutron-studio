use super::{DbResult, Invalid, Store};
use crate::model::{Assistant, Topic};
use rusqlite::{Connection, Row, params};
use uuid::Uuid;

pub(super) fn assistant(row: &Row<'_>) -> rusqlite::Result<Assistant> {
    Ok(Assistant {
        id: row.get("id")?,
        name: row.get("name")?,
        prompt: row.get("prompt")?,
        created_at: row.get("created_at")?,
    })
}

pub(super) fn topic(row: &Row<'_>) -> rusqlite::Result<Topic> {
    Ok(Topic {
        id: row.get("id")?,
        assistant_id: row.get("assistant_id")?,
        title: row.get("title")?,
        archived: row.get("archived")?,
        active_leaf_id: row.get("active_leaf_id")?,
        updated_at: row.get("updated_at")?,
    })
}

fn non_blank(value: &str) -> DbResult<&str> {
    if value.trim().is_empty() {
        return Err(Invalid("名称不能为空"));
    }
    Ok(value.trim())
}

fn changed(rows: usize) -> DbResult<()> {
    if rows == 0 {
        return Err(Invalid("记录已不存在，请刷新后重试"));
    }
    Ok(())
}

pub(super) fn selected_topic(db: &Connection) -> DbResult<Option<String>> {
    Ok(db.query_row(
        "SELECT COALESCE(topic_id,(
            SELECT id FROM topic ORDER BY archived,updated_at DESC,rowid DESC LIMIT 1
         )) FROM selection",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn select(db: &Connection, topic_id: &str) -> DbResult<()> {
    db.execute("UPDATE selection SET topic_id=?1", [topic_id])?;
    Ok(())
}

pub(super) fn branch_leaf(db: &Connection, topic_id: &str, message_id: &str) -> DbResult<String> {
    Ok(db.query_row(
        "WITH RECURSIVE subtree(id,seq) AS (
            SELECT id,rowid FROM message WHERE id=?1 AND topic_id=?2
            UNION ALL
            SELECT m.id,m.rowid FROM subtree s JOIN message m ON m.parent_id=s.id
         )
         SELECT s.id FROM subtree s, topic t WHERE t.id=?2
         ORDER BY (s.id=t.active_leaf_id) DESC,s.seq DESC LIMIT 1",
        [message_id, topic_id],
        |row| row.get(0),
    )?)
}

fn new_topic(db: &Connection, assistant_id: &str, title: &str) -> DbResult<Topic> {
    let id = Uuid::new_v4().to_string();
    let created = db.query_row(
        "INSERT INTO topic(id,assistant_id,title,updated_at) VALUES (?1,?2,?3,?4) RETURNING *",
        params![
            id,
            assistant_id,
            non_blank(title)?,
            chrono::Utc::now().timestamp_millis()
        ],
        topic,
    )?;
    select(db, &id)?;
    Ok(created)
}

impl Store {
    pub fn assistants(&self) -> Result<Vec<Assistant>, String> {
        self.read(|db| {
            let mut query = db.prepare("SELECT * FROM assistant ORDER BY rowid")?;
            Ok(query
                .query_map([], assistant)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn assistant(&self, id: &str) -> Result<Assistant, String> {
        self.read(|db| Ok(db.query_row("SELECT * FROM assistant WHERE id=?1", [id], assistant)?))
    }

    pub fn create_assistant_with_topic(&self, name: &str, prompt: &str) -> Result<Topic, String> {
        self.write(|db| {
            let id = Uuid::new_v4().to_string();
            db.execute(
                "INSERT INTO assistant(id,name,prompt) VALUES (?1,?2,?3)",
                params![id, non_blank(name)?, prompt],
            )?;
            new_topic(db, &id, "新话题")
        })
    }

    pub fn update_assistant(&self, id: &str, name: &str, prompt: &str) -> Result<(), String> {
        self.write(|db| {
            changed(db.execute(
                "UPDATE assistant SET name=?2,prompt=?3 WHERE id=?1",
                params![id, non_blank(name)?, prompt],
            )?)
        })
    }

    pub fn delete_assistant(&self, id: &str) -> Result<(), String> {
        self.write(|db| {
            let count: i64 =
                db.query_row("SELECT count(*) FROM assistant", [], |row| row.get(0))?;
            if count <= 1 {
                return Err(Invalid("至少保留一个助手"));
            }
            changed(db.execute("DELETE FROM assistant WHERE id=?1", [id])?)
        })
    }

    pub fn topics(&self) -> Result<Vec<Topic>, String> {
        self.read(|db| {
            let mut query =
                db.prepare("SELECT * FROM topic ORDER BY updated_at DESC,rowid DESC")?;
            Ok(query
                .query_map([], topic)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn topic(&self, id: &str) -> Result<Topic, String> {
        self.read(|db| Ok(db.query_row("SELECT * FROM topic WHERE id=?1", [id], topic)?))
    }

    pub fn selected_topic(&self) -> Result<Option<String>, String> {
        self.read(selected_topic)
    }

    pub fn select_topic(&self, topic_id: &str) -> Result<(), String> {
        self.write(|db| select(db, topic_id))
    }

    pub fn create_topic(&self, assistant_id: &str, title: &str) -> Result<Topic, String> {
        self.write(|db| new_topic(db, assistant_id, title))
    }

    pub fn rename_topic(&self, id: &str, title: &str) -> Result<(), String> {
        self.write(|db| {
            changed(db.execute(
                "UPDATE topic SET title=?2 WHERE id=?1",
                [id, non_blank(title)?],
            )?)
        })
    }

    pub fn archive_topic(&self, id: &str, archived: bool) -> Result<(), String> {
        self.write(|db| {
            changed(db.execute(
                "UPDATE topic SET archived=?2 WHERE id=?1",
                params![id, archived],
            )?)?;
            if !archived {
                select(db, id)?;
            }
            Ok(())
        })
    }

    pub fn delete_topic(&self, id: &str) -> Result<(), String> {
        self.write(|db| changed(db.execute("DELETE FROM topic WHERE id=?1", [id])?))
    }

    pub fn select_branch(&self, topic_id: &str, message_id: &str) -> Result<(), String> {
        self.write(|db| {
            let selected = branch_leaf(db, topic_id, message_id)?;
            db.execute(
                "UPDATE topic SET active_leaf_id=?2 WHERE id=?1",
                [topic_id, &selected],
            )?;
            select(db, topic_id)
        })
    }
}
