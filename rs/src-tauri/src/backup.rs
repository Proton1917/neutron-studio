use crate::{files, profile};
use neutron_core::{power, store::Store};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSModalResponseCancel, NSModalResponseOK, NSSavePanel,
};
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

const POINTS: &str = "restore-points";
const BUSY: &str = "已有资料维护操作正在进行，请稍后重试。";
const INVALID: &str = "请选择有效的 RS 备份文件。";
const UNREADABLE: &str = "无法访问恢复点，请检查应用资料目录。";

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BackupAction {
    Export { skip_files: bool },
    Restore,
    Points,
    Recover { id: Uuid },
}

#[derive(Serialize)]
struct Point {
    id: Uuid,
    time: u64,
    size: u64,
}

fn point_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(POINTS).join(format!("before-restore-{id}.nsrs"))
}

fn points(dir: &Path) -> Result<Vec<Point>, String> {
    let folder = dir.join(POINTS);
    let mut found = Vec::new();
    match folder.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Ok(meta) if meta.is_dir() => {}
        _ => return Err(UNREADABLE.into()),
    }
    for entry in fs::read_dir(&folder).map_err(|_| UNREADABLE)? {
        let path = entry.map_err(|_| UNREADABLE)?.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("before-restore-"))
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if path != point_path(dir, id) {
            continue;
        }
        let meta = path.symlink_metadata().map_err(|_| UNREADABLE)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(UNREADABLE.into());
        }
        let time = meta
            .modified()
            .map_err(|_| UNREADABLE)?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| UNREADABLE)?
            .as_millis() as u64;
        found.push(Point {
            id,
            time,
            size: meta.len(),
        });
    }
    found.sort_by_key(|v| std::cmp::Reverse(v.time));
    Ok(found)
}

/// Both local and downloaded archives enter here under the profile maintenance lock.
pub(crate) fn restore(db: &Store, dir: &Path, source: &Path) -> Result<(), String> {
    if power::has_activity() {
        return Err("有任务正在运行，请结束后再恢复资料。".into());
    }
    let _activity = power::Activity::begin();
    restore_with_point(db, dir, source)
}

fn restore_with_point(db: &Store, dir: &Path, source: &Path) -> Result<(), String> {
    let folder = dir.join(POINTS);
    let saved = points(dir)?;
    if !folder.exists() {
        DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .map_err(|_| UNREADABLE)?;
    }
    let previous = point_path(dir, Uuid::new_v4());
    if let Err(err) = db.restore_backup(source, &previous) {
        // An aborted transaction leaves the previous data intact. Never rotate older points on failure.
        if previous.is_file() {
            fs::remove_file(&previous).map_err(|_| UNREADABLE)?;
        }
        return Err(err);
    }
    for old in saved.into_iter().skip(1) {
        let path = point_path(dir, old.id);
        if fs::remove_file(path).is_err() {
            eprintln!("已恢复资料，未能清理过期恢复点。");
        }
    }
    Ok(())
}

fn destination(path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .ok_or(INVALID)?
        .canonicalize()
        .map_err(|_| INVALID)?;
    if parent.starts_with(dir.canonicalize().map_err(|_| UNREADABLE)?)
        || parent.ancestors().any(|p| {
            p.ends_with("Application Support/CherryStudio")
                || p.extension().is_some_and(|v| v == "app")
        })
    {
        return Err("请在应用和资料目录以外保存备份。".into());
    }
    if path.extension().is_none_or(|ext| ext != "nsrs") {
        return Err("请保留 .nsrs 文件扩展名。".into());
    }
    Ok(parent.join(path.file_name().ok_or(INVALID)?))
}

async fn save_path(window: &WebviewWindow) -> Result<Option<PathBuf>, String> {
    files::panel(window, move |mtm| {
        let panel = NSSavePanel::savePanel(mtm);
        panel.setCanCreateDirectories(true);
        panel.setNameFieldStringValue(&NSString::from_str(&format!(
            "Neutron Studio RS-{}.nsrs",
            Uuid::new_v4().simple()
        )));
        match panel.runModal() {
            code if code == NSModalResponseCancel => Ok(None),
            code if code == NSModalResponseOK => panel
                .URL()
                .and_then(|u| u.to_file_path())
                .map(Some)
                .ok_or_else(|| INVALID.into()),
            _ => Err("无法选择保存位置。".into()),
        }
    })
    .await
}

