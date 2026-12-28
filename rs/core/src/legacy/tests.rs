use super::*;
use uuid::Uuid;

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("资料 #?% {}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("Data")).unwrap();
        Self(dir)
    }

    fn database(&self) -> Connection {
        let db = Connection::open(self.0.join(DATABASE)).unwrap();
        // Replay Drizzle's SQL in journal order with the same foreign-key boundary as Electron.
        let migrations =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/sqlite-drizzle");
        let journal: Value = serde_json::from_str(include_str!(
            "../../../../migrations/sqlite-drizzle/meta/_journal.json"
        ))
        .unwrap();
        db.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=OFF; BEGIN;")
            .unwrap();
        for entry in journal["entries"].as_array().unwrap() {
            let tag = entry["tag"].as_str().unwrap();
            let sql = fs::read_to_string(migrations.join(format!("{tag}.sql"))).unwrap();
            db.execute_batch(&sql)
                .unwrap_or_else(|e| panic!("{tag}: {e}"));
        }
        db.execute_batch("COMMIT; PRAGMA foreign_keys=ON;").unwrap();
        db.execute_batch(include_str!("fixture.sql")).unwrap();
        db
    }

    fn files(&self) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let mut entries = fs::read_dir(self.0.join("Data"))
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let m = e.metadata().unwrap();
                (e.path(), m.len(), m.modified().unwrap())
            })
            .collect::<Vec<_>>();
        entries.sort();
        entries
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn restores_active_branch_and_old_model_without_loading_attachments() {
    let profile = Profile::new();
    let path = profile.0.join(DATABASE);
    drop(profile.database());
    let before = profile.files();
    let a = assistants(&path).unwrap();
    assert_eq!(a.data[0].name, "数学家");
    let t = topics(&path).unwrap().data;
    assert_eq!(t[0].assistant_id.as_deref(), Some("assistant"));
    assert!(t[1].archived && t[1].assistant_id.is_none());
    let thread = messages(&path, "topic", None, 0).unwrap().data;
    assert_eq!(thread.branches.len(), 2);
    assert_eq!(thread.total, 2);
    let answer = &thread.messages[1];
    assert_eq!(answer.model.as_deref(), Some("旧模型"));
    assert!(
        matches!(&answer.parts[..], [Part::Thinking{..},Part::Tool{id,name,input:Some(input),output:Some(output),..},Part::Text{..}]
        if id=="call-1" && name=="python" && input.contains("print(7)") && output.contains("stdout"))
    );
    assert!(!serde_json::to_string(&thread).unwrap().contains("file:///"));
    let other = messages(&path, "topic", Some("more"), 0).unwrap().data;
    assert_eq!(other.total, 3);
    assert!(
        matches!(&other.messages[1].parts[..], [Part::Tool{id,name,error:Some(e),..}] if id=="call-2" && name=="python" && e=="已取消")
    );
    assert!(messages(&path, "orphan", Some("more"), 0).is_err());
    assert_eq!(profile.files(), before);
}

#[test]
fn only_reads_checkpointed_pages_and_never_touches_sidecars() {
    let profile = Profile::new();
    let path = profile.0.join(DATABASE);
    let db = profile.database();
    db.execute_batch("PRAGMA journal_mode=WAL; UPDATE assistant SET name='已更新';")
        .unwrap();
    let before = profile.files();
    assert_eq!(before.len(), 3);
    let a = assistants(&path).unwrap();
    assert!(a.wal);
    assert_eq!(a.data[0].name, "数学家");
    assert!(topics(&path).unwrap().wal);
    assert!(messages(&path, "topic", None, 0).unwrap().wal);
    read(&path, |db| {
        assert!(db.is_readonly(rusqlite::MAIN_DB)?);
        assert!(db.execute("DELETE FROM assistant", []).is_err());
        Ok(())
    })
    .unwrap();
    assert_eq!(profile.files(), before);
    drop(db);
    let before = profile.files();
    assert_eq!(assistants(&path).unwrap().data[0].name, "已更新");
    assert_eq!(profile.files(), before);
}

