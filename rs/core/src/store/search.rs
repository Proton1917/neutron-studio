use super::{Invalid, Store};
use crate::model::{Message, Segment};
use rusqlite::{OptionalExtension, params};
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

// instr(blob) gives a byte offset. SQLite substr(text) truncates at embedded NULs.
fn snippet(body: &str, pos: u32, width: usize) -> String {
    let start = if body.len() <= width * 4 && body.chars().count() <= width {
        0
    } else {
        body[..pos as usize - 1]
            .char_indices()
            .rev()
            .nth(31)
            .map_or(0, |(i, _)| i)
    };
    body[start..].chars().take(width).collect()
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
                let body = row.get_ref(5)?.as_str().map_err(rusqlite::Error::from)?;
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
                    snippet: snippet(body,pos,width),
                };
                let order: (i64, i64, bool, i64) =
                    (stamp, row.get(3)?, hit.message_id.is_none(), seq);
                hits.push((order, hit));
            }
            hits.sort_unstable_by_key(|(key, _)| Reverse(*key));
            Ok(hits.into_iter().map(|(_, hit)| hit).collect())
        })
    }

    /// Return live message hits in cursor order, including one lookahead row.
    pub fn search_page(
        &self,
        query: &str,
        topic_id: Option<&str>,
        from: i64,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        let query = query.trim();
        if query.is_empty() || !(1..=1000).contains(&limit) {
            return Err("搜索词或每页条数无效".into());
        }
        self.read(|db|{
            let tx=db.unchecked_transaction()?;
            let pattern=query.to_ascii_lowercase();
            let needle=pattern.as_bytes();
            let fold=query.bytes().any(|b|b.is_ascii_alphabetic());
            let width=query.chars().count()+96;
            let scope=if topic_id.is_some() {"m.topic_id=?3"} else {"?3 IS NULL"};
            // Scan searchable text first and use the timestamp index only for actual matches.
            let source=format!(
                "FROM message m CROSS JOIN topic t ON t.id=m.topic_id
                 CROSS JOIN message d INDEXED BY message_timestamp_idx ON d.id=m.id
                 WHERE {scope} AND t.archived=0 AND (d.payload ->> '$.createdAt')>=?4
                 AND instr(CAST(CASE WHEN ?2 THEN lower(m.searchable_text) ELSE m.searchable_text END AS BLOB),?1)>0"
            );
            let before=if let Some(id)=cursor {
                Some(tx.query_row(
                    &format!("SELECT d.payload ->> '$.createdAt' {source} AND m.id=?5"),
                    params![needle,fold,topic_id,from,id],|row|row.get::<_,i64>(0),
                ).optional()?.ok_or(Invalid("消息搜索结果已更新，请重新搜索"))?)
            } else {None};
            let mut hits=Vec::with_capacity(limit+1);
            {
                let mut stmt=tx.prepare_cached(&format!(
                    "SELECT m.rowid,m.id,d.payload ->> '$.createdAt' AS stamp {source}
                     AND (?6 IS NULL OR stamp<?6 OR (stamp=?6 AND m.id>?5))
                     ORDER BY stamp DESC,m.id ASC LIMIT ?7"
                ))?;
                let mut rows=stmt.query(params![needle,fold,topic_id,from,cursor,before,limit as i64 + 1])?;
                let mut detail=tx.prepare_cached(
                    "SELECT topic_id,role,searchable_text,
                       instr(CAST(CASE WHEN ?2 THEN lower(searchable_text) ELSE searchable_text END AS BLOB),?1)
                     FROM message WHERE rowid=?3",
                )?;
                while let Some(row)=rows.next()? {
                    let mut match_rows=detail.query(params![needle,fold,row.get::<_,i64>(0)?])?;
                    let m=match_rows.next()?.ok_or(Invalid("找不到匹配的消息"))?;
                    let body=m.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
                    hits.push(SearchHit{
                        topic_id:m.get(0)?,message_id:Some(row.get(1)?),role:Some(m.get(1)?),
                        created_at:row.get(2)?,snippet:snippet(body,m.get(3)?,width),
                    });
                }
            }
            tx.commit()?;
            Ok(hits)
        })
    }
}
