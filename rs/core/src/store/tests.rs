use super::*;
use crate::model::{
    Message, ModelConfig, Role, Segment, Status, ToolCall, ToolStatus, Turn, Usage,
};
use serde_json::json;
use std::{fs, path::PathBuf, thread};
use uuid::Uuid;

pub(super) struct Profile(PathBuf);

impl Profile {
    pub(super) fn new() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("store-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.join("test.sqlite")
    }

    pub(super) fn open(&self) -> Store {
        Store::open(&self.path()).unwrap()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn question(topic_id: &str, id: &str, parent: Option<&str>) -> Message {
    Message {
        id: id.into(),
        topic_id: topic_id.into(),
        parent_id: parent.map(String::from),
        segments: vec![Segment::Text {
            text: "5 × 5 的矩形覆盖".into(),
        }],
        ..Default::default()
    }
}

fn answer(question: &Message, id: &str) -> Message {
    Message {
        id: id.into(),
        topic_id: question.topic_id.clone(),
        parent_id: Some(question.id.clone()),
        role: Role::Assistant,
        model: Some(ModelConfig {
            model: id.into(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn a_manual_placeholder_title_wins_even_when_saved_after_the_draft_was_prepared() {
    let dir = Profile::new();
    let store = dir.open();
    let q = question("default", "q", None);
    let manual = json!({"topic:default":{"isNameManuallyEdited":true}});
    store
        .patch_records("library", manual.as_object().unwrap(), &[])
        .unwrap();
    store
        .begin_chat(Some(&q), &mut [answer(&q, "reply")], Some("首问标题"))
        .unwrap();
    drop(store);
    assert_eq!(dir.open().topic("default").unwrap().title, "新话题");
}

#[test]
fn edited_and_regenerated_branches_keep_their_history_after_archive_and_restart() {
    let dir = Profile::new();
    let store = dir.open();
    let topic = store
        .create_assistant_with_topic("数学家", "保留公式")
        .unwrap();
    let q = question(&topic.id, "q", None);
    let mut original = answer(&q, "a1");
    original.segments.push(Segment::Text {
        text: r"最优值 $7$，100%_OK".into(),
    });
    store.begin(Some(&q), &[original.clone()]).unwrap();
    let next = question(&topic.id, "q2", Some("a1"));
    store.begin(Some(&next), &[answer(&next, "a2")]).unwrap();
    store.begin(None, &[answer(&q, "a3")]).unwrap();
    let edit = question(&topic.id, "q-edit", None);
    store
        .begin(Some(&edit), &[answer(&edit, "a-edit")])
        .unwrap();
    store.select_branch(&topic.id, "a1").unwrap();
    store.select_branch(&topic.id, "q").unwrap();
    store.rename_topic(&topic.id, "数学研究").unwrap();
    store.archive_topic(&topic.id, true).unwrap();
    assert!(store.begin(None, &[answer(&q, "a4")]).is_err());
    assert!(store.message("a4").is_err());
    drop(store);
    let store = dir.open();
    assert_eq!(store.selected_topic().unwrap().as_ref(), Some(&topic.id));
    assert_eq!(store.assistant(&topic.assistant_id).unwrap().name, "数学家");
    let found = store.topic(&topic.id).unwrap();
    assert!(found.archived);
    assert_eq!(found.active_leaf_id.as_deref(), Some("a2"));
    assert_eq!(
        store.path("a2").unwrap(),
        vec![q.clone(), original, next.clone(), answer(&next, "a2")]
    );
    assert_eq!(store.path("a3").unwrap(), vec![q.clone(), answer(&q, "a3")]);
    assert_eq!(
        store.path("a-edit").unwrap(),
        vec![edit.clone(), answer(&edit, "a-edit")]
    );
    assert_eq!(store.search("数学研究").unwrap()[0].topic_id, topic.id);
    let hits = store.search("%_ok").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].message_id.as_deref(), Some("a1"));
    assert!(hits[0].snippet.contains("$7$"));
    store.archive_topic(&topic.id, false).unwrap();
    store.delete_message("a1").unwrap();
    assert!(store.message("q2").is_err());
    assert!(store.search("最优值").unwrap().is_empty());
    assert_eq!(
        store.topic(&topic.id).unwrap().active_leaf_id.as_deref(),
        Some("a3")
    );
    store.delete_message("q").unwrap();
    assert_eq!(
        store.topic(&topic.id).unwrap().active_leaf_id.as_deref(),
        Some("a-edit")
    );
    store.delete_message("q-edit").unwrap();
    assert_eq!(store.topic(&topic.id).unwrap().active_leaf_id, None);
    store.delete_assistant(&topic.assistant_id).unwrap();
    assert!(store.topic(&topic.id).is_err());
    assert_eq!(store.selected_topic().unwrap().as_deref(), Some("default"));
    assert!(store.delete_assistant("default").is_err());
}

#[test]
fn invalid_turn_rolls_back_question_all_answers_and_selection() {
    let dir = Profile::new();
    let store = dir.open();
    let topic = store.create_topic("default", "数学").unwrap();
    let q = question("default", "q", None);
    assert!(
        store
            .begin(Some(&q), &[answer(&q, "dup"), answer(&q, "dup")])
            .is_err()
    );
    assert!(store.messages("default").unwrap().is_empty());
    assert_eq!(store.selected_topic().unwrap().as_ref(), Some(&topic.id));
    assert!(!store.message_in_topic("q", "default").unwrap());
    store.begin(Some(&q), &[answer(&q, "a")]).unwrap();
    assert!(store.message_in_topic("q", "default").unwrap());
    assert!(store.message_in_topic("a", "default").unwrap());
    assert!(!store.message_in_topic("a", &topic.id).unwrap());
    let cross = question(&topic.id, "cross", Some("a"));
    assert!(store.begin(Some(&cross), &[answer(&cross, "b")]).is_err());
    assert!(store.select_branch(&topic.id, "a").is_err());
    assert!(store.messages(&topic.id).unwrap().is_empty());
}

#[test]
fn parallel_checkpoints_are_independent_and_late_writes_cannot_move_the_leaf() {
    let dir = Profile::new();
    let store = dir.open();
    let q = question("default", "q", None);
    let mut answers = [answer(&q, "a"), answer(&q, "b")];
    for a in &mut answers {
        a.status = Status::Streaming;
    }
    store.begin(Some(&q), &answers).unwrap();
    let mut stale = answers[0].clone();
    assert!(Store::open(&dir.path()).is_err());
    assert!(store.delete_topic("default").is_err());
    assert!(store.delete_message("q").is_err());
    let inspect =
        Connection::open_with_flags(dir.path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        inspect
            .query_row(
                "SELECT count(*) FROM message WHERE status='streaming'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
    drop(inspect);
    store.select_branch("default", "b").unwrap();
    thread::scope(|s| {
        let db = &store;
        for (i, a) in answers.iter_mut().enumerate() {
            s.spawn(move || {
                a.segments.push(Segment::Text {
                    text: format!("模型 {i}"),
                });
                a.usage.output = 10 + i as u64;
                a.status = if i == 0 {
                    Status::Stopped
                } else {
                    Status::Complete
                };
                db.save(a).unwrap();
            });
        }
    });
    assert!(store.save(&mut stale).is_err());
    assert_eq!(stale.revision, 0);
    drop(store);
    let store = dir.open();
    assert_eq!(
        store.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
    assert_eq!(store.messages("default").unwrap()[1..], answers);
    store.delete_topic("default").unwrap();
    assert!(store.messages("default").unwrap().is_empty());
    assert!(store.save(&mut answers[0]).is_err());
}

#[test]
fn forced_exit_keeps_only_committed_tool_and_text_progress() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    const CHILD: &str = "NEUTRON_RS_STORE_CRASH_TEST_ID";
    if let Ok(id) = std::env::var(CHILD) {
        let id = Uuid::parse_str(&id).unwrap();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("store-{id}/test.sqlite"));
        let store = Store::open(&path).unwrap();
        let q = question("default", "q", None);
        let mut sibling = answer(&q, "b");
        sibling.status = Status::Stopped;
        let mut answer = answer(&q, "a");
        answer.status = Status::Streaming;
        store.begin(Some(&q), &[answer.clone(), sibling]).unwrap();
        store.select_branch("default", "b").unwrap();
        let call = ToolCall {
            id: "c1".into(),
            name: "python".into(),
            arguments: json!({"code":"print(120)"}),
        };
        answer.segments = vec![
            Segment::Tool {
                call: call.clone(),
                status: ToolStatus::Success,
                approved: Some(true),
                result: Some("120".into()),
                image: None,
                progress: None,
            },
            Segment::Text {
                text: "已遍历 $120$ 种排列。".into(),
            },
            Segment::Tool {
                call: ToolCall {
                    id: "c2".into(),
                    ..call.clone()
                },
                status: ToolStatus::Running,
                approved: Some(true),
                result: None,
                image: None,
                progress: None,
            },
        ];
        answer.rounds = vec![Turn {
            role: Role::Assistant,
            calls: vec![call],
            raw: json!({"signature":"public-example"}),
            results: vec![crate::model::ToolResult {
                id: "c1".into(),
                name: "python".into(),
                content: "120".into(),
                failed: false,
            }],
            ..Default::default()
        }];
        answer.remaining_rounds = 3;
        answer.usage = Usage {
            input: 77,
            output: 9,
            ..Default::default()
        };
        answer.round_usage.push(answer.usage);
        answer.status = Status::Running;
        store.save(&mut answer).unwrap();
        store
            .write(|db| {
                answer.segments.push(Segment::Text {
                    text: "未提交".into(),
                });
                answer.status = Status::Complete;
                super::messages::checkpoint(db, &mut answer)?;
                db.execute("DELETE FROM message WHERE id='b'", [])?;
                db.execute("UPDATE topic SET active_leaf_id='a' WHERE id='default'", [])?;
                println!("uncommitted");
                std::io::stdout().flush().unwrap();
                let _ = std::io::stdin().read_line(&mut String::new());
                Err::<(), _>(Invalid("测试进程未被强制结束"))
            })
            .unwrap();
        return;
    }
    let dir = Profile::new();
    let id = dir
        .0
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("store-")
        .unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store::tests::forced_exit_keeps_only_committed_tool_and_text_progress",
            "--nocapture",
        ])
        .env(CHILD, id)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let ready = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .any(|line| line.unwrap().contains("uncommitted"));
    // Child::wait closes stdin before waiting. Hold it open until the kill is observed.
    let _input = child.stdin.take();
    if ready {
        child.kill().unwrap();
    }
    let status = child.wait().unwrap();
    assert!(ready && !status.success());
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(9)
    );
    let store = dir.open();
    let saved = store.message("a").unwrap();
    assert_eq!(
        store.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
    assert_eq!(store.message("b").unwrap().status, Status::Stopped);
    assert_eq!(saved.status, Status::Interrupted);
    assert_eq!(saved.text(), "已遍历 $120$ 种排列。");
    assert!(store.search("未提交").unwrap().is_empty());
    assert!(
        matches!(&saved.segments[0],Segment::Tool{call,approved:Some(true),status:ToolStatus::Success,result:Some(text),..}
        if call.id=="c1" && call.name=="python" && call.arguments==json!({"code":"print(120)"}) && text=="120")
    );
    assert!(matches!(
        saved.segments[2],
        Segment::Tool {
            status: ToolStatus::Uncertain,
            ..
        }
    ));
    assert_eq!(saved.remaining_rounds, 3);
    assert_eq!(saved.rounds[0].raw["signature"], "public-example");
    assert_eq!(saved.rounds[0].results[0].content, "120");
    assert_eq!(saved.usage.output, 9);
    assert_eq!(saved.round_usage[0].input, 77);
    drop(store);
    assert_eq!(dir.open().message("a").unwrap(), saved);
}

#[test]
fn non_rs_and_newer_databases_are_rejected_without_migration() {
    let dir = Profile::new();
    let db = Connection::open(dir.path()).unwrap();
    db.execute_batch("CREATE TABLE foreign_data(id INTEGER); INSERT INTO foreign_data VALUES(1);")
        .unwrap();
    assert!(Store::open(&dir.path()).is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
    db.pragma_update(None, "application_id", APP_ID).unwrap();
    db.pragma_update(None, "user_version", 9999).unwrap();
    assert!(Store::open(&dir.path()).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        9999
    );
}

#[test]
fn deep_branch_can_be_removed_without_sqlite_trigger_recursion() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    let mut parent = None;
    for seq in 0..501 {
        let user = question("default", &format!("q-{seq}"), parent.as_deref());
        let mut response = answer(&user, &format!("a-{seq}"));
        if seq == 500 {
            response.status = Status::Streaming;
        }
        parent = Some(response.id.clone());
        db.begin(Some(&user), &[response]).unwrap();
    }
    assert!(db.delete_message("q-0").is_err());
    let mut path = db.path("a-500").unwrap();
    assert_eq!(path.len(), 1002);
    assert!(
        path.windows(2)
            .all(|pair| pair[1].parent_id.as_ref() == Some(&pair[0].id))
    );
    assert_eq!(db.messages("default").unwrap(), path);
    let leaf = path.last_mut().unwrap();
    leaf.status = Status::Stopped;
    db.save(leaf).unwrap();
    db.delete_message("q-0").unwrap();
    assert!(db.messages("default").unwrap().is_empty());
}

#[test]
fn search_groups_messages_with_their_topic_when_timestamps_tie() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    db.rename_topic("default", "矩形一").unwrap();
    let old = question("default", "q1", None);
    db.begin(Some(&old), &[answer(&old, "a1")]).unwrap();
    let new_topic = db.create_topic("default", "矩形二").unwrap();
    let new = question(&new_topic.id, "q2", None);
    db.begin(Some(&new), &[answer(&new, "a2")]).unwrap();
    db.archive_topic(&new_topic.id, true).unwrap();
    db.write(|conn| {
        conn.execute("UPDATE topic SET updated_at=123", [])?;
        Ok(())
    })
    .unwrap();
    let hits = db.search(" 矩形 ").unwrap();
    assert_eq!(hits[0].role, None);
    assert_eq!(hits[0].created_at, 123);
    let keys: Vec<_> = hits
        .iter()
        .map(|hit| (hit.topic_id.as_str(), hit.message_id.as_deref()))
        .collect();
    assert_eq!(
        keys,
        [
            (new_topic.id.as_str(), None),
            (new_topic.id.as_str(), Some("q2")),
            ("default", None),
            ("default", Some("q1"))
        ]
    );
}

#[test]
fn search_keeps_original_message_times_and_short_questions_across_v1_upgrade() {
    let dir = Profile::new();
    let db = Connection::open(dir.path()).unwrap();
    db.execute_batch(MIGRATIONS[0]).unwrap();
    db.pragma_update(None, "application_id", APP_ID).unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    let mut q = question("default", "q", None);
    q.created_at = 100;
    let text = "在 5 × 5 方格中，每行每列各留一个空格。遍历所有空格排布，求用互不重叠的轴对齐矩形恰好覆盖其余格子所需的最少矩形数。";
    q.segments = vec![Segment::Text { text: text.into() }];
    db.execute(
        "INSERT INTO message(payload,searchable_text) VALUES (?1,?2)",
        [serde_json::to_string(&q).unwrap().as_str(), text],
    )
    .unwrap();
    drop(db);
    let store = dir.open();
    let mut a = answer(&q, "a");
    a.created_at = 500;
    store.begin(None, std::slice::from_ref(&a)).unwrap();
    a.segments.push(Segment::Text {
        text: "最少矩形数为 7。".into(),
    });
    store.save(&mut a).unwrap();
    drop(store);
    let store = dir.open();
    assert_eq!(store.message("q").unwrap(), q);
    let hits = store.search("最少矩形数").unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].role.as_deref(), Some("assistant"));
    assert_eq!(hits[0].created_at, 500);
    assert_eq!(hits[1].role.as_deref(), Some("user"));
    assert_eq!(hits[1].created_at, 100);
    assert_eq!(hits[1].snippet, text);
}

#[test]
fn search_sees_the_last_commit_while_another_checkpoint_is_in_progress() {
    use std::{sync::mpsc, time::Duration};
    let dir = Profile::new();
    let db = dir.open();
    let q = question("default", "q", None);
    let mut a = answer(&q, "a");
    a.segments.push(Segment::Text {
        text: "结果 120".into(),
    });
    db.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
    a.segments = vec![Segment::Text {
        text: "结果 7".into(),
    }];
    thread::scope(|s| {
        let reader = &db;
        let (sent, done) = mpsc::channel();
        let hits = db
            .write(|conn| {
                messages::checkpoint(conn, &mut a)?;
                s.spawn(move || {
                    let _ = sent.send(reader.search("结果").unwrap());
                });
                done.recv_timeout(Duration::from_secs(2))
                    .map_err(|_| Invalid("查询被写事务阻塞"))
            })
            .unwrap();
        assert_eq!(hits[0].snippet, "结果 120");
    });
    assert_eq!(db.search("结果").unwrap()[0].snippet, "结果 7");
}

#[test]
fn archived_topics_do_not_accept_a_stale_resume_or_message_deletion() {
    let file = Profile::new();
    let db = file.open();
    let q = question("default", "q", None);
    let mut a = answer(&q, "a");
    a.status = Status::Stopped;
    db.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
    let mut resume = db.message("a").unwrap();
    db.archive_topic("default", true).unwrap();
    resume.status = Status::Streaming;
    assert!(db.save(&mut resume).is_err());
    assert_eq!(resume.revision, a.revision);
    assert!(db.delete_message("q").is_err());
    drop(db);
    let db = file.open();
    assert_eq!(db.message("a").unwrap(), a);
    db.archive_topic("default", false).unwrap();
    db.save(&mut resume).unwrap();
    db.archive_topic("default", true).unwrap();
    resume.status = Status::Running;
    db.save(&mut resume).unwrap();
    drop(db);
    let db = file.open();
    assert!(db.topic("default").unwrap().archived);
    assert_eq!(db.message("a").unwrap().status, Status::Interrupted);
}

#[test]
fn raw_tool_output_after_nul_is_searchable_with_a_visible_snippet() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    let q = question("default", "q", None);
    let mut a = answer(&q, "a");
    a.segments.push(Segment::Tool {
        call: ToolCall {
            name: "python".into(),
            ..Default::default()
        },
        approved: Some(true),
        status: ToolStatus::Success,
        result: Some("前缀\0后缀📐 100%_OK".into()),
        image: None,
        progress: None,
    });
    db.begin(Some(&q), &[a]).unwrap();
    let hits = db.search("📐 100%_ok").unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("📐 100%_OK"));
}

