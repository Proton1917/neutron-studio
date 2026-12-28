//! Import selected 2.x conversations as an independent, editable tree.
use super::{DbResult, Invalid, Store, library, messages};
use crate::{
    legacy::{
        convert::{self, Catalog},
        snapshot,
    },
    settings::Settings,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Default, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub topic_id: Option<String>,
    pub assistant_id: Option<String>,
    pub imported: usize,
    pub existing: usize,
    pub messages: usize,
    pub attachments: usize,
    pub missing_attachments: usize,
    pub wal: bool,
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn iso(ms: i64) -> DbResult<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|stamp| stamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .ok_or(Invalid("旧版时间戳无效"))
}

fn existing(db: &Connection, kind: &str, id: &str) -> DbResult<Option<String>> {
    let sql = match kind {
        "assistant" => {
            "SELECT a.id FROM records r JOIN assistant a ON a.id=json_extract(r.value,'$') WHERE r.scope='legacy-import' AND r.key=?1"
        }
        "topic" => {
            "SELECT t.id FROM records r JOIN topic t ON t.id=json_extract(r.value,'$') WHERE r.scope='legacy-import' AND r.key=?1"
        }
        _ => {
            "SELECT json_extract(r.value,'$') FROM records r JOIN records l ON l.scope='library' AND l.key=?2||':'||json_extract(r.value,'$') WHERE r.scope='legacy-import' AND r.key=?1"
        }
    };
    let key = format!("{kind}:{id}");
    let mut stmt = db.prepare_cached(sql)?;
    Ok(if stmt.parameter_count() == 1 {
        stmt.query_row([key], |r| r.get(0))
    } else {
        stmt.query_row(params![key, kind], |r| r.get(0))
    }
    .optional()?)
}

fn record(db: &Connection, scope: &str, key: &str, value: &Value) -> DbResult<()> {
    db.prepare_cached("INSERT INTO records(scope,key,value) VALUES(?1,?2,?3) ON CONFLICT(scope,key) DO UPDATE SET value=excluded.value")?
        .execute(params![scope,key,serde_json::to_string(value)?])?;
    Ok(())
}

fn register(db: &Connection, kind: &str, old: &str, new: &str, meta: &Value) -> DbResult<()> {
    record(db, "legacy-import", &format!("{kind}:{old}"), &json!(new))?;
    record(db, "library", &format!("{kind}:{new}"), meta)
}

struct Import<'a> {
    src: &'a Connection,
    dst: &'a Connection,
    path: &'a Path,
    models: Catalog<'a>,
    result: ImportReport,
}