#[test]
fn leaves_rollback_journals_and_uncommitted_changes_alone() {
    let p = Profile::new();
    let path = p.0.join(DATABASE);
    let db = p.database();
    db.execute_batch(
        "PRAGMA journal_mode=DELETE; BEGIN IMMEDIATE; UPDATE assistant SET name='未提交';",
    )
    .unwrap();
    let before = p.files();
    assert!(path.with_extension("sqlite-journal").is_file());
    assert!(assistants(&path).is_err());
    assert!(topics(&path).is_err());
    assert!(messages(&path, "topic", None, 0).is_err());
    assert_eq!(p.files(), before);
    db.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(assistants(&path).unwrap().data[0].name, "数学家");
}

#[test]
fn custom_boot_location_missing_and_invalid_files_are_safe() {
    let p = Profile::new();
    let path = p.0.join(DATABASE);
    assert_eq!(
        locate(&p.0, &p.0).unwrap(),
        p.0.join("CherryStudio").join(DATABASE)
    );
    fs::create_dir(p.0.join(".cherrystudio")).unwrap();
    let boot = serde_json::json!({"app.user_data_path":{"/Applications/Neutron Studio.app/Contents/MacOS/Neutron Studio":p.0}});
    fs::write(p.0.join(".cherrystudio/boot-config.json"), boot.to_string()).unwrap();
    assert_eq!(locate(&p.0, &p.0).unwrap(), path);
    assert!(assistants(&path).is_err());
    assert!(!path.exists());
    fs::write(&path, "invalid").unwrap();
    let before = p.files();
    assert!(topics(&path).is_err());
    assert_eq!(p.files(), before);
}

#[test]
fn old_personal_and_renamed_bundles_resolve_custom_profiles_without_guessing() {
    let p = Profile::new();
    fs::create_dir(p.0.join(".cherrystudio")).unwrap();
    let config = p.0.join(".cherrystudio/boot-config.json");
    let path = p.0.join(DATABASE);
    for exe in [
        "/Applications/CherryStudio Personal.app/Contents/MacOS/CherryStudio Personal",
        "/Applications/研究版.app/Contents/MacOS/Neutron Studio",
    ] {
        let boot = serde_json::json!({"app.user_data_path":{(exe): p.0}});
        fs::write(&config, boot.to_string()).unwrap();
        assert_eq!(locate(&p.0, &p.0).unwrap(), path);
    }
    let second = Profile::new();
    let mut boot = serde_json::json!({"app.user_data_path":{
        "/A/Neutron Studio.app/Contents/MacOS/Neutron Studio": p.0,
        "/B/Neutron Studio.app/Contents/MacOS/Neutron Studio": second.0
    }});
    fs::write(&config, boot.to_string()).unwrap();
    assert!(locate(&p.0, &p.0).is_err());
    boot["app.user_data_path"]["/Applications/Neutron Studio.app/Contents/MacOS/Neutron Studio"] =
        serde_json::json!(p.0);
    fs::write(&config, boot.to_string()).unwrap();
    assert_eq!(locate(&p.0, &p.0).unwrap(), path);
}