#[test]
fn topic_view_redacts_checkpoints_and_reads_only_requested_images_after_reopening() {
    use crate::model::Attachment;
    let profile = Profile::new();
    let db = profile.open();
    let mut q = question("default", "q", None);
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLttAAAAABJRU5ErkJggg==";
    q.attachments = vec![
        Attachment {
            layout: None,
            name: "文档.pdf".into(),
            mime: "application/pdf".into(),
            data: "pdf-only".into(),
        },
        Attachment {
            layout: None,
            name: "图形.png".into(),
            mime: "image/png".into(),
            data: png.into(),
        },
        Attachment {
            layout: None,
            name: "说明.txt".into(),
            mime: "text/plain".into(),
            data: "text-only".into(),
        },
    ];
    let mut a = answer(&q, "a");
    a.system = "system-only".into();
    a.rounds.push(Turn {
        raw: json!({"signature":"raw-only"}),
        ..Default::default()
    });
    a.pro = Some(
        json!({"routes":[{"id":"A","answer":"7"}],"state":{"prompt":"pro-only"},
        "summaryUsage":{"input":111},"synthesisUsage":{"output":222}}),
    );
    a.segments.push(Segment::Tool {
        call: ToolCall {
            id: "c1".into(),
            name: "python_execute".into(),
            arguments: json!({"code":"print(120)"}),
        },
        status: ToolStatus::Success,
        approved: Some(true),
        result: Some("120".into()),
        image: None,
        progress: None,
    });
    db.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
    db.archive_topic("default", true).unwrap();
    drop(db);
    let db = profile.open();
    let view = db.view("default").unwrap();
    assert_eq!(
        view[0]["attachments"][1],
        json!({"name":"图形.png","mime":"image/png","data":""})
    );
    assert_eq!(view[1]["segments"][0]["result"], "120");
    assert_eq!(view[1]["pro"]["routes"][0]["answer"], "7");
    assert_eq!(view[1]["pro"]["summaryUsage"]["input"], 111);
    assert_eq!(view[1]["pro"]["synthesisUsage"]["output"], 222);
    let serialized = serde_json::to_string(&view).unwrap();
    assert!(!serialized.contains("-only") && !serialized.contains(png));
    assert!(
        view.iter()
            .all(|m| m.get("system").is_none() && m.get("rounds").is_none())
    );
    assert!(view[1]["pro"].get("state").is_none());
    assert_eq!(db.image("q", 1).unwrap(), png);
    for index in [0, 2, 3, u32::MAX as usize + 2] {
        assert!(db.image("q", index).is_err(), "index {index}");
    }
    assert!(db.image("missing", 1).is_err());
    assert_eq!(db.path("a").unwrap(), vec![q, a]);
}