impl Import<'_> {
    fn relation(&self, kind: &str, old: &str, new: &str) -> DbResult<()> {
        let pin = self.src
            .prepare_cached("SELECT order_key,created_at,updated_at FROM pin WHERE entity_type=?1 AND entity_id=?2")?
            .query_row([kind,old], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))
            .optional()?;
        if let Some((order, created, updated)) = pin {
            let id = new_id();
            let detail = json!({
                "id": id, "entityType": kind, "entityId": new, "orderKey": order,
                "createdAt": iso(created)?, "updatedAt": iso(updated)?
            });
            record(self.dst, "library", &format!("pin:{id}"), &detail)?;
        }
        let mut tags = self.src.prepare_cached(
            "SELECT t.id,t.name,t.color,t.created_at,t.updated_at FROM entity_tag e JOIN tag t ON e.tag_id=t.id WHERE e.entity_type=?1 AND e.entity_id=?2"
        )?;
        let mut rows = tags.query([kind, old])?;
        while let Some(row) = rows.next()? {
            let original: String = row.get(0)?;
            let name: String = row.get(1)?;
            let mut tag = self.dst.prepare_cached("SELECT value FROM records WHERE scope='library' AND key GLOB 'tag:*' AND json_extract(value,'$.name')=?1 LIMIT 1")?
                .query_row([&name],|r|r.get::<_,String>(0)).optional()?
                .map(|raw|serde_json::from_str::<Value>(&raw)).transpose()?
                .unwrap_or(json!({"id":new_id(),"name":name,"color":row.get::<_,Option<String>>(2)?,
                    "createdAt":iso(row.get(3)?)?,"updatedAt":iso(row.get(4)?)?,"entities":[]}));
            let id = tag["id"]
                .as_str()
                .ok_or(Invalid("标签标识无效"))?
                .to_owned();
            tag["entities"]
                .as_array_mut()
                .ok_or(Invalid("标签资料格式错误"))?
                .push(json!({"entityType":kind,"entityId":new}));
            register(self.dst, "tag", &original, &id, &tag)?;
        }
        Ok(())
    }

    fn group(&self, old: Option<String>) -> DbResult<Option<String>> {
        let Some(key) = old else { return Ok(None) };
        if let Some(id) = existing(self.dst, "group", &key)? {
            return Ok(Some(id));
        }
        let mut query = self.src.prepare_cached("SELECT name,order_key,created_at,updated_at FROM \"group\" WHERE id=?1 AND entity_type='assistant'")?;
        let mut rows = query.query([&key])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let id = new_id();
        register(
            self.dst,
            "group",
            &key,
            &id,
            &json!({"id":id,"name":row.get::<_,String>(0)?,
            "orderKey":row.get::<_,String>(1)?,"entityType":"assistant","createdAt":iso(row.get(2)?)?,"updatedAt":iso(row.get(3)?)?}),
        )?;
        Ok(Some(id))
    }

    fn assistant(&self, old: &str, restore: bool) -> DbResult<String> {
        if let Some(id) = existing(self.dst, "assistant", old)? {
            return Ok(id);
        }
        let mut q = self.src.prepare_cached(
            "SELECT name,prompt,emoji,description,model_id,settings,created_at,updated_at,deleted_at,group_id FROM assistant WHERE id=?1"
        )?;
        let mut rows = q.query([old])?;
        let a = rows
            .next()?
            .ok_or(Invalid("找不到旧版助手，请刷新后再导入"))?;
        let id = new_id();
        let created: i64 = a.get(6)?;
        self.dst.execute(
            "INSERT INTO assistant(id,name,prompt,created_at) VALUES (?1,?2,?3,?4)",
            params![id, a.get::<_, String>(0)?, a.get::<_, String>(1)?, created],
        )?;
        let settings: Value = serde_json::from_str(&a.get::<_, String>(5)?).unwrap_or_default();
        // Tool permissions, arbitrary parameters, provider secrets and web services remain device-local.
        let mut options = json!({});
        for key in ["temperature", "topP", "maxToolCalls"] {
            if settings[key].is_number() {
                options[key] = settings[key].clone();
            }
        }
        for key in [
            "enableTemperature",
            "enableTopP",
            "streamOutput",
            "enableMaxToolCalls",
        ] {
            if settings[key].is_boolean() {
                options[key] = settings[key].clone();
            }
        }
        for key in ["reasoning_effort", "reasoning_summary", "service_tier"] {
            if settings[key].is_string() {
                options[key] = settings[key].clone();
            }
        }
        let mut meta = json!({"emoji":a.get::<_,String>(2)?,"description":a.get::<_,String>(3)?,
            "modelId":self.models.selected(a.get::<_,Option<String>>(4)?.as_deref()),
            "settings":options,"groupId":self.group(a.get(9)?)?,"updatedAt":iso(a.get(7)?)?});
        if !restore && let Some(deleted) = a.get::<_, Option<i64>>(8)? {
            meta["deletedAt"] = json!(iso(deleted)?);
        }
        register(self.dst, "assistant", old, &id, &meta)?;
        self.relation("assistant", old, &id)?;
        Ok(id)
    }

    fn tree(
        &mut self,
        old: &str,
        id: &str,
        selected: Option<&str>,
        explicit: bool,
    ) -> DbResult<Option<String>> {
        let mut stmt = self.src.prepare_cached(
            "SELECT id,parent_id,role FROM message WHERE topic_id=?1 AND deleted_at IS NULL ORDER BY created_at,rowid"
        )?;
        let mut keys = HashMap::new();
        let mut parents = HashMap::new();
        let mut head = None;
        let mut rows = stmt.query([old])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if row.get::<_, String>(2)? == "root" {
                continue;
            }
            keys.insert(key.clone(), new_id());
            parents.insert(key.clone(), row.get::<_, String>(1)?);
            head = Some(key);
        }
        // A cycle in the source would otherwise make subsequent branch traversal unbounded.
        let mut checked = HashSet::new();
        for start in keys.keys() {
            if checked.contains(start) {
                continue;
            }
            let mut current = start;
            let mut path = HashSet::new();
            while let Some(next) = parents.get(current) {
                if checked.contains(current) {
                    break;
                }
                if !path.insert(current) {
                    return Err(Invalid("旧版对话分支存在循环，已取消导入"));
                }
                current = next;
            }
            checked.extend(path);
        }
        if explicit && !selected.is_some_and(|k| keys.contains_key(k)) {
            return Err(Invalid("分支已改变，请刷新后重新选择"));
        }
        let leaf = selected
            .and_then(|key| keys.get(key))
            .or_else(|| head.as_ref().and_then(|k| keys.get(k)))
            .cloned();
        let mut stmt = self.src.prepare_cached(
            "WITH ordered(seq) AS (SELECT rowid FROM message
               WHERE topic_id=? AND deleted_at IS NULL AND role!='root' ORDER BY created_at,rowid LIMIT -1)
             SELECT m.id,m.role,m.status,m.created_at,m.message_snapshot,coalesce(nullif(u.name,''),m.model_id),
             m.siblings_group_id,m.data,m.model_id,m.stats
             FROM ordered o CROSS JOIN message m ON m.rowid=o.seq LEFT JOIN user_model u ON m.model_id=u.id"
        )?;
        let mut rows = stmt.query([old])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let (mut m, missing) = convert::decode(self.src, self.path, row, &self.models)
                .map_err(|_| Invalid("有旧版消息无法解析，未写入本次导入。请核对原话题。"))?;
            m.id = keys[&key].clone();
            m.topic_id = id.to_owned();
            m.parent_id = keys.get(&parents[&key]).cloned();
            self.result.missing_attachments += missing;
            self.result.attachments += m.attachments.len();
            self.result.messages += 1;
            messages::insert(self.dst, &m)?;
        }
        Ok(leaf)
    }

    fn run(
        mut self,
        topic: Option<&str>,
        assistant: Option<&str>,
        branch: Option<&str>,
    ) -> DbResult<ImportReport> {
        if topic.is_some() && assistant.is_some() || topic.is_none() && branch.is_some() {
            return Err(Invalid("请选择一个话题、一个助手或全部资料"));
        }
        let mut owners = HashMap::new();
        if topic.is_none() {
            let mut stmt = self.src.prepare(
                "SELECT id FROM assistant WHERE ?1 IS NULL OR id=?1 ORDER BY order_key,id",
            )?;
            let mut rows = stmt.query([assistant])?;
            while let Some(a) = rows.next()? {
                let old: String = a.get(0)?;
                let new = self.assistant(&old, assistant.is_some())?;
                if assistant.is_some() {
                    self.result.assistant_id = Some(new.clone());
                }
                owners.insert(old, new);
            }
            if assistant.is_some() && owners.is_empty() {
                return Err(Invalid("未找到原助手，请刷新"));
            }
        }
        let columns = self.src.prepare("SELECT * FROM topic LIMIT 0")?;
        let field = |col: &'static str, default: &'static str| {
            if columns.column_index(col).is_ok() {
                col
            } else {
                default
            }
        };
        let mut stmt = self.src.prepare(&format!(
            "SELECT id,name,assistant_id,active_node_id,created_at,updated_at,deleted_at,is_name_manually_edited,{},{}
             FROM topic WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR assistant_id=?2)
             ORDER BY deleted_at IS NOT NULL,10 DESC,id",
             field("model_id","NULL"),field("last_activity_at","updated_at")
        ))?;
        let mut rows = stmt.query(params![topic, assistant])?;
        while let Some(row) = rows.next()? {
            let old: String = row.get(0)?;
            let (id, owner, archived) = if let Some(id) = existing(self.dst, "topic", &old)? {
                self.result.existing += 1;
                let (owner, archived) = self.dst.query_row(
                    "SELECT assistant_id,archived FROM topic WHERE id=?1",
                    [&id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
                )?;
                (id, owner, archived)
            } else {
                let owner = if let Some(old_owner) = row.get::<_, Option<String>>(2)? {
                    match owners.get(&old_owner) {
                        Some(id) => id.clone(),
                        None => self.assistant(&old_owner, true)?,
                    }
                } else {
                    self.dst.execute("INSERT OR IGNORE INTO assistant(id,name,prompt) VALUES('__unlinked__','','')",[])?;
                    "__unlinked__".to_owned()
                };
                let id = new_id();
                let deleted = row.get::<_, Option<i64>>(6)?;
                let archived = topic.is_none() && deleted.is_some();
                let updated: i64 = row.get(5)?;
                let activity = row.get::<_, Option<i64>>(9)?.unwrap_or(updated);
                let title: String = row.get(1)?;
                self.dst.execute("INSERT INTO topic(id,assistant_id,title,archived,updated_at) VALUES(?1,?2,?3,?4,?5)",
                   params![id,owner,title,archived,activity])?;
                let active = row.get::<_, Option<String>>(3)?;
                let leaf = self.tree(&old, &id, branch.or(active.as_deref()), branch.is_some())?;
                self.dst.execute(
                    "UPDATE topic SET active_leaf_id=?1 WHERE id=?2",
                    params![leaf, id],
                )?;
                let mut meta = json!({"createdAt":iso(row.get(4)?)?,"updatedAt":iso(updated)?,
                    "isNameManuallyEdited":row.get::<_,bool>(7)?});
                if let Some(model) = row.get::<_, Option<String>>(8)? {
                    meta["modelId"] = json!(self.models.selected(Some(&model)));
                } else if owner == "__unlinked__" {
                    meta["modelId"] = json!(self.models.selected(None));
                }
                if archived {
                    meta["deletedAt"] = json!(iso(deleted.unwrap())?);
                }
                register(self.dst, "topic", &old, &id, &meta)?;
                self.relation("topic", &old, &id)?;
                self.result.imported += 1;
                (id, owner, archived)
            };
            if !archived && self.result.topic_id.is_none() {
                self.result.topic_id = Some(id);
                self.result.assistant_id = (owner != "__unlinked__").then_some(owner);
            }
        }
        if topic.is_some() && self.result.imported + self.result.existing == 0 {
            return Err(Invalid("找不到这段旧版对话，请刷新后再导入"));
        }
        if let Some(id) = &self.result.topic_id {
            library::select(self.dst, id)?;
        }
        Ok(self.result)
    }
}

impl Store {
    pub fn import_legacy(
        &self,
        path: &Path,
        scratch: &Path,
        settings: &Settings,
        topic: Option<&str>,
        assistant: Option<&str>,
        branch: Option<&str>,
    ) -> Result<ImportReport, String> {
        snapshot::with_snapshot(path, scratch, |src, wal| {
            self.write(|dst| {
                Import {
                    src,
                    dst,
                    path,
                    models: Catalog::new(settings),
                    result: ImportReport {
                        wal,
                        ..Default::default()
                    },
                }
                .run(topic, assistant, branch)
            })
        })
    }
}
