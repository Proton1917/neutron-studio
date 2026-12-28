//! Export destinations are capabilities issued by AppKit in this main window.
use crate::files;
use base64::{Engine, engine::general_purpose::STANDARD};
use block2::RcBlock;
use neutron_core::{model::Attachment, store::Store};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString, NSURL};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{Manager, WebviewWindow};
use uuid::Uuid;

pub(crate) const ACCESS_SCOPE: &str = "export-access";
const MARKDOWN: &str = "markdown";

#[derive(Clone, Serialize, Deserialize)]
struct Location {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Location {
    fn capture(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() || path.parent().is_none() {
            return Err("请选择具体的文件夹或文件。".into());
        }
        let meta = path
            .symlink_metadata()
            .map_err(|_| "无法读取选择的位置。")?;
        if !(meta.is_dir() || meta.is_file() && meta.nlink() == 1) {
            return Err("不能使用链接或特殊文件。".into());
        }
        Ok(Self {
            path: path.to_owned(),
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    fn matches(&self, path: &Path) -> bool {
        self.path == path
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.dev() == self.device && m.ino() == self.inode)
    }
}

#[derive(Default)]
struct Grants {
    selected: Option<Location>,
    saved: Option<Location>,
}

#[derive(Default)]
pub struct ExportAccess(Mutex<Grants>);

pub(crate) fn selected(window: &WebviewWindow, path: &Path) {
    if let Some(access) = window.try_state::<ExportAccess>() {
        access.0.lock().unwrap().selected = Location::capture(path).ok()
    }
}

pub(crate) fn saved(window: &WebviewWindow, path: &Path) {
    if let Some(access) = window.try_state::<ExportAccess>() {
        access.0.lock().unwrap().saved = Location::capture(path).ok()
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Export {
    ChooseVault,
    ForgetVault {
        name: String,
    },
    ChooseMarkdown,
    ForgetMarkdown,
    Vaults,
    VaultFiles {
        name: String,
    },
    WriteNote {
        name: String,
        path: String,
        method: String,
        content: String,
    },
    WriteMarkdown {
        path: PathBuf,
        data: String,
    },
    MakeAssets {
        path: PathBuf,
    },
    AttachmentTargets {
        mime: String,
    },
    OpenAttachment {
        file: Attachment,
        target: String,
    },
    Target {
        path: PathBuf,
        directory: bool,
        open: Option<String>,
    },
}

fn component(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', ':', '\\'])
        && !name.chars().any(char::is_control)
}

fn markdown(path: &Path) -> bool {
    path.file_name()
        .and_then(|p| p.to_str())
        .is_some_and(component)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn check_directory(path: &Path, profile: &Path) -> Result<(), String> {
    let root = profile
        .canonicalize()
        .map_err(|_| "无法核实应用资料目录。")?;
    let dir = path.canonicalize().map_err(|_| "请重新选择导出目录。")?;
    if !dir.is_dir() || dir.starts_with(&root) || root.starts_with(&dir) || dir != path {
        return Err("请选择独立的导出目录，不能使用应用资料、上级目录或链接。".into());
    }
    Ok(())
}

fn remember(db: &Store, key: &str, folder: &Path, profile: &Path) -> Result<(), String> {
    check_directory(folder, profile)?;
    let loc = Location::capture(folder)?;
    db.patch_records(
        ACCESS_SCOPE,
        &Map::from_iter([(key.to_owned(), json!(loc))]),
        &[],
    )
}

fn forget(db: &Store, key: &str) -> Result<Value, String> {
    db.patch_records(ACCESS_SCOPE, &Map::new(), &[key.to_owned()])?;
    Ok(Value::Null)
}

fn location(value: Value) -> Result<Location, String> {
    serde_json::from_value(value).map_err(|_| "导出授权记录无效，请重新选择文件夹。".into())
}

fn grant(db: &Store, key: &str) -> Result<Option<Location>, String> {
    db.record(ACCESS_SCOPE, key)?.map(location).transpose()
}

fn allowed_directory(db: &Store, path: &Path, profile: &Path) -> Result<bool, String> {
    for (key, value) in db.records(ACCESS_SCOPE)? {
        if (key == MARKDOWN || key.starts_with("vault:")) && location(value)?.matches(path) {
            check_directory(path, profile)?;
            return Ok(true);
        }
    }
    Ok(false)
}

fn vault_root(db: &Store, name: &str, profile: &Path) -> Result<PathBuf, String> {
    let loc = grant(db, &format!("vault:{name}"))?
        .filter(|loc| loc.matches(&loc.path))
        .ok_or("请重新选择 Obsidian 仓库。")?;
    check_directory(&loc.path, profile)?;
    Ok(loc.path)
}

fn vaults(db: &Store) -> Result<Value, String> {
    let mut rows = vec![];
    for (key, value) in db.records(ACCESS_SCOPE)? {
        if let Some(name) = key.strip_prefix("vault:") {
            let loc = location(value)?;
            rows.push(json!({"name":name,"path":loc.path}));
        }
    }
    Ok(Value::Array(rows))
}

fn entries(root: &Path) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|_| "无法读取仓库目录。")? {
            let entry = entry.map_err(|_| "无法读取仓库项目。")?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !component(&name) {
                continue;
            }
            let kind = entry.file_type().map_err(|_| "无法读取仓库项目类型。")?;
            let path = entry.path();
            let file_type = if kind.is_dir() {
                stack.push(path.clone());
                "folder"
            } else if kind.is_file() && markdown(&path) {
                "markdown"
            } else {
                continue;
            };
            out.push(json!({"name":name,"path":path.strip_prefix(root).unwrap(),"type":file_type}));
        }
    }
    Ok(out)
}

fn write_note(
    root: &Path,
    relative: &str,
    method: &str,
    content: String,
    profile: &Path,
) -> Result<(), String> {
    if !relative.split('/').all(component) || !markdown(Path::new(relative)) || content.is_empty() {
        return Err("请输入有效的 Markdown 笔记位置和内容。".into());
    }
    let path = root.join(relative);
    check_directory(path.parent().ok_or("无效的笔记目录。")?, profile)?;
    if !matches!(method, "1" | "2" | "3") {
        return Err("请选择笔记写入方式。".into());
    }
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return files::write_new(&path, content.as_bytes());
        }
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => (),
        _ => return Err("无法安全更新所选笔记。".into()),
    }
    let value = if method == "3" {
        content
    } else {
        let mut original = String::new();
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW_ANY)
            .open(&path)
            .and_then(|mut f| f.read_to_string(&mut original))
            .map_err(|_| "无法读取现有 UTF-8 笔记。")?;
        if method == "1" {
            original + &content
        } else {
            content + &original
        }
    };
    files::save_selected(&path, profile, value.as_bytes())
}

