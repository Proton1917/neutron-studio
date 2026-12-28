use super::*;
use crate::backup::{BackupAction, point_path, points, restore_with_point};
use std::process::Command;

#[test]
fn v7_archiver_full_slim_zip64_duplicates_and_failed_imports() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("v7-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let work = Stage(root.canonicalize().unwrap());
    let root = &work.0;
    assert!(
        Command::new("node")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backup/v7-fixtures.mjs"))
            .arg(root)
            .status()
            .unwrap()
            .success()
    );
    let archive = |name: &str| root.join(format!("{name}.zip"));
    assert!(
        serde_json::from_str::<BackupAction>(r#"{"action":"importLegacyZip","path":"other.zip"}"#)
            .is_err()
    );
    assert!(serde_json::from_str::<BackupAction>(r#"{"action":"importLegacyZip"}"#).is_ok());
    let zip64 = fs::read(archive("zip64")).unwrap();
    assert_eq!(&zip64[zip64.len() - 98..][..4], b"PK\x06\x06");
    let reject = [
        "version",
        "fake",
        "missing",
        "corrupt",
        "link",
        "oversize",
        "duplicate",
        "traversal",
    ];
    for name in ["full", "slim", "zip64"] {
        let dir = root.join(format!("rs-{name}"));
        fs::create_dir(&dir).unwrap();
        let database = dir.join("neutron.sqlite3");
        let db = Store::open(&database).unwrap();
        db.rename_topic("default", "现有对话").unwrap();
        if name == "full" {
            let bad = import(&db, &dir, &archive("unreadable-topic")).unwrap_err();
            println!("rolled back unreadable topic: {bad}");
            assert_eq!(db.assistants().unwrap().len(), 1);
            assert_eq!(db.topics().unwrap().len(), 1);
            assert!(points(&dir).unwrap().is_empty());
        }
        let first = import(&db, &dir, &archive(name)).unwrap();
        println!("{name} {first:?}");
        assert_eq!((first.imported, first.existing, first.messages), (2, 0, 4));
        let id = first.topic_id.unwrap();
        let topic = db.topic(&id).unwrap();
        assert_eq!(topic.title, "矩形覆盖");
        assert_eq!(db.messages(&id).unwrap().len(), 4);
        assert_eq!(
            db.topics().unwrap().iter().filter(|t| t.archived).count(),
            1
        );
        let path = db.path(topic.active_leaf_id.as_ref().unwrap()).unwrap();
        assert_eq!(path.len(), 2);
        assert!(path[1].text().contains("最少需要"));
        if name == "slim" {
            assert_eq!((first.attachments, first.missing_attachments), (0, 1));
            assert!(path[0].attachments.is_empty());
        } else {
            assert_eq!((first.attachments, first.missing_attachments), (1, 0));
            assert_eq!(path[0].attachments[0].data, "从备份读取的受管附件");
        }
        assert_eq!(db.topic("default").unwrap().title, "现有对话");
        assert!(
            !db.records("library")
                .unwrap()
                .values()
                .any(|v| v.to_string().contains("DISCARD"))
        );
        assert!(
            !dir.join("cache.json").exists()
                && !dir.join("Data").exists()
                && !dir.join("IndexedDB").exists()
        );
        let original = points(&dir).unwrap()[0].id;
        db.rename_topic(&id, "RS 已修改").unwrap();
        drop(db);
        let db = Store::open(&database).unwrap();
        let again = import(&db, &dir, &archive(name)).unwrap();
        println!("{name} reopened: {again:?}");
        assert_eq!((again.imported, again.existing, again.messages), (0, 2, 0));
        assert_eq!(db.topic(&id).unwrap().title, "RS 已修改");
        assert_eq!(db.messages(&id).unwrap().len(), 4);
        let before = points(&dir).unwrap();
        if name == "full" {
            for bad in reject {
                let error = import(&db, &dir, &archive(bad)).unwrap_err();
                println!("rejected {bad}: {error}");
                assert_eq!(db.topic(&id).unwrap().title, "RS 已修改");
                assert_eq!(points(&dir).unwrap().len(), before.len());
            }
        }
        restore_with_point(&db, &dir, &point_path(&dir, original)).unwrap();
        assert_eq!(db.topics().unwrap().len(), 1);
        assert_eq!(db.topic("default").unwrap().title, "现有对话");
        println!(
            "{name} restored original topic; recovery points: {}",
            points(&dir).unwrap().len()
        );
        assert!(fs::read_dir(&dir).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".legacy-")
        }));
    }
}