#[test]
fn preserves_snapshot_before_falling_back_to_legacy_display_names() {
    let p = Profile::new();
    let db = p.database();
    db.execute_batch(r#"
        INSERT INTO user_provider(provider_id,name,order_key,created_at,updated_at)
        VALUES ('example','样本服务','a0',1,1);
        INSERT INTO user_model(id,provider_id,model_id,preset_model_id,name,order_key,created_at,updated_at)
        VALUES ('example::old','example','old','old','改名后的模型','a0',1,1);
        UPDATE message SET model_id='example::old' WHERE role='assistant';
        UPDATE assistant SET model_id='example::old';
        UPDATE topic SET model_id='example::old' WHERE id='topic';
        INSERT INTO message(id,parent_id,role,topic_id,data,status,created_at,updated_at,message_snapshot)
        VALUES ('native','more','assistant','topic','{"parts":[{"type":"text","text":"答复"}]}','success',7,7,
                '{"name":"历史作者","nativeModel":{"name":"早期原生模型","id":"v1"}}');
    "#).unwrap();
    drop(db);
    let path = p.0.join(DATABASE);
    let before = p.files();
    let active = messages(&path, "topic", None, 0).unwrap().data;
    assert_eq!(active.messages[1].model.as_deref(), Some("旧模型"));
    assert_eq!(
        assistants(&path).unwrap().data[0].model_name.as_deref(),
        Some("改名后的模型")
    );
    assert_eq!(
        topics(&path).unwrap().data[0].model_name.as_deref(),
        Some("改名后的模型")
    );
    let branch = messages(&path, "topic", Some("native"), 0).unwrap().data;
    assert_eq!(branch.messages[1].model.as_deref(), Some("改名后的模型"));
    assert_eq!(branch.messages[3].model.as_deref(), Some("早期原生模型"));
    assert_eq!(p.files(), before);
}

#[test]
fn exposes_mcp_approval_and_tool_result_state_without_transport_metadata() {
    let p = Profile::new();
    let db = p.database();
    db.execute_batch(r#"UPDATE message SET data='{"parts":[
        {"type":"dynamic-tool","toolName":"mcp__lab__python","toolCallId":"denied",
         "callProviderMetadata":{"cherry":{"tool":{"name":"python","serverName":"实验室"}},"unused":"omit-this"},
         "state":"approval-responded","approval":{"id":"decision-1","approved":false,"reason":"未获准运行"},
         "input":null,"rawInput":"print(7)"},
        {"type":"tool-python","toolCallId":"partial","state":"output-available","preliminary":true,"output":"计算中"},
        {"type":"tool-python","toolCallId":"failed","state":"output-available","output":{"isError":true,
         "content":[{"type":"text","text":"计算异常"}]}}
    ]}' WHERE id='answer'"#).unwrap();
    drop(db);
    let thread = messages(&p.0.join(DATABASE), "topic", None, 0)
        .unwrap()
        .data;
    let parts = serde_json::to_value(&thread.messages[1].parts).unwrap();
    assert_eq!(parts[0]["name"], "python");
    assert_eq!(parts[0]["server"], "实验室");
    assert_eq!(parts[0]["input"], "print(7)");
    assert_eq!(parts[0]["state"], "output-denied");
    assert_eq!(parts[0]["reason"], "未获准运行");
    assert_eq!(parts[1]["state"], "preliminary");
    assert_eq!(parts[2]["state"], "output-error");
    assert!(parts[2]["output"].as_str().unwrap().contains("计算异常"));
    assert!(!parts.to_string().contains("omit-this"));
}

#[test]
fn long_branch_pages_preserve_order_without_virtual_root() {
    let p = Profile::new();
    let path = p.0.join(DATABASE);
    let db = p.database();
    db.execute_batch(
        r#"
        WITH RECURSIVE steps(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM steps WHERE i<10000)
        INSERT INTO message(id,parent_id,role,topic_id,data,status,created_at,updated_at)
        SELECT 'reply-'||i, CASE i WHEN 1 THEN 'more' ELSE 'reply-'||(i-1) END,
          CASE WHEN i=1 THEN 'system' WHEN i%2=1 THEN 'user' ELSE 'assistant' END,'topic',
          '{"parts":[{"type":"text","text":"你好"}]}','success',10,10 FROM steps;
        INSERT INTO message(id,parent_id,role,topic_id,data,status,created_at,updated_at)
        VALUES ('reserved','reply-10000','user','topic','{"parts":[]}','success',11,11),
               ('reserved-2','reply-10000','user','topic','{}','success',11,11);
        UPDATE topic SET active_node_id='reserved' WHERE id='topic';
    "#,
    )
    .unwrap();
    drop(db);
    let before = p.files();
    let recent = messages(&path, "topic", None, 0).unwrap().data;
    assert_eq!(recent.total, 10003);
    assert_eq!(recent.pages, 251);
    assert_eq!(recent.selected.as_deref(), Some("reserved"));
    assert_eq!(recent.branches.len(), 3);
    assert_eq!(recent.messages.len(), PAGE_SIZE);
    assert_eq!(recent.messages[0].id, "reply-9961");
    assert_eq!(recent.messages.last().unwrap().id, "reply-10000");
    let middle = messages(&path, "topic", Some("reserved-2"), 125)
        .unwrap()
        .data;
    assert_eq!(middle.messages[0].id, "reply-4961");
    assert_eq!(middle.messages.last().unwrap().id, "reply-5000");
    let early = messages(&path, "topic", Some("reserved"), 250)
        .unwrap()
        .data;
    assert_eq!(early.messages.len(), 3);
    assert_eq!(early.messages[0].id, "question");
    assert_eq!(early.messages[2].id, "more");
    assert!(messages(&path, "topic", Some("reserved"), 251).is_err());
    assert_eq!(p.files(), before);
}

