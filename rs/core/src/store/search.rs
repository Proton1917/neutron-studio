use super::{DbResult, Invalid, Store};
use crate::{
    model::{Message, Segment},
    snippet as text,
};
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cmp::Reverse};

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
            Segment::Notice { text } => parts.push(text),
        }
    }
    parts.extend(
        message
            .attachments
            .iter()
            .map(|attachment| attachment.name.as_str()),
    );
    parts.extend(
        message
            .translations
            .iter()
            .filter_map(|p| p["data"]["content"].as_str()),
    );
    parts.extend(message.error.as_deref());
    parts.join("\n")
}

// The broad index also contains tool results, filenames and reasoning. Only display parts
// participate in the renderer's message search, matching MessageService.search.
#[derive(Deserialize)]
struct DisplayPart<'a> {
    kind: &'a str,
    #[serde(default, borrow)]
    text: Cow<'a, str>,
}

#[derive(Deserialize)]
struct Document<'a> {
    #[serde(borrow)]
    segments: Vec<DisplayPart<'a>>,
    #[serde(default)]
    translations: Vec<serde_json::Value>,
    error: Option<String>,
}

fn excerpt(payload: &[u8], terms: &[Regex]) -> DbResult<Option<String>> {
    let doc: Document = serde_json::from_slice(payload)?;
    let mut body = String::new();
    let mut contiguous = false;
    for segment in &doc.segments {
        if segment.kind == "text" {
            if !body.is_empty() && !contiguous {
                body.push(' ');
            }
            body.push_str(&segment.text);
        }
        contiguous = segment.kind == "text";
    }
    for extra in doc
        .segments
        .iter()
        .filter(|s| s.kind == "notice")
        .map(|s| s.text.as_ref())
        .chain(
            doc.translations
                .iter()
                .filter_map(|p| p["data"]["content"].as_str()),
        )
        .chain(doc.error.as_deref())
    {
        if !body.is_empty() {
            body.push(' ');
        }
        body.push_str(extra);
    }
    let plain = text::strip_markdown_formatting(&body);
    Ok(text::matches_all_regexes(&plain, terms)
        .then(|| text::build_search_snippet_from_plain(&plain, terms)))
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
                    snippet: snippet(body, pos, width),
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
        let terms = text::split_keywords_to_terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // SQLite lower() only folds ASCII. An uncased span can still narrow mixed-language searches.
        let pattern = terms
            .iter()
            .flat_map(|term| {
                term.split(|c: char| !c.is_ascii() && (c.is_uppercase() || c.is_lowercase()))
            })
            .filter(|part| !part.trim().is_empty())
            .max_by_key(|part| part.len());
        let matches = text::compile_substring_regexes(&terms);
        if matches.len() != terms.len() {
            return Err("搜索关键词过长".into());
        }
        self.read(|db| {
            let tx = db.unchecked_transaction()?;
            let needle = pattern.map(str::as_bytes);
            let fold = needle.is_some_and(|bytes| bytes.iter().any(u8::is_ascii_alphabetic));
            let scope = if topic_id.is_some() { "m.topic_id=?3" } else { "?3 IS NULL" };
            let prefilter = if needle.is_some() {
                "AND instr(CAST(CASE WHEN ?2 THEN lower(m.searchable_text) ELSE m.searchable_text END AS BLOB),?1)>0"
            } else { "" };
            // Scan searchable text first and use the timestamp index only for actual matches.
            let source = format!(
                "FROM message m CROSS JOIN topic t ON t.id=m.topic_id
                 CROSS JOIN message d INDEXED BY message_timestamp_idx ON d.id=m.id
                 WHERE {scope} AND t.archived=0 AND (d.payload ->> '$.createdAt')>=?4
                 {prefilter}"
            );
            let before = if let Some(id) = cursor {
                let mut cursor_query = tx.prepare_cached(
                    &format!("SELECT d.payload ->> '$.createdAt',m.payload {source} AND m.id=?5"))?;
                let mut result = cursor_query.query(params![needle, fold, topic_id, from, id])?;
                let stale = || Invalid("消息搜索结果已更新，请重新搜索");
                let row = result.next()?.ok_or_else(stale)?;
                excerpt(row.get_ref(1)?.as_bytes().map_err(rusqlite::Error::from)?, &matches)?.ok_or_else(stale)?;
                Some(row.get::<_,i64>(0)?)
            } else {
                None
            };
            let mut hits = Vec::with_capacity(limit + 1);
            {
                // Sort IDs only. Hidden and Markdown-only matches must not consume a page slot.
                let mut stmt = tx.prepare_cached(&format!(
                    "SELECT m.rowid,m.id,d.payload ->> '$.createdAt' AS stamp {source}
                     AND (?6 IS NULL OR stamp<?6 OR (stamp=?6 AND m.id>?5))
                     ORDER BY stamp DESC,m.id ASC"
                ))?;
                let mut rows = stmt.query(params![needle, fold, topic_id, from, cursor, before])?;
                // Without a safe SQL fragment, test the index text before reading large checkpoints.
                let mut unicode_scan = needle.is_none()
                    .then(|| tx.prepare_cached("SELECT searchable_text FROM message WHERE rowid=?1")).transpose()?;
                let mut detail = tx.prepare_cached("SELECT topic_id,role,payload FROM message WHERE rowid=?1")?;
                while let Some(row) = rows.next()? {
                    let seq = row.get::<_,i64>(0)?;
                    if let Some(index) = &mut unicode_scan
                        && !index.query_row([seq], |raw| {
                            let value = raw.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
                            Ok(text::matches_all_regexes(value,&matches))
                        })? { continue; }
                    let mut match_rows = detail.query([seq])?;
                    let m = match_rows.next()?.ok_or(Invalid("找不到匹配的消息"))?;
                    let payload = m.get_ref(2)?.as_bytes().map_err(rusqlite::Error::from)?;
                    let Some(snippet) = excerpt(payload,&matches)? else { continue; };
                    hits.push(SearchHit {
                        topic_id: m.get(0)?,
                        message_id: Some(row.get(1)?),
                        role: Some(m.get(1)?),
                        created_at: row.get(2)?,
                        snippet,
                    });
                    if hits.len()>limit { break; }
                }
            }
            tx.commit()?;
            Ok(hits)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Role;
    use std::path::Path;

    #[test]
    #[ignore = "measure 10,000-message search on demand"]
    fn ten_thousand_message_search() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.write(|tx| {
            for n in 0..10_000 {
                let label = if n % 100 == 0 {
                    "OpenRouter Σ Π ΔΕΛΤΑ"
                } else {
                    "Local"
                };
                let msg = Message {
                    id: format!("m{n:05}"),
                    topic_id: "default".into(),
                    role: Role::Assistant,
                    created_at: n,
                    segments: vec![
                        Segment::Thinking {
                            text: "尝试分割与合并".into(),
                        },
                        Segment::Text {
                            text: format!(
                                "第 {n} 轮。{label} 逐一比较排列，最少需要 **7 个矩形**。"
                            ),
                        },
                    ],
                    ..Default::default()
                };
                super::super::messages::insert(tx, &msg)?;
            }
            Ok(())
        })
        .unwrap();
        for query in [
            "矩",
            "矩形",
            "OPENROUTER",
            "第 9999 轮",
            "不存在",
            "OpenRouter 矩形",
            "排列 矩形",
            "\"7 个矩形\"",
            "Σ",
            "ΔΕΛΤΑ",
            "Π OpenRouter",
            "Ж",
        ] {
            let mut us = Vec::new();
            let mut count = 0;
            for _ in 0..11 {
                let start = std::time::Instant::now();
                count = db.search_page(query, None, 0, None, 50).unwrap().len();
                us.push(start.elapsed().as_micros());
            }
            us.sort_unstable();
            println!(
                "search_page {query:?}: {count} results incl. lookahead, median {} us",
                us[5]
            );
        }
    }

    #[test]
    fn unicode_case_folding_is_not_lost_in_the_sql_prefilter() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let message = Message {
            id: "unicode".into(),
            topic_id: "default".into(),
            segments: vec![Segment::Text {
                text: "Σ Π ΤΕΛΟΣ МИР AlphaΣ Μήλο e\u{301}cole 词".into(),
            }],
            ..Default::default()
        };
        let answer = Message {
            id: "reply".into(),
            topic_id: "default".into(),
            parent_id: Some("unicode".into()),
            role: Role::Assistant,
            segments: vec![Segment::Text { text: "Π".into() }],
            created_at: 1,
            ..Default::default()
        };
        db.begin(Some(&message), &[answer]).unwrap();
        for query in [
            "Σ",
            "σ",
            "ς",
            "Π",
            "π",
            "ΤΕΛΟΣ",
            "τελοσ",
            "τελος",
            "МИР",
            "мИр",
            "Alphaσ",
            "μήλο",
            "E\u{301}COLE",
            "词 Π",
        ] {
            let hits = db.search_page(query, None, 0, None, 5).unwrap();
            assert!(
                hits.iter()
                    .any(|h| h.message_id.as_deref() == Some("unicode")),
                "{query}"
            );
        }
        let page = db.search_page("π", None, 0, Some("reply"), 1).unwrap();
        assert_eq!(page[0].message_id.as_deref(), Some("unicode"));
        assert!(db.search_page("Π 终", None, 0, None, 5).unwrap().is_empty());
    }

    #[test]
    fn content_search_matches_all_visible_terms_and_pages_past_false_candidates() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.write(|tx| {
            for (n, text) in [
                "第 1 轮的 **矩形** 排列约束",
                "求最少矩形数",
                "排列完成再分割矩形",
                "查看[图形](https://docs.invalid/排列)的矩形",
            ]
            .iter()
            .enumerate()
            {
                let msg = Message {
                    id: format!("a{n}"),
                    topic_id: "default".into(),
                    role: Role::Assistant,
                    created_at: n as i64,
                    segments: vec![
                        Segment::Thinking {
                            text: "隐藏思考 矩形 排列".into(),
                        },
                        Segment::Text {
                            text: (*text).into(),
                        },
                    ],
                    ..Default::default()
                };
                super::super::messages::insert(tx, &msg)?;
            }
            Ok(())
        })
        .unwrap();
        for query in ["矩形 排列", "排列 矩形"] {
            let page = db.search_page(query, None, 0, None, 1).unwrap();
            assert_eq!(page.len(), 2);
            assert_eq!(page[0].message_id.as_deref(), Some("a2"));
            assert_eq!(page[1].snippet, "第 1 轮的 矩形 排列约束");
            let older = db.search_page(query, None, 0, Some("a2"), 1).unwrap();
            assert_eq!(older[0].message_id.as_deref(), Some("a0"));
            assert!(db.search_page(query, None, 0, Some("a1"), 1).is_err());
        }
        let phrase = db.search_page("\"最少矩形数\"", None, 0, None, 1).unwrap();
        assert_eq!(phrase[0].snippet, "求最少矩形数");
        assert!(
            db.search_page("隐藏思考", None, 0, None, 1)
                .unwrap()
                .is_empty()
        );
        assert!(db.search_page("''", None, 0, None, 1).unwrap().is_empty());
    }

    #[test]
    fn paged_content_uses_the_last_matching_id_and_respects_ties_archives_and_scope() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let archived = db.create_topic("default", "100%_OK").unwrap();
        let add = |topic_id: &str, id: &str, stamp: i64| {
            let user = Message {
                id: format!("question-{id}"),
                topic_id: topic_id.to_owned(),
                ..Default::default()
            };
            let reply = Message {
                id: id.to_owned(),
                parent_id: Some(user.id.clone()),
                topic_id: topic_id.to_owned(),
                role: Role::Assistant,
                created_at: stamp,
                segments: vec![Segment::Text {
                    text: format!("{}\0📐100%_OK", "数学".repeat(100)),
                }],
                ..Default::default()
            };
            db.begin(Some(&user), &[reply]).unwrap();
        };
        add("default", "b", 50);
        add("default", "c", 40);
        add("default", "a", 50);
        add(&archived.id, "d", 60);
        db.archive_topic(&archived.id, true).unwrap();
        let ids = |rows: Vec<SearchHit>| {
            rows.into_iter()
                .map(|r| r.message_id.unwrap())
                .collect::<Vec<_>>()
        };
        let first = db.search_page("100%_ok", None, 0, None, 1).unwrap();
        assert!(first[0].snippet.ends_with("📐100%_OK"));
        assert_eq!(ids(first), ["a", "b"]);
        assert_eq!(
            ids(db.search_page("100%_ok", None, 0, Some("a"), 1).unwrap()),
            ["b", "c"]
        );
        assert_eq!(
            ids(db
                .search_page("100%_ok", Some("default"), 50, None, 5)
                .unwrap()),
            ["a", "b"]
        );
        assert!(db.search_page("100%_ok", None, 0, Some("d"), 1).is_err());
        assert!(db.search_page("其他关键词", None, 0, Some("a"), 1).is_err());
        db.archive_topic(&archived.id, false).unwrap();
        assert_eq!(
            ids(db
                .search_page("100%_ok", Some(&archived.id), 0, None, 2)
                .unwrap()),
            ["d"]
        );
        assert_eq!(
            ids(db.search_page("100%_ok", None, 0, None, 3).unwrap()),
            ["d", "a", "b", "c"]
        );
        db.delete_message("a").unwrap();
        assert!(db.search_page("100%_ok", None, 0, Some("a"), 1).is_err());
    }
}