async fn confirm(window: &WebviewWindow, path: PathBuf) -> Result<bool, String> {
    files::panel(window, move |mtm| {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("从此备份恢复 Neutron Studio RS 资料？"));
        let warning = "当前聊天、翻译和阅读偏好将被替换。完整备份还会替换文件和绘图。";
        let notice =
            "应用会先保留恢复点，再重新加载窗口。请先保存草稿并结束临时会话。仅恢复你信任的备份。";
        alert.setInformativeText(&NSString::from_str(&format!(
            "{}\n\n{warning}{notice}",
            path.display()
        )));
        alert.addButtonWithTitle(&NSString::from_str("取消"));
        alert.addButtonWithTitle(&NSString::from_str("恢复"));
        Ok(alert.runModal() == NSAlertSecondButtonReturn)
    })
    .await
}

#[tauri::command]
pub async fn local_backup(window: WebviewWindow, request: BackupAction) -> Result<Value, String> {
    files::main_only(&window)?;
    let app = window.app_handle();
    let dir = crate::data_dir(app)?;
    let db = app.state::<Arc<Store>>().inner().clone();
    let (path, skip) = match request {
        BackupAction::Points => {
            return tokio::task::spawn_blocking(move || points(&dir).map(|items| json!(items)))
                .await
                .map_err(|_| UNREADABLE)?;
        }
        BackupAction::Export { skip_files } => {
            let Some(path) = save_path(&window).await? else {
                return Ok(Value::Null);
            };
            (path, Some(skip_files))
        }
        BackupAction::Restore => {
            let Some(path) = files::panel(&window, |mtm| {
                files::select(mtm, false, false, &["nsrs".into()])
            })
            .await?
            .pop() else {
                return Ok(Value::Null);
            };
            if path.extension().is_none_or(|ext| ext != "nsrs") {
                return Err(INVALID.into());
            }
            (path, None)
        }
        BackupAction::Recover { id } => (point_path(&dir, id), None),
    };
    if skip.is_none() && !confirm(&window, path.clone()).await? {
        return Ok(Value::Null);
    }
    tokio::task::spawn_blocking(move || {
        let _guard = profile::MAINTENANCE.try_lock().map_err(|_| BUSY)?;
        profile::ensure_available(&dir)?;
        if let Some(skip) = skip {
            let _activity = power::Activity::begin();
            let dest = destination(&path, &dir)?;
            db.export_backup(&dest, skip)?;
        } else {
            restore(&db, &dir, &path)?;
        }
        Ok(Value::Bool(true))
    })
    .await
    .map_err(|_| "资料操作中断。")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn failed_import_preserves_history_and_recovery_keeps_two_working_points() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("local-restore-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let dir = root.join("profile");
        fs::create_dir(&dir).unwrap();
        let db = Store::open(&dir.join("neutron.sqlite3")).unwrap();
        assert!(destination(&dir.join("backup.nsrs"), &dir).is_err());
        let external = destination(&root.join("example.nsrs"), &dir).unwrap();
        db.export_backup(&external, false).unwrap();
        let changed = root.join("changed.nsrs");
        fs::write(&changed, b"invalid").unwrap();
        let linked = root.join("linked.nsrs");
        symlink(&external, &linked).unwrap();
        let mut first = None;
        for title in ["一", "二", "三"] {
            db.rename_topic("default", title).unwrap();
            restore_with_point(&db, &dir, &external).unwrap();
            assert_eq!(db.topic("default").unwrap().title, "新话题");
            if first.is_none() {
                first = Some(points(&dir).unwrap()[0].id)
            }
        }
        let kept = points(&dir).unwrap();
        assert_eq!(kept.len(), 2);
        assert!(!point_path(&dir, first.unwrap()).exists());
        for bad in [linked, changed] {
            assert!(restore_with_point(&db, &dir, &bad).is_err());
            assert_eq!(db.topic("default").unwrap().title, "新话题");
            assert_eq!(points(&dir).unwrap().len(), 2);
        }
        let recent = point_path(&dir, kept[0].id);
        restore_with_point(&db, &dir, &recent).unwrap();
        assert_eq!(db.topic("default").unwrap().title, "三");
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }
}