#[test]
fn topic_view_includes_selected_peers_sibling_models_and_hidden_active_jobs() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    let q = question("default", "q", None);
    let mut pair = [answer(&q, "a"), answer(&q, "b")];
    for m in &mut pair {
        m.group_id = Some("pair".into());
        m.segments.push(Segment::Text {
            text: format!("回答 {}", m.id),
        });
    }
    db.begin(Some(&q), &pair).unwrap();
    let mut other = answer(&q, "c");
    other.segments.push(Segment::Text {
        text: "已折叠的分支".into(),
    });
    db.begin(None, &[other]).unwrap();
    let nested = question("default", "nested", Some("c"));
    let mut running = answer(&nested, "live");
    running.status = Status::Streaming;
    running.segments.push(Segment::Text {
        text: "尚未完成".into(),
    });
    db.begin(Some(&nested), &[running]).unwrap();
    let edit = question("default", "edited", None);
    db.begin(Some(&edit), &[answer(&edit, "edit-reply")])
        .unwrap();
    db.select_branch("default", "b").unwrap();
    let view = db.view("default").unwrap();
    let ids: Vec<_> = view.iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["q", "a", "b", "c", "live", "edited"]);
    assert_eq!(view[1]["segments"][0]["text"], "回答 a");
    assert_eq!(view[2]["segments"][0]["text"], "回答 b");
    assert_eq!(view[3]["model"]["model"], "c");
    assert_eq!(view[4]["status"], "streaming");
    assert!(view[3..].iter().all(|m| m["segments"] == json!([])));
    let nodes = db.branch_outline("default").unwrap();
    assert_eq!(
        nodes.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["q", "a", "b", "c", "nested", "live", "edited", "edit-reply"]
    );
    assert_eq!(nodes[4].parent_id.as_deref(), Some("c"));
    assert_eq!(nodes[5].status, Status::Streaming);
    assert_eq!(nodes[5].model.as_deref(), Some("live"));
    let preview = db.search_preview("default", "c", false).unwrap();
    assert_eq!(
        preview
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["q", "c", "nested", "live"]
    );
    assert_eq!(
        db.search_preview("default", "c", true).unwrap(),
        [preview[1].clone()]
    );
    assert_eq!(
        db.search_preview("default", "q", false).unwrap()[1]["id"],
        "b"
    );
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
    db.select_branch("default", "c").unwrap();
    let view = db.view("default").unwrap();
    assert_eq!(view[3]["segments"][0]["text"], "已折叠的分支");
    assert_eq!(view[5]["segments"][0]["text"], "尚未完成");
    assert_eq!(view[1]["segments"], json!([]));
    assert!(db.view("missing").unwrap().is_empty());
}