#[test]
fn initial_v2_schema_and_damaged_messages_do_not_need_a_migration() {
    let p = Profile::new();
    let path = p.0.join(DATABASE);
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!(
        "../../../../migrations/sqlite-drizzle/0000_orange_jasper_sitwell.sql"
    ))
    .unwrap();
    db.execute_batch("INSERT INTO topic(id,name,order_key,created_at,updated_at) VALUES('old','第一版','a0',1,1);
        INSERT INTO message(id,parent_id,role,topic_id,data,status,created_at,updated_at)
        VALUES('root',NULL,'root','old','{}','success',1,1),
              ('q','root','user','old','{','success',2,2),
              ('a','q','assistant','old','{\"parts\":[{\"type\":\"text\",\"text\":\"完整消息\"}]}','success',3,3);").unwrap();
    drop(db);
    let before = p.files();
    let entries = topics(&path).unwrap().data;
    assert_eq!(entries[0].name, "第一版");
    assert!(entries[0].model_id.is_none());
    let thread = messages(&path, "old", None, 0).unwrap().data;
    assert!(
        matches!(&thread.messages[0].parts[..], [Part::Note{label,..}] if label=="消息格式异常")
    );
    assert!(matches!(&thread.messages[1].parts[..], [Part::Text{text}] if text=="完整消息"));
    assert_eq!(p.files(), before);
}

#[test]
fn pro_history_keeps_the_public_summary_and_saved_measurements_only() {
    use serde_json::json;
    let p = Profile::new();
    let db = p.database();
    let summary = "**核对素数定义**\n\n素数恰有两个正因数。\n\n**核实反例**\n\n$2$ 是偶素数。";
    let data = json!({
        "proMode": true, "thinkingTokens":{"count":25,"estimated":false},
        "privateState":"private-coordinator",
        "parts":[
            {"type":"step-start"},
            {"type":"reasoning","text":"private-route"},
            {"type":"reasoning","text":summary, "state":"done",
                "providerMetadata":{"cherry":{"reasoningKind":"summary","thinkingMs":4040,"startedAt":12345},
                    "unused":"private-routing"}},
            {"type":"text","text":"并非如此。"}
        ]
    });
    let stats = json!({"outputTokenDetails":{"reasoningTokens":35},"timeThinkingMs":11000});
    db.execute(
        "UPDATE message SET data=?1,stats=?2 WHERE id='answer'",
        [data.to_string(), stats.to_string()],
    )
    .unwrap();
    let prior = json!({"parts":[{"type":"reasoning","text":"**核对**\n\n已核实。",
        "providerMetadata":{"cherry":{"reasoningKind":"summary"}}}]});
    db.execute(
        "UPDATE message SET data=?1,stats=?2 WHERE id='alternative'",
        [prior.to_string(), stats.to_string()],
    )
    .unwrap();
    drop(db);
    let before = p.files();
    let read = |branch| {
        serde_json::to_value(
            messages(&p.0.join(DATABASE), "topic", branch, 0)
                .unwrap()
                .data,
        )
        .unwrap()
    };
    let result = read(None);
    let answer = &result["messages"][1];
    assert_eq!(answer["proMode"], true);
    assert_eq!(answer["thinkingTokens"], data["thinkingTokens"]);
    assert_eq!(answer["parts"].as_array().unwrap().len(), 2);
    let section = &answer["parts"][0];
    assert_eq!(section["text"], summary);
    assert_eq!(section["thinkingMs"].as_f64(), Some(4040.));
    assert!(!result.to_string().contains("private-"));
    assert!(section.get("startedAt").is_none());
    let alternative = read(Some("more"));
    let earlier = &alternative["messages"][1];
    assert_eq!(earlier["proMode"], true);
    assert_eq!(
        earlier["thinkingTokens"],
        json!({"count":35,"estimated":false})
    );
    assert_eq!(earlier["parts"][0]["thinkingMs"].as_f64(), Some(11000.));
    assert_eq!(p.files(), before);
}

