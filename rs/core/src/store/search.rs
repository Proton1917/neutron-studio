use super::Store;
use crate::model::{Message, Segment};
use rusqlite::params;
use serde::Serialize;
use std::cmp::Reverse;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub topic_id: String,
    pub message_id: Option<String>,
    pub snippet: String,
    pub role: Option<String>,
    pub created_at: i64,
}

pub(super) fn searchable_text(message: &Message) -> String {
    let mut parts = Vec::new();
    for segment in &message.segments {
        match segment {
            Segment::Text { text } | Segment::Thinking { text } => parts.push(text.as_str()),
            Segment::Tool { call, result, .. } => {
                parts.push(call.name.as_str());
                parts.extend(result.as_deref());
            }
            Segment::Notice { .. } => {}
        }
    }
    parts.extend(
        message
            .attachments
            .iter()
            .map(|attachment| attachment.name.as_str()),
    );
    parts.join("\n")
}

impl Store {
    pub fn search(&self, query: &str) -> Result<Vec<SearchHit>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|db| {
            let mut statement = db.prepare(
                "WITH candidate(topic_id,message_id,body,stamp,topic_seq,seq,role) AS (
                    SELECT id,NULL,title,updated_at,rowid,0,NULL FROM topic
                    UNION ALL
                    SELECT m.topic_id,m.id,m.searchable_text,t.updated_at,t.rowid,m.rowid,m.role
                    FROM message m JOIN topic t ON t.id=m.topic_id
                )
                SELECT topic_id,message_id,stamp,topic_seq,seq,body,
                    instr(CAST(CASE WHEN ?2 THEN lower(body) ELSE body END AS BLOB),?1),role
                FROM candidate",
            )?;
            // SQLite otherwise prefers the unique ID index, loading the entire payload for each hit.
            let mut created = db.prepare(
                "SELECT payload ->> '$.createdAt' FROM message INDEXED BY message_timestamp_idx WHERE id=?1",
            )?;
            let fold = query.bytes().any(|b| b.is_ascii_alphabetic());
            let mut rows = statement.query(params![query.to_ascii_lowercase().as_bytes(), fold])?;
            let width = query.chars().count() + 96;
            let mut hits = Vec::new();
            while let Some(row) = rows.next()? {
                let pos = row.get::<_, u32>(6)?;
                if pos == 0 {
                    continue;
                }
                // ASCII folding preserves byte offsets. SQLite substr(text) truncates at embedded NULs.
                let body = row.get_ref(5)?.as_str().map_err(rusqlite::Error::from)?;
                let start = if body.len() <= width * 4 && body.chars().count() <= width {
                    0
                } else {
                    body[..pos as usize - 1]
                        .char_indices()
                        .rev()
                        .nth(31)
                        .map_or(0, |(i, _)| i)
                };
                let stamp = row.get(2)?;
                let seq = row.get(4)?;
                let message_id: Option<String> = row.get(1)?;
                let hit = SearchHit {
                    role: row.get(7)?,
                    created_at: if let Some(id) = &message_id {
                        created.query_row([id], |r| r.get(0))?
                    } else {
                        stamp
                    },
                    topic_id: row.get(0)?,
                    message_id,
                    snippet: body[start..].chars().take(width).collect(),
                };
                let order: (i64, i64, bool, i64) =
                    (stamp, row.get(3)?, hit.message_id.is_none(), seq);
                hits.push((order, hit));
            }
            hits.sort_unstable_by_key(|(key, _)| Reverse(*key));
            Ok(hits.into_iter().map(|(_, hit)| hit).collect())
        })
    }
}
