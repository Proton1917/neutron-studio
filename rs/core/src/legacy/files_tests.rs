use super::*;
use std::{fs, path::PathBuf};

const PNG: &[u8] = include_bytes!("../../../../build/icons/128x128.png");
const PDF: &[u8] = include_bytes!("../../../tests/compare/fixtures/03.pdf");
const DOCX: &[u8] = include_bytes!("../../../tests/compare/fixtures/04.docx");

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("Data/Files")).unwrap();
        Self(root)
    }
    fn database(&self) -> PathBuf {
        self.0.join(super::super::DATABASE)
    }
    fn files(&self) -> PathBuf {
        self.0.join("Data/Files")
    }
    fn seed(&self) -> Connection {
        let db = Connection::open(self.database()).unwrap();
        db.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=OFF; BEGIN;")
            .unwrap();
        let migrations =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/sqlite-drizzle");
        let journal: Value = serde_json::from_str(include_str!(
            "../../../../migrations/sqlite-drizzle/meta/_journal.json"
        ))
        .unwrap();
        for m in journal["entries"].as_array().unwrap() {
            let tag = m["tag"].as_str().unwrap();
            db.execute_batch(&fs::read_to_string(migrations.join(format!("{tag}.sql"))).unwrap())
                .unwrap();
        }
        db.execute_batch("COMMIT; PRAGMA foreign_keys=ON;").unwrap();
        db.execute_batch(include_str!("fixture.sql")).unwrap();
        db
    }
    fn add(&self, db: &Connection, role: &str, ext: &str, content: &[u8]) -> String {
        let id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO file_entry(id,origin,name,ext,size,cleanup_policy,created_at,updated_at)
             VALUES(?1,'internal','样本',?2,?3,'delete_when_unreferenced',1,1)",
            (&id, ext, content.len() as i64),
        )
        .unwrap();
        db.execute(
            "INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
             VALUES(?1,?2,'question',?3,1,1)",
            (Uuid::new_v4().to_string(),&id,role),
        ).unwrap();
        fs::write(self.files().join(format!("{id}.{ext}")), content).unwrap();
        id
    }
    fn read(&self, data: &Value) -> ImportedFiles {
        let path = self.database();
        super::super::read(&path, |db| collect(db, &path, "question", data))
            .unwrap()
            .data
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}

fn file(id: &str, name: &str) -> Value {
    json!({"type":"file","filename":name,"url":"file:///unused","providerMetadata":{"cherry":{"fileEntryId":id}}})
}

#[test]
fn managed_attachments_follow_message_order_using_the_moved_profile() {
    let profile = Profile::new();
    let db = profile.seed();
    let pdf = profile.add(&db, "attachment", "pdf", PDF);
    let txt = profile.add(&db, "attachment", "txt", "甲行\n乙行\n".as_bytes());
    let png = profile.add(&db, "attachment", "png", PNG);
    drop(db);
    let data = json!({"parts":[file(&png,"02.png"),file(&pdf,"03.pdf"),file(&txt,"01.txt")]});
    let before = fs::read(profile.database()).unwrap();
    let imported = profile.read(&data);
    assert!(imported.missing.is_empty());
    assert_eq!(
        imported.attachments,
        vec![
            Attachment {
                layout: None,
                name: "02.png".into(),
                mime: "image/png".into(),
                data: STANDARD.encode(PNG)
            },
            Attachment {
                layout: None,
                name: "03.pdf".into(),
                mime: "application/pdf".into(),
                data: STANDARD.encode(PDF)
            },
            Attachment {
                layout: None,
                name: "01.txt".into(),
                mime: "text/plain".into(),
                data: "甲行\n乙行\n".into()
            },
        ]
    );
    use crate::model::{Message, ModelConfig, Role};
    use crate::store::Store;
    let destination = profile.0.join("new.sqlite");
    let question = Message {
        id: "q".into(),
        topic_id: "default".into(),
        attachments: imported.attachments,
        ..Default::default()
    };
    let answer = Message {
        id: "a".into(),
        topic_id: "default".into(),
        parent_id: Some("q".into()),
        role: Role::Assistant,
        ..Default::default()
    };
    let store = Store::open(&destination).unwrap();
    store.begin(Some(&question), &[answer]).unwrap();
    drop(store);
    let store = Store::open(&destination).unwrap();
    let entries = store.file_index(Some("q")).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1]["size"], PDF.len());
    assert_eq!(store.image("q", 0).unwrap(), STANDARD.encode(PNG));
    assert_eq!(
        store.file_attachment("q", 1).unwrap().unwrap().data,
        STANDARD.encode(PDF)
    );
    assert_eq!(
        store.history("q", &ModelConfig::default()).unwrap()[0].attachments,
        question.attachments
    );
    assert_eq!(before, fs::read(profile.database()).unwrap());
    assert_eq!(
        fs::read(profile.files().join(format!("{pdf}.pdf"))).unwrap(),
        PDF
    );
}