#[test]
fn archived_preview_respects_topic_scope_and_does_not_select_or_expose_checkpoints() {
    let dir = Profile::new();
    let store = dir.open();
    let q = question("default", "q", None);
    let mut a = answer(&q, "a");
    a.system = "system-only".into();
    a.rounds.push(Turn {
        raw: json!("raw-only"),
        ..Default::default()
    });
    a.segments = vec![
        Segment::Thinking {
            text: "思考内容".into(),
        },
        Segment::Text { text: "  ".into() },
        Segment::Text {
            text: format!("  {}📐尾部", "数".repeat(49)),
        },
        Segment::Text {
            text: "另一个片段".into(),
        },
    ];
    store.begin(Some(&q), &[a]).unwrap();
    store.archive_topic("default", true).unwrap();
    let other = store.create_topic("default", "其他话题").unwrap();
    let nodes = store.branch_outline("default").unwrap();
    assert_eq!(nodes[1].preview, format!("{}...", "数".repeat(49)));
    assert!(store.branch_outline(&other.id).unwrap().is_empty());
    for single in [true, false] {
        assert!(store.search_preview(&other.id, "a", single).is_err());
        assert!(store.search_preview("default", "missing", single).is_err());
        let preview = store.search_preview("default", "a", single).unwrap();
        let msg = preview.last().unwrap();
        assert_eq!(
            msg["segments"][2]["text"],
            format!("  {}📐尾部", "数".repeat(49))
        );
        assert!(msg.get("rounds").is_none() && msg.get("system").is_none());
    }
    drop(store);
    assert_eq!(dir.open().selected_topic().unwrap(), Some(other.id));
}