#[test]
fn editable_import_preserves_log_branches_attachments_and_local_progress() {
    use crate::{
        model::{Message as Row, Role, Segment, ToolStatus},
        settings::Settings,
        store::Store,
    };
    use serde_json::json;
    let p = Profile::new();
    let path = p.0.join(DATABASE);
    let db = p.database();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        INSERT INTO pin(id,entity_type,entity_id,order_key,created_at,updated_at)
        VALUES('pin1','topic','topic','a0',1,1);
        INSERT INTO tag(id,name,color,created_at,updated_at) VALUES('tag1','组合数学','#224433',1,1);
        INSERT INTO entity_tag(entity_type,entity_id,tag_id,created_at,updated_at) VALUES('topic','topic','tag1',1,1);
        UPDATE topic SET name='已提交的日志标题' WHERE id='topic';
        UPDATE assistant SET prompt='核实结论',settings='{\"enableTemperature\":true,\"temperature\":0.3,\"mcpMode\":\"auto\",\"apiKey\":\"private\"}';
    ").unwrap();
    let file = Uuid::new_v4().to_string();
    let filename = "排列.txt";
    let data = "5! = 120";
    fs::create_dir(p.0.join("Data/Files")).unwrap();
    fs::write(p.0.join(format!("Data/Files/{file}.txt")), data).unwrap();
    db.execute(
        "INSERT INTO file_entry(id,origin,name,ext,size,cleanup_policy,created_at,updated_at)
        VALUES(?1,'internal','排列','txt',?2,'delete_when_unreferenced',1,1)",
        (&file, data.len() as i64),
    )
    .unwrap();
    db.execute(
        "INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
        VALUES(?1,?2,'question','attachment',1,1)",
        (Uuid::new_v4().to_string(), &file),
    )
    .unwrap();
    let question = json!({"parts":[{"type":"text","text":"矩形覆盖最少几个？"},{"type":"file","filename":filename,"mediaType":"text/plain","providerMetadata":{"cherry":{"fileEntryId":file}}}]});
    db.execute(
        "UPDATE message SET data=?1 WHERE id='question'",
        [question.to_string()],
    )
    .unwrap();
    let before = p.files();
    let dest = p.0.join("neutron.sqlite3");
    let settings = Settings::default();
    let store = Store::open(&dest).unwrap();
    let initial = store
        .library_index(None, None, None, false)
        .unwrap()
        .revision;
    let imported = store
        .import_legacy(&path, &p.0, &settings, Some("topic"), None, Some("answer"))
        .unwrap();
    assert!(imported.wal);
    assert_eq!(
        (
            imported.imported,
            imported.messages,
            imported.attachments,
            imported.missing_attachments
        ),
        (1, 4, 1, 0)
    );
    let id = imported.topic_id.unwrap();
    let branch = store.topic(&id).unwrap();
    assert_eq!(branch.title, "已提交的日志标题");
    let author = store.assistant(&branch.assistant_id).unwrap();
    assert_eq!(author.prompt, "核实结论");
    let catalog = store
        .library_index(None, None, Some(initial), false)
        .unwrap();
    assert!(!catalog.unchanged);
    assert!(catalog.revision > initial);
    assert!(catalog.records.keys().any(|key| key.starts_with("pin:")));
    assert!(catalog.records.keys().any(|key| key.starts_with("tag:")));
    let meta = &catalog.records[&format!("assistant:{}", author.id)];
    assert_eq!(meta["settings"]["temperature"], 0.3);
    assert!(meta["settings"]["mcpMode"].is_null());
    assert!(!meta.to_string().contains("private"));
    let answer = branch.active_leaf_id.as_deref().unwrap();
    let rows = store.path(answer).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].attachments[0].data, data);
    assert_eq!(rows[1].model.as_ref().unwrap().name, "旧模型");
    assert!(
        matches!(&rows[1].segments[1],Segment::Tool{status:ToolStatus::Success,call,result:Some(content),..} if call.id=="call-1" && content.contains('7'))
    );
    let follow = Row {
        id: Uuid::new_v4().to_string(),
        topic_id: id.clone(),
        role: Role::User,
        created_at: 37,
        parent_id: Some(answer.into()),
        segments: vec![Segment::Text {
            text: "详细解释".into(),
        }],
        ..Default::default()
    };
    let reply = Row {
        id: Uuid::new_v4().to_string(),
        topic_id: id.clone(),
        role: Role::Assistant,
        created_at: 38,
        parent_id: Some(follow.id.clone()),
        segments: vec![Segment::Text {
            text: "追加正文".into(),
        }],
        ..Default::default()
    };
    store
        .begin(Some(&follow), std::slice::from_ref(&reply))
        .unwrap();
    let ctx = store.history(&follow.id, &settings.models[0]).unwrap();
    assert_eq!(ctx.len(), 3);
    assert_eq!(ctx[0].attachments[0].name, filename);
    assert_eq!(ctx[1].text, "最少需要 $7$ 个。");
    assert!(ctx[1].calls.is_empty());
    drop(store);
    let store = Store::open(&dest).unwrap();
    let bulk = store
        .import_legacy(&path, &p.0, &settings, None, None, None)
        .unwrap();
    assert_eq!((bulk.imported, bulk.existing), (1, 1));
    assert_eq!(bulk.topic_id.as_ref(), Some(&id));
    assert_eq!(
        store.topic(&id).unwrap().active_leaf_id,
        Some(reply.id.clone())
    );
    assert_eq!(store.messages(&id).unwrap().len(), 6);
    assert_eq!(store.path(&reply.id).unwrap().len(), 4);
    let archived = store
        .topics()
        .unwrap()
        .into_iter()
        .filter(|t| t.archived)
        .count();
    assert_eq!(archived, 1);
    assert_eq!(before, p.files());
    assert!(!fs::read_dir(&p.0).unwrap().any(|item| {
        item.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".legacy-")
    }));
}

