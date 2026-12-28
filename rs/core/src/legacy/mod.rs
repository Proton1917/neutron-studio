//! Separate, on-demand view of the Electron v2 chat database.
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) mod convert;
pub mod files;
pub(crate) mod snapshot;
#[cfg(test)]
mod tests;

pub const DATABASE: &str = "Data/cherrystudio.sqlite";

#[derive(Deserialize)]
struct BootPaths {
    #[serde(rename = "app.user_data_path", default)]
    paths: HashMap<PathBuf, PathBuf>,
}

pub fn locate(home: &Path, app_data: &Path) -> Result<PathBuf, String> {
    let default = app_data.join("CherryStudio").join(DATABASE);
    let file = match fs::File::open(home.join(".cherrystudio/boot-config.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(default),
        Err(_) => return Err("无法读取旧版资料路径设置。".into()),
    };
    let boot: BootPaths =
        serde_json::from_reader(file).map_err(|_| "旧版资料路径设置格式异常。")?;
    for name in ["Neutron Studio", "CherryStudio Personal"] {
        // Renaming the outer .app bundle leaves its executable name unchanged.
        let executable = Path::new("Contents/MacOS").join(name);
        let preferred = Path::new("/Applications")
            .join(format!("{name}.app"))
            .join(&executable);
        let mut candidates = boot.paths.iter().filter(|(exe, dir)| {
            exe.is_absolute() && exe.ends_with(&executable) && dir.is_absolute() && dir.is_dir()
        });
        let Some((_, first)) = candidates.next() else {
            continue;
        };
        if candidates.any(|(_, dir)| dir != first) {
            return boot
                .paths
                .get(&preferred)
                .filter(|p| p.is_absolute() && p.is_dir())
                .map(|dir| dir.join(DATABASE))
                .ok_or_else(|| "旧版存在多个资料目录，无法确定当前目录。".into());
        }
        return Ok(first.join(DATABASE));
    }
    Ok(default)
}

#[derive(Serialize)]
pub struct Snapshot<T> {
    pub wal: bool,
    pub data: T,
}

fn read<T>(
    path: &Path,
    query: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Result<Snapshot<T>, String> {
    const BUSY: &str = "旧版资料正在更新。请稍后刷新，或退出旧版后重试。";
    const INVALID: &str = "旧版资料无法读取。请退出旧版后刷新，并确认资料为 2.x 格式。";
    let stamp = || {
        let meta = fs::metadata(path).map_err(|_| "未找到旧版资料库，或没有读取权限。")?;
        if !meta.is_file() {
            return Err(INVALID);
        }
        if path.with_extension("sqlite-journal").exists() {
            return Err(BUSY);
        }
        Ok((meta.len(), meta.modified().map_err(|_| INVALID)?))
    };
    let before = stamp()?;
    // mode=ro alone may create or modify -shm. immutable reads only checkpointed pages.
    let mut uri = reqwest::Url::from_file_path(path).map_err(|_| INVALID)?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(uri.as_str(), flags).map_err(|_| INVALID)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")
        .map_err(|_| INVALID)?;
    let data = query(&db).map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => "找不到这段旧版对话，请刷新后重新选择话题。",
        _ => INVALID,
    })?;
    if before != stamp()? {
        return Err(BUSY.into());
    }
    let wal = path
        .with_extension("sqlite-wal")
        .metadata()
        .is_ok_and(|m| m.len() > 0);
    Ok(Snapshot { wal, data })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    id: String,
    name: String,
    archived: bool,
    model_id: Option<String>,
    model_name: Option<String>,
    assistant_id: Option<String>,
}

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        name: row.get(1)?,
        archived: row.get(2)?,
        model_id: row.get(3)?,
        model_name: row.get(5)?,
        assistant_id: row.get(4)?,
    })
}