#[test]
fn restoring_other_topic_opens_its_saved_branch_after_restart() {
    let dir = Profile::new();
    let store = dir.open();
    let q = question("default", "q", None);
    store.begin(Some(&q), &[answer(&q, "a")]).unwrap();
    store.archive_topic("default", true).unwrap();
    let other = store.create_topic("default", "其他").unwrap();
    assert_eq!(store.selected_topic().unwrap(), Some(other.id));
    store.archive_topic("default", false).unwrap();
    drop(store);
    let reopened = dir.open();
    assert_eq!(
        reopened.selected_topic().unwrap().as_deref(),
        Some("default")
    );
    let topic = reopened.topic("default").unwrap();
    assert!(!topic.archived);
    assert_eq!(topic.active_leaf_id.as_deref(), Some("a"));
}

#[test]
fn reserved_questions_keep_their_ids_and_reject_stale_sends_and_deletes() {
    let dir = Profile::new();
    let db = dir.open();
    let first = question("default", "q", None);
    db.begin(Some(&first), &[answer(&first, "a")]).unwrap();
    assert!(db.reserve_branch("default", "q").is_err());
    db.reserve_branch("default", "a").unwrap();
    let slots = db.branch_outline("default").unwrap();
    assert_eq!(slots.len(), 4);
    assert!(
        slots[2..]
            .iter()
            .all(|s| s.awaiting_input && s.parent_id.as_deref() == Some("a"))
    );
    let slot = &slots[3].id;
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_ref(),
        Some(slot)
    );
    assert!(
        db.view("default").unwrap()[2..]
            .iter()
            .all(|m| m["awaitingInput"] == true)
    );
    drop(db);
    let db = dir.open();
    assert_eq!(
        db.search_preview("default", slot, true).unwrap()[0]["awaitingInput"],
        true
    );
    let mut q = question("default", "draft", Some(slot));
    q.segments = vec![Segment::Text {
        text: "预留后发送".into(),
    }];
    db.prepare_question(&mut q).unwrap();
    assert_eq!(&q.id, slot);
    assert_eq!(q.parent_id.as_deref(), Some("a"));
    let answers = [answer(&q, "b"), answer(&q, "c")];
    db.select_branch("default", &slots[2].id).unwrap();
    assert!(db.begin(Some(&q), &answers).is_err());
    db.select_branch("default", slot).unwrap();
    assert!(db.begin(Some(&q), &[answer(&q, "a")]).is_err());
    assert!(db.message(slot).unwrap().awaiting_input);
    db.begin(Some(&q), &answers).unwrap();
    assert!(db.begin(Some(&q), &[answer(&q, "d")]).is_err());
    assert!(!db.message(slot).unwrap().awaiting_input);
    let mut stale = question("default", "stale", Some(slot));
    assert!(db.prepare_question(&mut stale).is_err());
    assert_eq!(
        db.search("预留后发送").unwrap()[0].message_id.as_ref(),
        Some(slot)
    );
    assert_eq!(db.path("c").unwrap().len(), 4);
    db.delete_message("b").unwrap();
    db.delete_message("c").unwrap();
    assert!(
        db.delete_branch("default", slot, true, std::slice::from_ref(slot))
            .is_err()
    );
    assert_eq!(db.message(slot).unwrap().text(), "预留后发送");
    db.delete_branch(
        "default",
        &slots[2].id,
        true,
        std::slice::from_ref(&slots[2].id),
    )
    .unwrap();
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_ref(),
        Some(slot)
    );
}

