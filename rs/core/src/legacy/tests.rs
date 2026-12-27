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