#[test]
fn word_documents_keep_original_bytes_and_send_only_the_selected_branches_text() {
    use crate::{
        model::{ModelConfig, Protocol, Request},
        settings::Settings,
        store::Store,
    };
    let profile = Profile::new();
    let db = profile.seed();
    let word = profile.add(&db, "attachment", "docx", DOCX);
    let data = json!({"parts":[{"type":"text","text":"核对"}, file(&word,"方格.docx")]});
    db.execute(
        "UPDATE message SET data=?1 WHERE id='question'",
        [data.to_string()],
    )
    .unwrap();
    drop(db);
    let path = profile.database();
    let preview = preview(&path, "topic", "question", 1).unwrap();
    assert_eq!(preview.name, "方格.docx");
    assert_eq!(
        preview.mime,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(STANDARD.decode(&preview.data).unwrap(), DOCX);
    let destination = profile.0.join("rs.sqlite");
    let store = Store::open(&destination).unwrap();
    let imported = store
        .import_legacy(
            &path,
            &profile.0,
            &Settings::default(),
            Some("topic"),
            None,
            Some("answer"),
        )
        .unwrap();
    assert_eq!((imported.attachments, imported.missing_attachments), (1, 0));
    drop(store);
    let store = Store::open(&destination).unwrap();
    let topic = store.topic(&imported.topic_id.unwrap()).unwrap();
    let branch = store.path(&topic.active_leaf_id.unwrap()).unwrap();
    let q = &branch[0];
    assert_eq!(q.attachments, [preview]);
    for protocol in [
        Protocol::Chat,
        Protocol::OpenRouter,
        Protocol::DeepSeek,
        Protocol::Responses,
        Protocol::Anthropic,
        Protocol::Xai,
    ] {
        let model = ModelConfig {
            protocol,
            ..Default::default()
        };
        let turns = store.history(&q.id, &model).unwrap();
        assert_eq!(turns[0].attachments[0].mime, "text/plain");
        let request = Request {
            model,
            turns,
            ..Default::default()
        };
        let wire = match protocol {
            Protocol::Responses => crate::responses::build(&request, ""),
            Protocol::Xai => crate::xai::build(&request, ""),
            Protocol::Anthropic => crate::anthropic::build(&request, ""),
            _ => crate::chat::build(&request, ""),
        }
        .unwrap()
        .body
        .to_string();
        assert!(wire.contains("方格.docx") && wire.contains("方格覆盖") && wire.contains("120"));
        assert!(!wire.contains("UEsDB") && !wire.contains("wordprocessingml"));
    }
    assert_eq!(
        store.file_attachment(&q.id, 0).unwrap().unwrap(),
        q.attachments[0]
    );
    assert_eq!(
        fs::read(profile.files().join(format!("{word}.docx"))).unwrap(),
        DOCX
    );
}

#[test]
fn inline_word_document_requires_valid_office_content() {
    let profile = Profile::new();
    drop(profile.seed());
    let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    let data = json!({"parts":[
        {"type":"file","url":format!("data:{mime};base64,{}",STANDARD.encode(DOCX))},
        {"type":"file","filename":"假文档.docx","url":"data:text/plain;base64,YWJj"},
        {"type":"file","filename":"坏文档.docx","url":format!("data:{mime};base64,UEsDBA==")}
    ]});
    let result = profile.read(&data);
    assert_eq!(result.attachments.len(), 1);
    assert_eq!(result.attachments[0].mime, mime);
    assert_eq!(result.attachments[0].name, "附件.docx");
    assert_eq!(result.missing, ["假文档.docx", "坏文档.docx"]);
}

#[test]
fn missing_external_and_unrelated_files_do_not_supply_bytes_or_paths() {
    let profile = Profile::new();
    let db = profile.seed();
    let raw = b"local-only";
    let other = profile.add(&db, "attachment", "txt", raw);
    let missing = profile.add(&db, "attachment", "txt", raw);
    let unrelated = profile.add(&db, "tool_output", "txt", raw);
    let invalid = profile.add(&db, "attachment", "txt", &[0xff, 0xfe]);
    let external = Uuid::new_v4().to_string();
    let other_path = profile.files().join(format!("{other}.txt"));
    let url = reqwest::Url::from_file_path(&other_path).unwrap();
    db.execute(
        "UPDATE chat_message_file_ref SET source_id='answer' WHERE file_entry_id=?1",
        [&other],
    )
    .unwrap();
    db.execute(
        "INSERT INTO file_entry(id,origin,name,ext,external_path,created_at,updated_at)
         VALUES(?1,'external','不在旧库','txt',?2,1,1)",
        (&external, other_path.to_str().unwrap()),
    )
    .unwrap();
    db.execute(
        "INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
         VALUES('ext',?1,'question','attachment',1,1)",
        [&external],
    )
    .unwrap();
    drop(db);
    fs::remove_file(profile.files().join(format!("{missing}.txt"))).unwrap();
    let data = json!({"parts":[
        file(&other,"其他消息.txt"),file(&missing,"缺失.txt"),file(&unrelated,"工具.txt"),
        file(&external,"外部.txt"),file(&invalid,"编码.txt"),
        {"type":"file","filename":"/private/example/旧资料.txt","url":url.as_str()},
        {"type":"file","url":"https://example.invalid/dummy"},
        {"type":"file","filename":"正常.txt","url":"data:text/plain;base64,YWJj"}
    ],"importedHistory":{"missingFiles":[{"name":"丢失.txt"}]}});
    let result = profile.read(&data);
    assert_eq!(result.attachments.len(), 1);
    assert_eq!(result.attachments[0].data, "abc");
    assert_eq!(
        result.missing,
        [
            "其他消息.txt",
            "缺失.txt",
            "工具.txt",
            "外部.txt",
            "编码.txt",
            "旧资料.txt",
            "附件",
            "丢失.txt"
        ]
    );
}

#[test]
fn file_and_parent_links_cannot_leave_the_profile() {
    use std::os::unix::fs::symlink;
    let profile = Profile::new();
    let db = profile.seed();
    let id = profile.add(&db, "attachment", "txt", b"abc");
    let unsafe_ext = profile.add(&db, "attachment", "txt", b"abc");
    db.execute(
        "UPDATE file_entry SET ext='../other' WHERE id=?1",
        [&unsafe_ext],
    )
    .unwrap();
    drop(db);
    let controlled = profile.files().join(format!("{id}.txt"));
    let outside = profile.0.join("outside.txt");
    fs::rename(&controlled, &outside).unwrap();
    let data = json!({"parts":[file(&id,"样本.txt"),file(&unsafe_ext,"意外后缀.txt")]});
    symlink(&outside, &controlled).unwrap();
    assert_eq!(profile.read(&data).missing.len(), 2);
    fs::remove_file(&controlled).unwrap();
    fs::hard_link(&outside, &controlled).unwrap();
    assert_eq!(profile.read(&data).missing.len(), 2);
    fs::remove_file(&controlled).unwrap();
    fs::rename(&outside, &controlled).unwrap();
    let moved = profile.0.join("moved");
    fs::rename(profile.files(), &moved).unwrap();
    symlink(&moved, profile.files()).unwrap();
    assert_eq!(profile.read(&data).missing.len(), 2);
}

#[test]
fn tool_output_rehydrates_only_owned_blobs_and_recovers_missing_excerpts() {
    let profile = Profile::new();
    let db = profile.seed();
    let text = profile.add(&db, "tool_output", "txt", "完整记录\n第二行".as_bytes());
    let wrong_policy = profile.add(&db, "tool_output", "txt", b"unrelated");
    db.execute(
        "UPDATE file_entry SET cleanup_policy='manual' WHERE id=?1",
        [&wrong_policy],
    )
    .unwrap();
    drop(db);
    let data = json!({"parts":[
        {"type":"dynamic-tool","toolCallId":"call-1","state":"output-available",
        "output":{"$persistedToolOutput":{"shape":"mcp-content","fileEntryId":text,"metadata":{"name":"求和"}}}},
        {"type":"tool-search","toolCallId":"call-2","state":"output-available",
        "output":{"$persistedToolOutput":{"shape":"entities","skeleton":[{"text":"摘录","title":"标题"},{"text":"旧文"}],
        "blobRefs":[{"key":"/0/text","fileEntryId":text},{"key":"/1/text","fileEntryId":wrong_policy,"head":"前","tail":"后"}]}}},
        {"type":"tool-run","toolCallId":"call-3","state":"output-available",
        "output":{"$persistedToolOutput":{"shape":"text","fileEntryId":text}}}
    ]});
    let result = profile.read(&data);
    assert_eq!(
        result.tool_outputs["call-1"],
        json!({"content":[{"type":"text","text":"完整记录\n第二行"}],"metadata":{"name":"求和"}})
    );
    assert_eq!(
        result.tool_outputs["call-2"][0],
        json!({"text":"完整记录\n第二行","title":"标题"})
    );
    let excerpt = result.tool_outputs["call-2"][1]["text"].as_str().unwrap();
    assert!(excerpt.starts_with('前') && excerpt.contains("摘录") && excerpt.ends_with('后'));
    assert_eq!(result.tool_outputs["call-3"], "完整记录\n第二行");
    assert_eq!(result.missing, ["工具输出.txt"]);
    assert!(result.attachments.is_empty());
}

#[test]
fn inline_and_generated_images_keep_their_preview_and_do_not_duplicate_payload_in_tool_text() {
    let profile = Profile::new();
    let db = profile.seed();
    let image = profile.add(&db, "tool_output", "png", PNG);
    let other = profile.add(&db, "tool_output", "png", PNG);
    let deleted = profile.add(&db, "attachment", "txt", b"deleted token");
    drop(db);
    let png = STANDARD.encode(PNG);
    let url = format!("data:image/png;base64,{png}");
    let data = json!({"parts":[
        {"type":"text","text":"图","providerMetadata":{"cherry":{"composer":{"tokens":[]}}}},
        {"type":"file","filename":"旧稿.txt","providerMetadata":{"cherry":{"fileEntryId":deleted,"fileTokenSourceId":"old"}}},
        {"type":"file","filename":"行内.png","url":url},
        {"type":"tool-python","toolCallId":"python","state":"output-available",
         "output":{"content":[{"type":"text","text":"120"},{"type":"image","data":png,"mimeType":"image/png"}]}},
        {"type":"tool-generate_image","toolCallId":"generate","state":"output-available","output":[{"id":image,"name":"生成.png"}]}
    ],"proGeneratedImageFileIds":[image,other]});
    let result = profile.read(&data);
    assert!(result.missing.is_empty());
    assert_eq!(result.attachments.len(), 2);
    assert_eq!(result.attachments[0].name, "行内.png");
    assert!(
        result
            .attachments
            .iter()
            .all(|a| a.data == png && a.mime == "image/png")
    );
    assert_eq!(result.tool_images["python"], url);
    assert_eq!(result.tool_images["generate"], url);
    assert_eq!(result.tool_outputs["python"]["content"][0]["text"], "120");
    assert!(!result.tool_outputs["python"].to_string().contains(&png));
}

#[test]
fn preview_reads_one_original_part_after_display_filtering_and_refuses_stale_or_unsafe_targets() {
    let profile = Profile::new();
    let db = profile.seed();
    let text = profile.add(&db, "attachment", "txt", "旧版正文".as_bytes());
    let png = profile.add(&db, "attachment", "png", PNG);
    let pdf = profile.add(&db, "attachment", "pdf", PDF);
    let invalid = profile.add(&db, "attachment", "png", b"bad");
    let gone = profile.add(&db, "attachment", "txt", b"gone");
    let path = profile.database();
    let parts = json!({"parts":[
        {"type":"step-start"}, {"type":"text","text":"只读"},
        file(&text,"/private/secret/同名.txt"),file(&gone,"同名.txt"),
        file(&png,"图.png"),file(&pdf,"文档.pdf"),file(&invalid,"损坏.png"),
        {"type":"file","filename":"外部.txt","url":reqwest::Url::from_file_path(profile.files().join(format!("{text}.txt"))).unwrap().as_str()},
        {"type":"file","filename":"行内.png","url":format!("data:image/png;base64,{}",STANDARD.encode(PNG))}
    ]});
    db.execute(
        "UPDATE message SET data=?1 WHERE id='question'",
        [parts.to_string()],
    )
    .unwrap();
    drop(db);
    fs::remove_file(profile.files().join(format!("{gone}.txt"))).unwrap();
    let before = fs::read(&path).unwrap();
    let history = super::super::messages(&path, "topic", None, 0)
        .unwrap()
        .data;
    let shown = serde_json::to_value(history).unwrap();
    assert_eq!(
        shown["messages"][0]["parts"][1],
        json!({"kind":"attachment","name":"同名.txt","index":2})
    );
    let serialized = shown.to_string();
    assert!(
        !serialized.contains("file:///")
            && !serialized.contains("secret")
            && !serialized.contains("旧版正文")
            && !serialized.contains("data:image/")
    );
    let read = |index| preview(&path, "topic", "question", index);
    assert_eq!(read(2).unwrap().data, "旧版正文");
    assert!(read(3).unwrap_err().contains("缺失"));
    assert_eq!(read(4).unwrap().data, STANDARD.encode(PNG));
    assert_eq!(read(5).unwrap().data, STANDARD.encode(PDF));
    assert!(read(6).unwrap_err().contains("损坏"));
    assert!(read(7).unwrap_err().contains("副本"));
    assert_eq!(read(8).unwrap().data, STANDARD.encode(PNG));
    assert!(read(1).is_err() && read(u32::MAX).is_err());
    assert!(preview(&path, "orphan", "question", 2).is_err());
    assert_eq!(before, fs::read(&path).unwrap());
    assert!(
        !path.with_extension("sqlite-wal").exists() && !path.with_extension("sqlite-shm").exists()
    );
}