#[test]
fn branch_copy_is_an_independent_snapshot_without_a_live_job_or_duplicate_usage() {
    let dir = Profile::new();
    let db = dir.open();
    let mut q = question("default", "q", None);
    q.attachments.push(crate::model::Attachment {
        layout: None,
        name: "文稿.txt".into(),
        mime: "text/plain".into(),
        data: "原始附件".into(),
    });
    let mut a = answer(&q, "a");
    a.status = Status::Running;
    a.usage.input = 123;
    a.round_usage.push(a.usage);
    a.summary_models.insert(
        0,
        crate::model::UsageModel {
            id: "quick::light".into(),
            model: "light".into(),
            name: "Quick".into(),
            protocol: crate::model::Protocol::Chat,
            usage_pricing: None,
        },
    );
    a.attempt_id = "original".into();
    a.group_id = Some("parallel".into());
    a.segments.push(Segment::Tool {
        call: ToolCall {
            name: "python".into(),
            ..Default::default()
        },
        status: ToolStatus::Running,
        approved: Some(true),
        result: None,
        image: None,
        progress: None,
    });
    db.begin(Some(&q), &[a.clone(), answer(&q, "pair")])
        .unwrap();
    db.reserve_branch("default", "a").unwrap();
    let original = db.topic("default").unwrap();
    assert_eq!(original.active_leaf_id.as_deref(), Some("a"));
    assert!(db.copy_branch("missing", "a").is_err());
    let copied = db.copy_branch("default", "a").unwrap();
    assert_eq!(db.selected_topic().unwrap().as_deref(), Some("default"));
    assert_eq!(db.topic("default").unwrap(), original);
    assert_eq!(db.message("a").unwrap(), a);
    drop(db);
    let db = dir.open();
    assert_eq!(copied.title, original.title);
    assert_eq!(copied.assistant_id, original.assistant_id);
    let items = db.messages(&copied.id).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].attachments, q.attachments);
    assert_eq!(items[1].parent_id.as_ref(), Some(&items[0].id));
    assert_eq!(copied.active_leaf_id.as_ref(), Some(&items[1].id));
    assert_eq!(items[1].model, a.model);
    assert_eq!(items[1].status, Status::Error);
    assert!(matches!(
        items[1].segments[0],
        Segment::Tool {
            status: ToolStatus::Uncertain,
            ..
        }
    ));
    assert!(items[1].group_id.is_none() && items[1].attempt_id.is_empty());
    assert_eq!(items[1].usage, Usage::default());
    assert!(items[1].round_usage.is_empty());
    assert!(items[1].summary_models.is_empty());
    assert_eq!(db.search("文稿.txt").unwrap().len(), 2);
    db.delete_topic("default").unwrap();
    assert_eq!(db.path(&items[1].id).unwrap(), items);
}