fn check_assets(grants: &Grants, dir: &Path, profile: &Path) -> Result<(), String> {
    let document = grants
        .saved
        .as_ref()
        .filter(|f| markdown(&f.path) && f.matches(&f.path))
        .ok_or("请先保存 Markdown 文件。")?;
    let parent = document.path.parent().ok_or("导出目录无效。")?;
    if parent.join("assets") != dir {
        return Err("图片必须与刚保存的 Markdown 位于同一导出目录。".into());
    }
    check_directory(parent, profile)
}

fn asset_matches(path: &Path, bytes: &[u8]) -> bool {
    let Some(stem) = path
        .file_stem()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("img-"))
    else {
        return false;
    };
    if Uuid::parse_str(stem).is_err() {
        return false;
    }
    match path.extension().and_then(|s| s.to_str()) {
        Some("png") => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        Some("jpg" | "jpeg") => bytes.starts_with(b"\xff\xd8\xff"),
        Some("gif") => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        Some("webp") => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

async fn choose(window: &WebviewWindow) -> Result<Option<PathBuf>, String> {
    files::panel(window, |mtm| {
        Ok(files::select(mtm, true, false, &[])?.into_iter().next())
    })
    .await
}

struct Editor {
    id: String,
    name: String,
    app: Retained<NSURL>,
    default: bool,
}

#[link(name = "UniformTypeIdentifiers", kind = "framework")]
unsafe extern "C" {}

fn attachment_editors(ext: &str) -> Result<Vec<Editor>, String> {
    // The preview file does not exist until the user chooses an application.
    let workspace = NSWorkspace::sharedWorkspace();
    let extension = NSString::from_str(ext);
    // SAFETY: UTType and the NSWorkspace content-type methods are available on macOS 12+.
    unsafe {
        let ty: Option<Retained<AnyObject>> =
            msg_send![class!(UTType), typeWithFilenameExtension: &*extension];
        let ty = ty.ok_or("无法识别附件类型。")?;
        let default = msg_send![&*workspace, URLForApplicationToOpenContentType: &*ty];
        let apps: Retained<NSArray<NSURL>> =
            msg_send![&*workspace, URLsForApplicationsToOpenContentType: &*ty];
        Ok(editor_list(default, &apps))
    }
}

fn editors(url: &NSURL) -> Vec<Editor> {
    let workspace = NSWorkspace::sharedWorkspace();
    editor_list(
        workspace.URLForApplicationToOpenURL(url),
        &workspace.URLsForApplicationsToOpenURL(url),
    )
}

fn editor_list(default: Option<Retained<NSURL>>, apps: &NSArray<NSURL>) -> Vec<Editor> {
    let mut items = Vec::new();
    for app in default.iter().cloned().chain(apps.iter()) {
        let Some(bundle) = NSBundle::bundleWithURL(&app) else {
            continue;
        };
        let Some(identifier) = bundle.bundleIdentifier() else {
            continue;
        };
        let id = format!("native:{identifier}");
        if items.iter().any(|item: &Editor| item.id == id) {
            continue;
        }
        let Some(path) = app.to_file_path() else {
            continue;
        };
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if name.is_empty() {
            continue;
        }
        let is_default = default.as_ref() == Some(&app);
        items.push(Editor {
            id,
            name,
            app,
            default: is_default,
        });
    }
    items
}

fn target_list(editors: &[Editor], can_open: bool) -> Value {
    let mut items = vec![json!({"kind":"file_manager","id":"file_manager"})];
    if can_open {
        let mut system = json!({"kind":"system_default","id":"system_default"});
        if let Some(editor) = editors.iter().find(|editor| editor.default) {
            system["name"] = json!(editor.name)
        }
        items.insert(0, system);
    }
    for editor in editors.iter().filter(|e| !e.default) {
        items.push(json!({"kind":"application","id":editor.id,"name":editor.name}));
    }
    Value::Array(items)
}

fn resolve_editor(editors: Vec<Editor>, id: &str) -> Result<Editor, String> {
    editors
        .into_iter()
        .find(|app| app.id == id)
        .ok_or_else(|| "该应用已不再支持此文件，请重新选择。".into())
}

async fn targets(
    window: &WebviewWindow,
    path: PathBuf,
    directory: bool,
    can_open: bool,
) -> Result<Value, String> {
    if !can_open && !directory {
        return Ok(target_list(&[], false));
    }
    files::panel(window, move |_| {
        let url = NSURL::from_file_path(path).ok_or("无法定位所选文件。")?;
        Ok(target_list(&editors(&url), can_open))
    })
    .await
}

async fn open_editor(window: &WebviewWindow, path: PathBuf, id: String) -> Result<Value, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    files::panel(window, move |_| {
        let url = NSURL::from_file_path(path).ok_or("无法定位所选文件。")?;
        // Resolve the identifier against current associations, never a renderer-supplied app path.
        let app = resolve_editor(editors(&url), &id)?;
        let tx = Mutex::new(Some(tx));
        let completed = RcBlock::new(
            move |running: *mut NSRunningApplication, err: *mut NSError| {
                if let Some(sender) = tx.lock().unwrap().take() {
                    let _ = sender.send(!running.is_null() && err.is_null());
                }
            },
        );
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setAddsToRecentItems(false);
        NSWorkspace::sharedWorkspace()
            .openURLs_withApplicationAtURL_configuration_completionHandler(
                &NSArray::from_retained_slice(&[url]),
                &app.app,
                &config,
                Some(&completed),
            );
        Ok(())
    })
    .await?;
    match tokio::time::timeout(std::time::Duration::from_secs(10), rx).await {
        Ok(Ok(true)) => Ok(Value::Null),
        Err(_) => Err("等待外部应用回应超时。".into()),
        _ => Err("所选应用未能打开文件。".into()),
    }
}