pub fn assistants(path: &Path) -> Result<Snapshot<Vec<Entry>>, String> {
    read(path, |db| {
        db.prepare(
            "SELECT a.id,a.name,a.deleted_at IS NOT NULL,a.model_id,NULL,m.name
             FROM assistant a LEFT JOIN user_model m ON m.id=a.model_id
             ORDER BY a.deleted_at IS NOT NULL,a.order_key,a.id",
        )?
        .query_map([], entry)?
        .collect()
    })
}

pub fn topics(path: &Path) -> Result<Snapshot<Vec<Entry>>, String> {
    read(path, |db| {
        // topic.model_id arrived in migration 0047. Earlier v2 profiles remain readable.
        let table = db.prepare("SELECT * FROM topic LIMIT 0")?;
        let model = if table.column_index("model_id").is_ok() {
            "t.model_id"
        } else {
            "NULL"
        };
        let order = if table.column_index("last_activity_at").is_ok() {
            "last_activity_at"
        } else {
            "updated_at"
        };
        db.prepare(&format!(
            "SELECT t.id,t.name,t.deleted_at IS NOT NULL,{model},t.assistant_id,m.name
             FROM topic t LEFT JOIN user_model m ON m.id={model} ORDER BY t.{order} DESC,t.id"
        ))?
        .query_map([], entry)?
        .collect()
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    active: Option<String>,
    selected: Option<String>,
    branches: Vec<Branch>,
    messages: Vec<Message>,
    total: usize,
    pages: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Branch {
    id: String,
    created_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    role: String,
    status: String,
    created_at: i64,
    model: Option<String>,
    model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pro_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_tokens: Option<ThinkingTokens>,
    author: Option<String>,
    group: i64,
    parts: Vec<Part>,
}

#[derive(Serialize)]
struct ThinkingTokens {
    count: u64,
    estimated: bool,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Part {
    Text {
        text: String,
    },
    Thinking {
        text: String,
        summary: bool,
        #[serde(rename = "thinkingMs", skip_serializing_if = "Option::is_none")]
        thinking_ms: Option<f64>,
    },
    Attachment {
        name: String,
        index: usize,
    },
    Note {
        label: String,
        text: String,
    },
    Tool {
        name: String,
        server: Option<String>,
        wire: Option<String>,
        reason: Option<String>,
        id: String,
        state: String,
        input: Option<String>,
        output: Option<String>,
        error: Option<String>,
    },
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|v| !v.is_empty()).map(str::to_owned)
}

fn formatted(v: &Value) -> String {
    text(v).unwrap_or_else(|| v.to_string())
}

fn tool(p: &Value, kind: &str) -> Part {
    let output = &p["output"];
    let metadata = [
        &output["metadata"],
        &p["toolMetadata"]["cherry"]["tool"],
        &p["callProviderMetadata"]["cherry"]["tool"],
        &p["resultProviderMetadata"]["cherry"]["tool"],
        &p["providerMetadata"]["cherry"]["tool"],
    ];
    let field = |key: &str| metadata.iter().find_map(|v| text(&v[key]));
    let wire = text(&p["toolName"])
        .or_else(|| text(&p["providerMetadata"]["cherry"]["toolName"]))
        .or_else(|| kind.strip_prefix("tool-").map(str::to_owned));
    let name = field("name")
        .or_else(|| wire.clone())
        .unwrap_or_else(|| "未知工具".into());
    let state = match p["state"].as_str().unwrap_or_default() {
        "approval-responded" if p["approval"]["approved"] == false => "output-denied",
        "output-available" if p["preliminary"] == true => "preliminary",
        "output-available" if output["isError"] == true || output["content"]["isError"] == true => {
            "output-error"
        }
        state => state,
    };
    Part::Tool {
        wire: wire.filter(|s| *s != name),
        name,
        server: field("serverName"),
        reason: text(&p["approval"]["reason"]),
        id: text(&p["toolCallId"]).unwrap_or_default(),
        state: state.to_owned(),
        input: p
            .get("input")
            .filter(|v| !v.is_null())
            .or_else(|| p.get("rawInput"))
            .map(formatted),
        output: p.get("output").map(formatted),
        error: text(&p["errorText"]),
    }
}

fn part(index: usize, p: &Value, stats: &Value) -> Option<Part> {
    let kind = p["type"].as_str().unwrap_or_default();
    let data = &p["data"];
    let note = |label: &str, text: Option<String>| Part::Note {
        label: label.to_owned(),
        text: text.unwrap_or_default(),
    };
    Some(match kind {
        "step-start" | "data-knowledge-scope" => return None,
        "reasoning" => {
            let cherry = &p["providerMetadata"]["cherry"];
            Part::Thinking {
                text: text(&p["text"])?,
                summary: cherry["reasoningKind"] == "summary",
                thinking_ms: cherry["thinkingMs"]
                    .as_f64()
                    .or_else(|| stats["timeThinkingMs"].as_f64())
                    .filter(|ms| *ms >= 0.0),
            }
        }
        "text" => Part::Text {
            text: text(&p["text"])?,
        },
        "file" => Part::Attachment {
            name: files::display_name(p).to_owned(),
            index,
        },
        "data-clear" => note("上下文已清空", None),
        "source-url" | "source-document" => {
            note("引用", text(&p["title"]).or_else(|| text(&p["url"])))
        }
        "data-code" => note("代码", text(&data["content"])),
        "data-translation" => note("翻译", text(&data["content"])),
        "data-compact" => note(
            "上下文摘要",
            text(&data["compactedContent"]).or_else(|| text(&data["content"])),
        ),
        "data-error" => note("错误", text(&data["message"])),
        _ if kind == "dynamic-tool" || kind.starts_with("tool-") => tool(p, kind),
        _ => note("未支持的消息段", Some(kind.to_owned())),
    })
}

fn message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let data =
        serde_json::from_slice(row.get_ref(7)?.as_bytes().map_err(rusqlite::Error::from)?).ok();
    project_message(row, data.as_ref(), &statistics(row)?)
}

fn statistics(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(row
        .get::<_, Option<String>>(9)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

fn project_message(
    row: &rusqlite::Row<'_>,
    data: Option<&Value>,
    stats: &Value,
) -> rusqlite::Result<Message> {
    let snapshot: Value = row
        .get::<_, Option<String>>(4)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let model = text(&snapshot["model"]["name"])
        .or_else(|| text(&snapshot["model"]["id"]))
        .or_else(|| text(&snapshot["nativeModel"]["name"]))
        .or_else(|| text(&snapshot["nativeModel"]["id"]))
        .or(row.get(5)?);
    let role: String = row.get(1)?;
    let model_id = row.get::<_, Option<String>>(8)?.or_else(|| {
        let m = &snapshot["model"];
        Some(format!(
            "{}::{}",
            m["provider"].as_str()?,
            m["id"].as_str()?
        ))
    });
    let mut pro_mode = None;
    let mut thinking_tokens = None;
    let parts = match data {
        Some(v) => {
            let parts = v["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
            let summary = parts.iter().any(|p| {
                p["type"] == "reasoning"
                    && p["providerMetadata"]["cherry"]["reasoningKind"] == "summary"
            });
            if role == "assistant" {
                let selected = model_id
                    .as_ref()
                    .is_some_and(|id| v["turnOptions"]["proModeModelId"] == *id);
                pro_mode = v["proMode"]
                    .as_bool()
                    .or((summary || selected).then_some(true));
                if parts.iter().any(|p| p["type"] == "reasoning") {
                    let saved = &v["thinkingTokens"];
                    thinking_tokens = match (saved["count"].as_u64(), saved["estimated"].as_bool())
                    {
                        (Some(count), Some(estimated)) => Some(ThinkingTokens { count, estimated }),
                        _ => stats["outputTokenDetails"]["reasoningTokens"]
                            .as_u64()
                            .map(|count| ThinkingTokens {
                                count,
                                estimated: false,
                            }),
                    };
                }
            }
            parts
                .iter()
                .enumerate()
                .filter_map(|(index, p)| part(index, p, stats))
                .filter(|p| !summary || !matches!(p, Part::Thinking { summary: false, .. }))
                .collect()
        }
        None => vec![Part::Note {
            label: "消息格式异常".into(),
            text: String::new(),
        }],
    };
    Ok(Message {
        id: row.get(0)?,
        role,
        model_id,
        pro_mode,
        thinking_tokens,
        status: row.get(2)?,
        created_at: row.get(3)?,
        model,
        author: text(&snapshot["name"]),
        group: row.get(6)?,
        parts,
    })
}

const PAGE_SIZE: usize = 40;

pub fn messages(
    path: &Path,
    topic_id: &str,
    branch_id: Option<&str>,
    page: u32,
) -> Result<Snapshot<Thread>, String> {
    read(path, |db| {
        let active: Option<String> = db.query_row(
            "SELECT active_node_id FROM topic WHERE id=?",
            [topic_id],
            |r| r.get(0),
        )?;
        // Read only edges for other branches. File URLs and protocol checkpoints stay out of IPC.
        let mut stmt = db.prepare(
            "SELECT id,parent_id,created_at FROM message
            WHERE topic_id=? AND deleted_at IS NULL AND role!='root'",
        )?;
        let mut parents = HashMap::new();
        let mut nodes = Vec::new();
        let mut rows = stmt.query([topic_id])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            parents.insert(id.clone(), row.get::<_, String>(1)?);
            nodes.push(Branch {
                id,
                created_at: row.get(2)?,
            });
        }
        let internal: HashSet<_> = parents.values().map(String::as_str).collect();
        nodes.retain(|b| !internal.contains(b.id.as_str()) || active.as_ref() == Some(&b.id));
        nodes.sort_unstable_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        let selected = branch_id
            .map(str::to_owned)
            .or_else(|| active.clone().filter(|id| parents.contains_key(id)))
            .or_else(|| nodes.last().map(|b| b.id.clone()));
        if selected
            .as_ref()
            .is_some_and(|id| !nodes.iter().any(|n| &n.id == id))
            || (nodes.is_empty() && !parents.is_empty())
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let mut ids = Vec::new();
        let mut cursor = selected.as_deref();
        while let Some(id) = cursor {
            let Some(parent) = parents.get(id) else { break };
            if ids.len() >= parents.len() {
                return Err(rusqlite::Error::InvalidQuery);
            }
            ids.push(id);
            cursor = Some(parent);
        }
        // Empty successful user leaves reserve branches. They have no transcript entry.
        let ids = if let Some(id) = ids.first()
            && !internal.contains(*id)
            && db.query_row(
                "SELECT CASE WHEN role='user' AND status='success' AND json_valid(data)
                    THEN coalesce(json_array_length(data,'$.parts'),0)=0 ELSE 0 END
                 FROM message WHERE id=? AND topic_id=?",
                [*id, topic_id],
                |r| r.get::<_, bool>(0),
            )? {
            &ids[1..]
        } else {
            &ids[..]
        };
        let pages = ids.len().div_ceil(PAGE_SIZE);
        if page > 0 && page as usize >= pages {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let mut stmt = db.prepare(
            "SELECT m.id,m.role,m.status,m.created_at,m.message_snapshot,
                    coalesce(nullif(u.name,''),m.model_id),m.siblings_group_id,m.data,m.model_id,m.stats
             FROM message m LEFT JOIN user_model u ON u.id=m.model_id
             WHERE m.id=? AND m.topic_id=?",
        )?;
        let messages = ids
            .iter()
            .skip(page as usize * PAGE_SIZE)
            .take(PAGE_SIZE)
            .rev()
            .map(|id| stmt.query_row([*id, topic_id], message))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Thread {
            total: ids.len(),
            pages,
            branches: nodes,
            messages,
            selected,
            active,
        })
    })
}