#[test]
fn picks_the_requested_branch_rolls_back_invalid_imports_and_never_runs_tools() {
    use crate::{
        model::{Segment, ToolStatus},
        settings::Settings,
        store::Store,
    };
    let p = Profile::new();
    let db = p.database();
    let path = p.0.join(DATABASE);
    let store = Store::open(Path::new(":memory:")).unwrap();
    let settings = Settings::default();
    let read = |branch| store.import_legacy(&path, &p.0, &settings, Some("topic"), None, branch);
    assert!(read(Some("unrelated-id")).is_err());
    assert_eq!(store.assistants().unwrap().len(), 1);
    assert!(store.records("legacy-import").unwrap().is_empty());
    db.execute(
        "UPDATE message SET parent_id='more' WHERE id='question'",
        [],
    )
    .unwrap();
    assert!(read(None).is_err());
    assert_eq!(store.topics().unwrap().len(), 1);
    db.execute(
        "UPDATE message SET parent_id='root' WHERE id='question'",
        [],
    )
    .unwrap();
    let result = read(Some("more")).unwrap();
    assert_eq!(result.missing_attachments, 1);
    let topic = store.topic(&result.topic_id.unwrap()).unwrap();
    let path = store.path(&topic.active_leaf_id.unwrap()).unwrap();
    assert_eq!(path.len(), 3);
    assert_eq!(path[2].text(), "请解释。");
    assert!(matches!(&path[0].segments[1],Segment::Notice{text} if text.contains("方格.txt")));
    assert!(matches!(
        &path[1].segments[0],
        Segment::Tool {
            status: ToolStatus::Failed,
            ..
        }
    ));
    assert!(path.iter().all(|m| !m.status.is_active()));
}