#[test]
fn branch_deletion_rechecks_the_confirmed_suffix_and_protects_the_only_path() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    let q = question("default", "q", None);
    db.begin(Some(&q), &[answer(&q, "a"), answer(&q, "b")])
        .unwrap();
    let child = question("default", "next", Some("a"));
    let mut reply = answer(&child, "reply");
    reply.status = Status::Streaming;
    db.begin(Some(&child), std::slice::from_ref(&reply))
        .unwrap();
    let range = ["reply".into(), "next".into(), "a".into()];
    assert!(db.delete_branch("default", "a", false, &range).is_err());
    assert_eq!(db.path("reply").unwrap().len(), 4);
    reply.status = Status::Complete;
    db.save(&mut reply).unwrap();
    assert!(db.delete_branch("default", "q", false, &range).is_err());
    assert!(
        db.delete_branch("default", "next", false, &range[..2])
            .is_err()
    );
    assert!(
        db.delete_branch("default", "a", false, &range[1..])
            .is_err()
    );
    db.begin(None, &[answer(&child, "other")]).unwrap();
    assert!(db.delete_branch("default", "a", false, &range).is_err());
    db.delete_message("other").unwrap();
    db.delete_branch("default", "next", false, &range).unwrap();
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
    assert!(
        db.delete_branch("default", "b", false, &["b".into(), "q".into()])
            .is_err()
    );
    db.reserve_branch("default", "b").unwrap();
    for node in db
        .branch_outline("default")
        .unwrap()
        .iter()
        .filter(|n| n.awaiting_input)
    {
        db.delete_branch("default", &node.id, true, std::slice::from_ref(&node.id))
            .unwrap();
    }
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
    let edit = question("default", "edited", None);
    db.begin(Some(&edit), &[answer(&edit, "edited-answer")])
        .unwrap();
    db.delete_branch(
        "default",
        "edited",
        false,
        &["edited-answer".into(), "edited".into()],
    )
    .unwrap();
    assert_eq!(
        db.topic("default").unwrap().active_leaf_id.as_deref(),
        Some("b")
    );
}