fn preview_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "application/pdf" => Some("pdf"),
        neutron_core::attachments::DOCX_MIME => Some("docx"),
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpeg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        mime if mime.starts_with("text/") => Some("txt"),
        _ => None,
    }
}

#[tauri::command]
pub async fn export_action(window: WebviewWindow, input: Export) -> Result<Value, String> {
    files::main_only(&window)?;
    let profile = crate::data_dir(window.app_handle())?;
    let access = window.state::<ExportAccess>();
    let db = window.state::<Arc<Store>>();
    match input {
        Export::ChooseMarkdown => {
            let Some(path) = choose(&window).await? else {
                return Ok(Value::Null);
            };
            remember(&db, MARKDOWN, &path, &profile)?;
            Ok(json!(path))
        }
        Export::ForgetMarkdown => forget(&db, MARKDOWN),
        Export::ChooseVault => {
            let Some(path) = choose(&window).await? else {
                return Ok(Value::Null);
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("无效的仓库名称。")?;
            let key = format!("vault:{name}");
            if grant(&db, &key)?.is_some_and(|v| v.path != path) {
                return Err("已有同名仓库，请先在设置中移除旧位置。".into());
            }
            remember(&db, &key, &path, &profile)?;
            Ok(json!({"name":name,"path":path}))
        }
        Export::ForgetVault { name } => forget(&db, &format!("vault:{name}")),
        Export::Vaults => vaults(&db),
        Export::VaultFiles { name } => {
            let root = vault_root(&db, &name, &profile)?;
            tokio::task::spawn_blocking(move || entries(&root).map(Value::Array))
                .await
                .map_err(|_| "读取仓库中断。")?
        }
        Export::WriteNote {
            name,
            path,
            method,
            content,
        } => {
            let root = vault_root(&db, &name, &profile)?;
            tokio::task::spawn_blocking(move || {
                write_note(&root, &path, &method, content, &profile)
            })
            .await
            .map_err(|_| "写入笔记中断。")??;
            Ok(Value::Null)
        }
        Export::MakeAssets { path } => {
            check_assets(&access.0.lock().unwrap(), &path, &profile)?;
            if !path.exists() {
                fs::create_dir(&path).map_err(|_| "无法创建图片目录。")?
            }
            check_directory(&path, &profile)?;
            Ok(Value::Null)
        }
        Export::WriteMarkdown { path, data } => {
            let parent = path.parent().ok_or("无效的导出位置。")?;
            let is_document = markdown(&path);
            if is_document {
                let stored = window
                    .state::<Arc<Store>>()
                    .record("preferences", "data.export.markdown.path")?;
                if stored.as_ref().and_then(Value::as_str) != parent.to_str()
                    || !parent.is_absolute()
                {
                    return Err("请在设置中选择 Markdown 导出目录。".into());
                }
                let granted = grant(&db, MARKDOWN)?.is_some_and(|dir| dir.matches(parent));
                if !granted {
                    let Some(authorized) = choose(&window).await? else {
                        return Err("已取消目录授权。".into());
                    };
                    if authorized != parent {
                        return Err("所选位置与导出设置不符，请重新选择。".into());
                    }
                    remember(&db, MARKDOWN, &authorized, &profile)?;
                }
            } else {
                check_assets(&access.0.lock().unwrap(), parent, &profile)?;
            }
            let destination = path.clone();
            tokio::task::spawn_blocking(move || {
                check_directory(destination.parent().ok_or("导出目录无效。")?, &profile)?;
                let bytes = STANDARD.decode(data).map_err(|_| "文件数据不完整。")?;
                if is_document {
                    std::str::from_utf8(&bytes).map_err(|_| "请导出 UTF-8 文本。")?;
                } else if !asset_matches(&destination, &bytes) {
                    return Err("无效的导出图片。".into());
                }
                files::write_new(&destination, &bytes)
            })
            .await
            .map_err(|_| "导出中断。")??;
            if is_document {
                saved(&window, &path);
            }
            Ok(Value::Null)
        }
        Export::AttachmentTargets { mime } => {
            let ext = preview_extension(&mime).ok_or("此附件类型不能交给外部应用。")?;
            files::panel(&window, move |_| {
                Ok(target_list(&attachment_editors(ext)?, true))
            })
            .await
        }
        Export::OpenAttachment { file, target } => {
            if !target.starts_with("native:") {
                return Err("不支持的外部应用。".into());
            }
            let path = files::preview_for_open(&window, file).await?;
            open_editor(&window, path, target).await
        }
        Export::Target {
            path,
            directory,
            open,
        } => {
            let allowed = {
                let grants = access.0.lock().unwrap();
                if directory {
                    grants.selected.as_ref()
                } else {
                    grants.saved.as_ref()
                }
                .is_some_and(|loc| loc.matches(&path))
            };
            if !allowed && !(directory && allowed_directory(&db, &path, &profile)?) {
                return Err("请先通过系统面板选定该目录或保存文件。".into());
            }
            let default = !directory
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some(
                        "md" | "docx"
                            | "pdf"
                            | "txt"
                            | "png"
                            | "jpeg"
                            | "jpg"
                            | "webp"
                            | "gif"
                            | "xlsx"
                    )
                );
            if let Some(target) = open {
                if (directory || default) && target.starts_with("native:") {
                    return open_editor(&window, path, target).await;
                }
                if target != "file_manager" && !(target == "system_default" && default) {
                    return Err("此打开方式不可用。".into());
                }
                files::panel(&window, move |_| {
                    let workspace = NSWorkspace::sharedWorkspace();
                    if directory {
                        let folder = NSString::from_str(path.to_str().ok_or("无法定位所选目录。")?);
                        if !workspace.selectFile_inFileViewerRootedAtPath(None, &folder) {
                            return Err("访达未能打开该目录。".into());
                        }
                        return Ok(Value::Null);
                    }
                    let url = NSURL::from_file_path(path).ok_or("无法定位所选文件。")?;
                    if target == "file_manager" {
                        workspace
                            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
                    } else if !workspace.openURL(&url) {
                        return Err("系统未能打开该项目。".into());
                    }
                    Ok(Value::Null)
                })
                .await
            } else {
                targets(&window, path, directory, default).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new() -> Self {
            let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.context");
            fs::create_dir_all(&parent).unwrap();
            let root = parent
                .canonicalize()
                .unwrap()
                .join(format!("export-test-{}", Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("profile")).unwrap();
            fs::create_dir(root.join("Notes")).unwrap();
            Self(root)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn grants_survive_reopening_and_only_apply_to_the_original_directory() {
        let temp = Sandbox::new();
        let notes = temp.0.join("Notes");
        let profile = temp.0.join("profile");
        let database = profile.join("neutron.sqlite3");
        let target = temp.0.join("中文 导出");
        fs::create_dir(&target).unwrap();
        let shortcut = temp.0.join("shortcut");
        symlink(&notes, &shortcut).unwrap();
        {
            let db = Store::open(&database).unwrap();
            for invalid in [&profile, &temp.0, &shortcut] {
                assert!(remember(&db, MARKDOWN, invalid, &profile).is_err());
            }
            remember(&db, MARKDOWN, &target, &profile).unwrap();
            remember(&db, "vault:Notes", &notes, &profile).unwrap();
        }

        let db = Store::open(&database).unwrap();
        assert!(grant(&db, MARKDOWN).unwrap().unwrap().matches(&target));
        assert_eq!(vault_root(&db, "Notes", &profile).unwrap(), notes);
        assert_eq!(
            vaults(&db).unwrap(),
            json!([{"name":"Notes", "path":notes}])
        );
        assert!(allowed_directory(&db, &target, &profile).unwrap());
        assert!(allowed_directory(&db, &notes, &profile).unwrap());
        assert!(!allowed_directory(&db, &shortcut, &profile).unwrap());
        assert!(!allowed_directory(&db, &profile, &profile).unwrap());
        let document = target.join("保留.md");
        fs::write(&document, "内容").unwrap();
        forget(&db, MARKDOWN).unwrap();
        assert!(grant(&db, MARKDOWN).unwrap().is_none());
        assert!(!allowed_directory(&db, &target, &profile).unwrap());
        assert_eq!(fs::read_to_string(&document).unwrap(), "内容");

        fs::rename(&notes, temp.0.join("moved")).unwrap();
        fs::create_dir(&notes).unwrap();
        assert!(!allowed_directory(&db, &notes, &profile).unwrap());
        assert!(vault_root(&db, "Notes", &profile).is_err());
        remember(&db, "vault:Notes", &notes, &profile).unwrap();
        assert_eq!(vault_root(&db, "Notes", &profile).unwrap(), notes);
        forget(&db, "vault:Notes").unwrap();
        assert!(vault_root(&db, "Notes", &profile).is_err());
        assert_eq!(vaults(&db).unwrap(), json!([]));
        assert!(notes.is_dir());
    }

    #[test]
    fn attachment_menu_finds_the_system_reader_before_creating_a_preview() {
        objc2::rc::autoreleasepool(|_| {
            for mime in ["text/plain", "application/pdf", "image/png"] {
                let ext = preview_extension(mime).unwrap();
                let apps = attachment_editors(ext).unwrap();
                let targets = target_list(&apps, true);
                assert!(
                    targets[0]["name"]
                        .as_str()
                        .is_some_and(|name| !name.is_empty()),
                    "{mime}"
                );
                assert_eq!(targets[1]["kind"], "file_manager");
            }
        });
    }

    #[test]
    fn external_editor_targets_hide_paths_and_require_current_associations() {
        let temp = Sandbox::new();
        let editor = |name: &str, default| Editor {
            id: format!("native:{name}"),
            name: name.into(),
            app: NSURL::from_file_path(temp.0.join(format!("{name}.app"))).unwrap(),
            default,
        };
        let editors = vec![editor("浏览器", true), editor("编辑器", false)];
        assert_eq!(
            target_list(&editors, true),
            json!([
                {"kind":"system_default","id":"system_default","name":"浏览器"},
                {"kind":"file_manager","id":"file_manager"},
                {"kind":"application","id":"native:编辑器","name":"编辑器"}
            ])
        );
        assert_eq!(target_list(&editors, false).as_array().unwrap().len(), 2);
        assert_eq!(
            resolve_editor(editors, "native:编辑器").unwrap().name,
            "编辑器"
        );
        assert!(resolve_editor(vec![editor("浏览器", true)], "native:编辑器").is_err());
        assert!(resolve_editor(vec![editor("编辑器", false)], "/arbitrary.app").is_err());
    }

    #[test]
    fn exports_only_inside_selected_vault_and_honors_append_prepend_and_replace() {
        let temp = Sandbox::new();
        let root = temp.0.join("Notes");
        let profile = temp.0.join("profile");
        fs::create_dir(root.join("研究")).unwrap();
        let relative = "研究/数学.md";
        let path = root.join(relative);
        let write =
            |method: &str, text: &str| write_note(&root, relative, method, text.into(), &profile);
        write("3", "中").unwrap();
        write("1", "后").unwrap();
        write("2", "前").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "前中后");
        write("3", "替换").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "替换");
        fs::create_dir(root.join(".private")).unwrap();
        fs::write(root.join("other.txt"), "other").unwrap();
        symlink(&profile, root.join("outside")).unwrap();
        let listed = entries(&root).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(
            listed
                .iter()
                .any(|item| item["path"] == relative && item["type"] == "markdown")
        );
        for candidate in [
            "../profile/a.md",
            "outside/b.md",
            "/absolute.md",
            ".private/c.md",
            "file.md/../evil.md",
            "file.command",
        ] {
            assert!(write_note(&root, candidate, "3", "invalid".into(), &profile).is_err());
        }
        assert_eq!(fs::read_dir(&profile).unwrap().count(), 0);
    }

    #[test]
    fn refuses_aliases_and_stale_access_after_files_move() {
        let temp = Sandbox::new();
        let root = temp.0.join("Notes");
        let profile = temp.0.join("profile");
        let document = root.join("note.md");
        let protected = profile.join("private.md");
        fs::write(&protected, "preserve").unwrap();
        symlink(&protected, &document).unwrap();
        assert!(write_note(&root, "note.md", "3", "x".into(), &profile).is_err());
        fs::remove_file(&document).unwrap();
        fs::hard_link(&protected, &document).unwrap();
        assert!(write_note(&root, "note.md", "2", "x".into(), &profile).is_err());
        assert_eq!(fs::read_to_string(&protected).unwrap(), "preserve");
        let location = Location::capture(&root).unwrap();
        assert!(location.matches(&root));
        fs::rename(&root, temp.0.join("moved")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(!location.matches(&root));
    }

    #[test]
    fn sidecar_images_require_the_saved_markdown_and_matching_format() {
        let temp = Sandbox::new();
        let root = temp.0.join("Notes");
        let profile = temp.0.join("profile");
        let file = root.join("title.md");
        fs::write(&file, "# sample").unwrap();
        let grants = Grants {
            saved: Location::capture(&file).ok(),
            ..Default::default()
        };
        check_assets(&grants, &root.join("assets"), &profile).unwrap();
        assert!(check_assets(&grants, &profile.join("assets"), &profile).is_err());
        let image = root
            .join("assets")
            .join(format!("img-{}.png", Uuid::new_v4()));
        assert!(asset_matches(&image, b"\x89PNG\r\n\x1a\n"));
        assert!(!asset_matches(&image, b"not a png"));
        assert!(!asset_matches(Path::new("other.png"), b"\x89PNG\r\n\x1a\n"));
        fs::rename(&file, root.join("renamed.md")).unwrap();
        assert!(check_assets(&grants, &root.join("assets"), &profile).is_err());
    }
}