#[test]
fn streamed_history_keeps_attachments_tools_and_the_selected_branch_without_private_routes() {
    use crate::model::{Attachment, ToolResult};
    let db = Store::open(Path::new(":memory:")).unwrap();
    let mut q = question("default", "q", None);
    q.attachments.push(Attachment {
        layout: None,
        name: "矩形.txt".into(),
        mime: "text/plain".into(),
        data: "5 × 5".into(),
    });
    let mut a = answer(&q, "a");
    let model = a.model.clone().unwrap();
    a.rounds.push(Turn {
        role: Role::Assistant,
        text: "枚举".into(),
        thinking: "推理".into(),
        calls: vec![ToolCall {
            id: "call".into(),
            name: "python".into(),
            arguments: json!({"n":5}),
        }],
        results: vec![ToolResult {
            id: "call".into(),
            name: "python".into(),
            content: "120".into(),
            failed: false,
        }],
        raw: json!({"signed":"同路由"}),
        ..Default::default()
    });
    a.segments = vec![
        Segment::Text {
            text: "枚举".into(),
        },
        Segment::Thinking {
            text: "隐藏推理".into(),
        },
        Segment::Text {
            text: "完毕".into(),
        },
    ];
    db.begin(Some(&q), &[a, answer(&q, "hidden")]).unwrap();
    let next = question("default", "next", Some("a"));
    let mut pro = answer(&next, "pro");
    pro.pro = Some(json!({"state":{"key":"私有状态"}}));
    pro.segments.push(Segment::Text {
        text: "结论 7".into(),
    });
    db.begin(Some(&next), &[pro]).unwrap();
    let last = question("default", "last", Some("pro"));
    db.begin(Some(&last), &[answer(&last, "current")]).unwrap();
    let turns = db.history("last", &model).unwrap();
    assert_eq!(
        turns,
        crate::recovery::history(&db.path("last").unwrap(), &model).unwrap()
    );
    assert_eq!(turns[0].attachments, q.attachments);
    assert_eq!(turns[1].results[0].content, "120");
    assert_eq!(turns[1].raw["signed"], "同路由");
    assert_eq!(turns[2].text, "完毕");
    assert_eq!(turns[4].text, "结论 7");
    assert!(turns[4].raw.is_null());
    let other = db.history("last", &ModelConfig::default()).unwrap();
    assert!(other[1].raw.is_null() && other[1].thinking.is_empty());
    assert_eq!(other[1].results[0].content, "120");
    assert!(db.history("missing", &model).is_err());
    assert!(db.history("pro", &model).is_err());
}

#[test]
fn composer_limit_keeps_prompts_and_context_resets_do_not_delete_prior_turns() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let model = ModelConfig::default();
    let first = question("default", "one", None);
    let mut response = answer(&first, "reply");
    response.segments.push(Segment::Text { text: "7".into() });
    store.begin(Some(&first), &[response]).unwrap();
    let second = question("default", "two", Some("reply"));
    store
        .begin(Some(&second), &[answer(&second, "two-answer")])
        .unwrap();
    assert_eq!(
        store
            .history_window("two", &model, Some(1), true)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .history_window("two", &model, Some(2), true)
            .unwrap()
            .len(),
        3
    );
    let mut reset = question("default", "reset", Some("two-answer"));
    reset.context_boundary = true;
    reset.segments.clear();
    store
        .begin(Some(&reset), &[answer(&reset, "reset-a")])
        .unwrap();
    let third = question("default", "three", Some("reset"));
    store
        .begin(Some(&third), &[answer(&third, "three-answer")])
        .unwrap();
    assert_eq!(store.history("three", &model).unwrap().len(), 1);
    assert_eq!(store.path("three").unwrap().len(), 6);
    assert_eq!(store.message("reply").unwrap().text(), "7");
}

#[test]
fn reattaching_a_topic_transfers_only_live_answers_even_on_a_hidden_branch() {
    let db = Store::open(Path::new(":memory:")).unwrap();
    let q = question("default", "q", None);
    let mut a = answer(&q, "live");
    a.status = Status::Approval;
    a.system = "private prompt".into();
    a.segments.push(Segment::Thinking {
        text: "running".into(),
    });
    db.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
    db.begin(None, &[answer(&q, "other")]).unwrap();
    let visible = db.live_answers("default").unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["segments"][0]["text"], "running");
    assert!(visible[0].get("system").is_none());
    a.status = Status::Stopped;
    db.save(&mut a).unwrap();
    assert!(db.live_answers("default").unwrap().is_empty());
}
