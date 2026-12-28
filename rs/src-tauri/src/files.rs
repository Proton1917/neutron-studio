use base64::{Engine, engine::general_purpose::STANDARD};
use neutron_core::{model::Attachment, store::Store};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{
    AppHandle, Builder, Manager, WebviewWindow, Wry,
    http::{Method, Request, Response},
};
use uuid::Uuid;

use neutron_core::attachments::{DOCX_MIME, MAX_ATTACHMENT_BYTES as LIMIT, read_docx};
const BLOCKED: &str = "此窗口没有访问附件的权限。";

pub(crate) fn main_only(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(BLOCKED.into())
    }
}

pub(crate) async fn panel<T: Send + 'static>(
    window: &WebviewWindow,
    show: impl FnOnce(MainThreadMarker) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    main_only(window)?;
    crate::desktop::on_main(window, show).await
}

fn stores(app: &AppHandle) -> (Arc<Store>, Arc<Store>) {
    (
        app.state::<Arc<Store>>().inner().clone(),
        app.state::<crate::Temporary>().store.clone(),
    )
}

fn attachment(dbs: &(Arc<Store>, Arc<Store>), id: &str, index: u32) -> Result<Attachment, String> {
    if let Some(file) = dbs.0.file_attachment(id, index)? {
        return Ok(file);
    }
    dbs.1
        .file_attachment(id, index)?
        .ok_or_else(|| "附件不存在或已删除。".into())
}

#[tauri::command]
pub async fn file_attachment(
    window: WebviewWindow,
    message_id: String,
    index: u32,
) -> Result<Attachment, String> {
    main_only(&window)?;
    let dbs = stores(window.app_handle());
    tokio::task::spawn_blocking(move || attachment(&dbs, &message_id, index))
        .await
        .map_err(|_| "附件读取中断。")?
}

#[tauri::command]
pub async fn file_index(
    window: WebviewWindow,
    message_id: Option<String>,
) -> Result<Vec<Value>, String> {
    main_only(&window)?;
    let dbs = stores(window.app_handle());
    tokio::task::spawn_blocking(move || {
        let entries = dbs.0.file_index(message_id.as_deref())?;
        // Private conversations may preview their own files, but never join the permanent library.
        if entries.is_empty() && message_id.is_some() {
            return dbs.1.file_index(message_id.as_deref());
        }
        Ok(entries)
    })
    .await
    .map_err(|_| "附件列表读取中断。")?
}

fn image_slot<'a>(label: &str, request: &'a Request<Vec<u8>>) -> Option<(&'a str, Option<u32>)> {
    let uri = request.uri();
    if label != "main"
        || request.method() != Method::GET
        || uri.scheme_str()? != "rsfile"
        || uri.authority()?.as_str() != "localhost"
        || uri.query().is_some()
    {
        return None;
    }
    let (id, slot) = uri.path().strip_prefix('/')?.split_once('/')?;
    if slot == "item" && Uuid::parse_str(id).is_ok() {
        return Some((id, None));
    }
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || !slot.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((id, Some(slot.parse().ok()?)))
}

fn docx_bytes(data: &str) -> Result<Vec<u8>, String> {
    read_docx(data, false)?;
    STANDARD
        .decode(data)
        .map_err(|_| "DOCX 数据不完整。".into())
}

fn image_bytes(file: &Attachment) -> Result<Vec<u8>, String> {
    if file.data.len() > LIMIT.div_ceil(3) * 4 {
        return Err("图片超过 100 MiB。".into());
    }
    let bytes = STANDARD
        .decode(&file.data)
        .map_err(|_| "图片数据不完整。")?;
    let valid = match file.mime.as_str() {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    };
    if valid && bytes.len() <= LIMIT {
        Ok(bytes)
    } else {
        Err("图片格式不受支持或文件损坏。".into())
    }
}

fn image_response(file: Attachment) -> Option<Response<Vec<u8>>> {
    let bytes = image_bytes(&file).ok()?;
    Response::builder()
        .header("Content-Type", file.mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .header("Content-Security-Policy", "default-src 'none'")
        .body(bytes)
        .ok()
}

pub fn configure(builder: Builder<Wry>) -> Builder<Wry> {
    builder
        .manage(Previews::default())
        .register_asynchronous_uri_scheme_protocol("rsfile", |ctx, request, responder| {
            let missing = || {
                Response::builder()
                    .status(404)
                    .body(Vec::<u8>::new())
                    .unwrap()
            };
            let Some((id, index)) = image_slot(ctx.webview_label(), &request) else {
                responder.respond(missing());
                return;
            };
            let dbs = stores(ctx.app_handle());
            let id = id.to_owned();
            tauri::async_runtime::spawn_blocking(move || {
                let image = match index {
                    Some(index) => attachment(&dbs, &id, index),
                    None => dbs.0.read_file_item(&id),
                }
                .ok()
                .and_then(image_response);
                responder.respond(image.unwrap_or_else(missing));
            });
        })
}

#[derive(Deserialize)]
pub struct ItemRequest {
    action: String,
    id: Option<String>,
    name: Option<String>,
    mime: Option<String>,
    data: Option<String>,
}

fn item(db: &Store, input: ItemRequest) -> Result<Value, String> {
    if input.action == "list" {
        return Ok(Value::Array(db.file_items(None)?));
    }
    if input.action == "import" {
        let name = filename(input.name.as_deref().ok_or("文件名缺失。")?)?;
        let mime = input.mime.as_deref().ok_or("文件格式缺失。")?;
        let data = input.data.ok_or("文件内容缺失。")?;
        if data.len() > LIMIT.div_ceil(3) * 4 {
            return Err("文件超过 100 MiB。".into());
        }
        let bytes = match mime {
            DOCX_MIME => docx_bytes(&data)?,
            "application/pdf" => {
                neutron_core::attachments::read_pdf(&data, false)?;
                STANDARD.decode(data).map_err(|_| "PDF 文件无效。")?
            }
            "text/plain" => {
                let bytes = STANDARD.decode(data).map_err(|_| "文本数据无效。")?;
                if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
                    return Err("请提供 UTF-8 文本。".into());
                }
                bytes
            }
            _ => image_bytes(&Attachment {
                layout: None,
                name: name.to_owned(),
                mime: mime.to_owned(),
                data,
            })?,
        };
        if bytes.is_empty() || bytes.len() > LIMIT {
            return Err("文件为空或超过 100 MiB。".into());
        }
        return db.add_file_item(name, mime, &bytes);
    }
    let id = input.id.as_deref().ok_or("文件标识缺失。")?;
    match input.action.as_str() {
        "get" => db
            .file_items(Some(id))?
            .pop()
            .ok_or_else(|| "文件不存在。".into()),
        "read" => Ok(json!(db.read_file_item(id)?)),
        action => db.update_file_item(id, action, input.name.as_deref()),
    }
}

#[tauri::command]
pub async fn file_item(window: WebviewWindow, input: ItemRequest) -> Result<Value, String> {
    main_only(&window)?;
    let db = window.state::<Arc<Store>>().inner().clone();
    tokio::task::spawn_blocking(move || item(&db, input))
        .await
        .map_err(|_| "文件操作中断。")?
}

fn filename(name: &str) -> Result<&str, String> {
    if name.trim().is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        Err("请使用不含路径的文件名。".into())
    } else {
        Ok(name)
    }
}

// Only AppKit can supply paths. A renderer-provided starting directory is never accepted.
pub(crate) fn select(
    mtm: MainThreadMarker,
    folder: bool,
    multiple: bool,
    extensions: &[String],
) -> Result<Vec<PathBuf>, String> {
    let dialog = NSOpenPanel::openPanel(mtm);
    dialog.setCanChooseDirectories(folder);
    dialog.setCanChooseFiles(!folder);
    dialog.setAllowsMultipleSelection(!folder && multiple);
    if !folder
        && !extensions.is_empty()
        && extensions
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        let types = extensions
            .iter()
            .map(|s| NSString::from_str(s))
            .collect::<Vec<_>>();
        #[allow(deprecated)]
        dialog.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
    }
    match dialog.runModal() {
        code if code == NSModalResponseCancel => Ok(Vec::new()),
        code if code == NSModalResponseOK => dialog
            .URLs()
            .iter()
            .map(|url| {
                url.to_file_path()
                    .ok_or_else(|| "无法读取所选文件位置。".into())
            })
            .collect(),
        _ => Err("系统文件选择面板未能打开。".into()),
    }
}

fn read_selected(paths: Vec<PathBuf>) -> Result<Value, String> {
    let mut remaining = LIMIT;
    let mut result = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("文件名无法识别。")?;
        filename(name)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|_| format!("无法打开「{name}」，请选择可读取的普通文件。"))?;
        let meta = file
            .metadata()
            .map_err(|_| format!("无法读取「{name}」的属性。"))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(format!("「{name}」不是可读的非空文件。"));
        }
        if meta.len() > remaining as u64 {
            return Err("附件合计不能超过 100 MiB。".into());
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(meta.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| format!("「{name}」读取失败。"))?;
        if bytes.len() as u64 != meta.len() {
            return Err(format!("读取时「{name}」已改变，请重新选择。"));
        }
        remaining -= bytes.len();
        result.push(json!({ "name": name, "data": STANDARD.encode(bytes) }));
    }
    Ok(Value::Array(result))
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW_ANY)
        .open(path)
        .map_err(|_| "无法创建文件。")?;
    if out.write_all(bytes).and_then(|()| out.sync_all()).is_err() {
        let _ = fs::remove_file(path);
        return Err("文件未写入，请检查可用空间。".into());
    }
    Ok(())
}

pub(crate) fn save_selected(path: &Path, profile: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("未选择保存位置。")?
        .canonicalize()
        .map_err(|_| "无法定位保存目录。")?;
    if parent.starts_with(profile.canonicalize().map_err(|_| "无法核实资料目录。")?) {
        return Err("请将文件另存到应用资料目录以外的位置。".into());
    }
    let target = parent.join(path.file_name().ok_or("文件名为空。")?);
    if let Ok(meta) = target.symlink_metadata()
        && (!meta.is_file() || meta.nlink() != 1)
    {
        return Err("不能覆盖链接或特殊文件。".into());
    }
    let staging = parent.join(format!(".neutron-save-{}", Uuid::new_v4()));
    write_new(&staging, bytes)?;
    if fs::rename(&staging, target).is_err() {
        let _ = fs::remove_file(staging);
        return Err("保存失败，已保留原文件。".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn file_save(
    window: WebviewWindow,
    name: String,
    data: String,
) -> Result<Option<String>, String> {
    filename(&name)?;
    let profile = crate::data_dir(window.app_handle())?;
    let dest = panel(&window, move |mtm| {
        let dialog = NSSavePanel::savePanel(mtm);
        dialog.setCanCreateDirectories(true);
        dialog.setNameFieldStringValue(&NSString::from_str(&name));
        match dialog.runModal() {
            code if code == NSModalResponseCancel => Ok(None),
            code if code == NSModalResponseOK => dialog
                .URL()
                .and_then(|url| url.to_file_path())
                .map(Some)
                .ok_or_else(|| "未选择保存位置。".into()),
            _ => Err("系统保存面板未能打开。".into()),
        }
    })
    .await?;
    let Some(dest) = dest else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || {
        let bytes = STANDARD.decode(data).map_err(|_| "文件数据不完整。")?;
        save_selected(&dest, &profile, &bytes)?;
        crate::export::saved(&window, &dest);
        Ok(Some(dest.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|_| "文件保存中断。")?
}

#[derive(Default)]
struct Previews(Mutex<Vec<PathBuf>>);

impl Drop for Previews {
    fn drop(&mut self) {
        if let Ok(paths) = self.0.get_mut() {
            for path in paths.drain(..) {
                let _ = fs::remove_file(&path);
                if let Some(dir) = path.parent() {
                    let _ = fs::remove_dir(dir);
                }
            }
        }
    }
}

fn preview(profile: &Path, file: Attachment) -> Result<PathBuf, String> {
    let name = filename(&file.name)?;
    let (ext, bytes) = match file.mime.as_str() {
        DOCX_MIME => ("docx", docx_bytes(&file.data)?),
        "application/pdf" => {
            neutron_core::attachments::read_pdf(&file.data, false)?;
            (
                "pdf",
                STANDARD
                    .decode(&file.data)
                    .map_err(|_| "PDF 数据不完整。")?,
            )
        }
        "image/png" | "image/jpeg" | "image/webp" | "image/gif" => {
            (&file.mime[6..], image_bytes(&file)?)
        }
        "text/plain" => ("txt", file.data.as_bytes().to_vec()),
        _ => return Err("此文件格式无法安全打开。".into()),
    };
    if bytes.len() > LIMIT {
        return Err("附件超过 100 MiB。".into());
    }
    let dir = profile.join(format!(".preview-{}", Uuid::new_v4()));
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|_| "不能创建预览目录。")?;
    // Never pass the sender's extension to Launch Services.
    let path = dir.join(name).with_extension(ext);
    if let Err(error) = write_new(&path, &bytes) {
        let _ = fs::remove_dir(dir);
        return Err(error);
    }
    Ok(path)
}

pub(crate) async fn preview_for_open(
    window: &WebviewWindow,
    file: Attachment,
) -> Result<PathBuf, String> {
    main_only(window)?;
    let profile = crate::data_dir(window.app_handle())?;
    let path = tokio::task::spawn_blocking(move || preview(&profile, file))
        .await
        .map_err(|_| "预览已中断。")??;
    window
        .state::<Previews>()
        .0
        .lock()
        .map_err(|_| "预览记录中断。")?
        .push(path.clone());
    Ok(path)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Open {
    Select {
        multiple: bool,
        extensions: Vec<String>,
    },
    Folder,
    Preview {
        file: Attachment,
        reveal: bool,
    },
}

#[tauri::command]
pub async fn file_open(window: WebviewWindow, input: Open) -> Result<Value, String> {
    main_only(&window)?;
    match input {
        Open::Select {
            multiple,
            extensions,
        } => {
            let paths = panel(&window, move |mtm| {
                select(mtm, false, multiple, &extensions)
            })
            .await?;
            tokio::task::spawn_blocking(move || read_selected(paths))
                .await
                .map_err(|_| "文件读取中断。")?
        }
        Open::Folder => {
            let paths = panel(&window, |mtm| select(mtm, true, false, &[])).await?;
            let Some(path) = paths.first() else {
                return Ok(Value::Null);
            };
            crate::export::selected(&window, path);
            crate::profile::selected(&window, path);
            Ok(json!(path))
        }
        Open::Preview { file, reveal } => {
            let path = preview_for_open(&window, file).await?;
            panel(&window, move |_| {
                let url = NSURL::from_file_path(path).ok_or("无法定位预览文件。")?;
                let desktop = NSWorkspace::sharedWorkspace();
                if reveal {
                    desktop.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
                } else if !desktop.openURL(&url) {
                    return Err("系统未能打开此附件。".into());
                }
                Ok(Value::Null)
            })
            .await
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
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.context/tmp")
                .join(format!("files-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn image_protocol_restricts_webview_method_slot_and_file_content() {
        let request = |url: &str| Request::get(url).body(Vec::new()).unwrap();
        let input = request("rsfile://localhost/message-1/1");
        assert_eq!(image_slot("main", &input), Some(("message-1", Some(1))));
        assert!(image_slot("preview", &input).is_none());
        assert!(
            image_slot(
                "main",
                &Request::post("rsfile://localhost/a/0")
                    .body(vec![])
                    .unwrap()
            )
            .is_none()
        );
        for url in [
            "rsfile://other/message/1",
            "rsfile://localhost/a/4294967296",
            "rsfile://localhost/a/1?other",
            "rsfile://localhost/../1",
            "rsfile://localhost/a/file",
            "rsfile://localhost/%2F/2",
            "rsfile://localhost/unknown/item",
        ] {
            assert!(image_slot("main", &request(url)).is_none());
        }
        let bad = Attachment {
            layout: None,
            name: "image.png".into(),
            mime: "image/png".into(),
            data: STANDARD.encode(b"<script>"),
        };
        assert!(image_response(bad).is_none());
        let png = include_bytes!("../../../build/icons/128x128.png");
        let response = image_response(Attachment {
            layout: None,
            name: "02.png".into(),
            mime: "image/png".into(),
            data: STANDARD.encode(png),
        })
        .unwrap();
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(&response.into_body(), png);
    }

    #[test]
    fn native_selection_save_and_preview_do_not_follow_links_or_execute_input_names() {
        let scope = Sandbox::new();
        let user = scope.0.join("picked.txt");
        let alt = scope.0.join("link.txt");
        let profile = scope.0.join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(&user, "已选择").unwrap();
        symlink(&user, &alt).unwrap();
        assert!(read_selected(vec![alt.clone()]).is_err());
        assert!(save_selected(&alt, &profile, b"bad").is_err());
        assert!(save_selected(&profile.join("neutron.sqlite3"), &profile, b"bad").is_err());
        assert_eq!(fs::read_to_string(&user).unwrap(), "已选择");
        save_selected(&user, &profile, "保存完成".as_bytes()).unwrap();
        let raw = read_selected(vec![user]).unwrap();
        assert_eq!(raw[0]["data"], STANDARD.encode("保存完成"));
        assert!(raw[0].get("path").is_none());
        let file = Attachment {
            layout: None,
            name: "script.command".into(),
            mime: "text/plain".into(),
            data: "test".into(),
        };
        let path = preview(&profile, file.clone()).unwrap();
        assert_eq!(path.extension().unwrap(), "txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "test");
        assert!(
            preview(
                &profile,
                Attachment {
                    name: "../unsafe.txt".into(),
                    ..file
                }
            )
            .is_err()
        );
        let viewed = Previews::default();
        viewed.0.lock().unwrap().push(path.clone());
        drop(viewed);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn docx_original_survives_message_library_backup_preview_and_save() {
        use neutron_core::model::{Message, Role};

        let scope = Sandbox::new();
        let profile = scope.0.join("profile");
        fs::create_dir(&profile).unwrap();
        let docx = include_bytes!("../../tests/compare/fixtures/04.docx");
        let picked = scope.0.join("数学原件.docx");
        fs::write(&picked, docx).unwrap();
        let selection = read_selected(vec![picked]).unwrap();
        let data = selection[0]["data"].as_str().unwrap().to_owned();
        assert_eq!(
            crate::attachments::docx_read(data.clone(), false)
                .await
                .unwrap(),
            ""
        );
        assert_eq!(
            crate::attachments::docx_read(data.clone(), true)
                .await
                .unwrap(),
            "方格覆盖\n排列数\t120\n5!=120"
        );
        let db = Store::open(&profile.join("source.sqlite3")).unwrap();
        let file = item(
            &db,
            ItemRequest {
                action: "import".into(),
                id: None,
                name: Some("数学原件.docx".into()),
                mime: Some(DOCX_MIME.into()),
                data: Some(data.clone()),
            },
        )
        .unwrap();
        assert_eq!(file["size"], docx.len());
        let id = file["id"].as_str().unwrap();
        let question = Message {
            id: "question".into(),
            topic_id: "default".into(),
            attachments: vec![db.read_file_item(id).unwrap()],
            ..Default::default()
        };
        let answer = Message {
            id: "answer".into(),
            topic_id: question.topic_id.clone(),
            parent_id: Some(question.id.clone()),
            role: Role::Assistant,
            ..Default::default()
        };
        db.begin(Some(&question), &[answer]).unwrap();
        let archive = scope.0.join("complete.nsrs");
        db.export_backup(&archive, false).unwrap();
        drop(db);

        let restored = profile.join("restored.sqlite3");
        let db = Store::open(&restored).unwrap();
        db.restore_backup(&archive, &scope.0.join("previous.nsrs"))
            .unwrap();
        drop(db);
        let db = Store::open(&restored).unwrap();
        let index = db.file_index(Some(&question.id)).unwrap();
        assert_eq!(db.file_index(None).unwrap(), index);
        assert_eq!(index[0]["size"], docx.len());
        assert_eq!(index[0]["mime"], DOCX_MIME);
        assert!(index[0].get("data").is_none());
        assert_eq!(db.file_items(Some(id)).unwrap()[0], file);
        let original = db.file_attachment(&question.id, 0).unwrap().unwrap();
        assert_eq!(original, db.read_file_item(id).unwrap());
        assert_eq!(original.data, data);
        assert!(image_response(original.clone()).is_none());
        let saved = scope.0.join("另存原件.docx");
        save_selected(&saved, &profile, &STANDARD.decode(&original.data).unwrap()).unwrap();
        assert_eq!(fs::read(saved).unwrap(), docx);
        let path = preview(
            &profile,
            Attachment {
                name: "不可信后缀.command".into(),
                ..original
            },
        )
        .unwrap();
        assert_eq!(path.extension().unwrap(), "docx");
        assert_eq!(fs::read(&path).unwrap(), docx);
    }

    #[test]
    fn invalid_docx_cannot_enter_the_library_or_create_a_preview() {
        let scope = Sandbox::new();
        let db = Store::open(Path::new(":memory:")).unwrap();
        let file = Attachment {
            layout: None,
            name: "invalid.docx".into(),
            mime: DOCX_MIME.into(),
            data: STANDARD.encode(b"PK\x03\x04invalid"),
        };
        assert!(
            item(
                &db,
                ItemRequest {
                    action: "import".into(),
                    id: None,
                    name: Some(file.name.clone()),
                    mime: Some(file.mime.clone()),
                    data: Some(file.data.clone()),
                }
            )
            .is_err()
        );
        assert!(db.file_items(None).unwrap().is_empty());
        assert!(preview(&scope.0, file).is_err());
        assert_eq!(fs::read_dir(&scope.0).unwrap().count(), 0);
    }

    #[test]
    fn imported_pdf_and_image_keep_original_content_after_reopen() {
        let scope = Sandbox::new();
        let path = scope.0.join("library.sqlite3");
        let db = Store::open(&path).unwrap();
        let pdf = include_bytes!("../../tests/compare/fixtures/03.pdf");
        let png = include_bytes!("../../../build/icons/128x128.png");
        for (name, mime, bytes) in [
            ("03.pdf", "application/pdf", pdf.as_slice()),
            ("02.png", "image/png", png.as_slice()),
        ] {
            let result = item(
                &db,
                ItemRequest {
                    action: "import".into(),
                    id: None,
                    name: Some(name.into()),
                    mime: Some(mime.into()),
                    data: Some(STANDARD.encode(bytes)),
                },
            )
            .unwrap();
            assert_eq!(result["size"], bytes.len());
            assert!(result.get("content").is_none());
        }
        let id = db
            .file_items(None)
            .unwrap()
            .into_iter()
            .find(|row| row["name"] == "03.pdf")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        db.update_file_item(&id, "trash", None).unwrap();
        drop(db);
        let db = Store::open(&path).unwrap();
        assert!(
            db.file_items(Some(&id)).unwrap()[0]
                .get("deletedAt")
                .is_some()
        );
        db.update_file_item(&id, "restore", None).unwrap();
        for row in db.file_items(None).unwrap() {
            let file = db.read_file_item(row["id"].as_str().unwrap()).unwrap();
            if file.mime == "image/png" {
                assert_eq!(image_bytes(&file).unwrap(), png);
            } else {
                assert_eq!(STANDARD.decode(&file.data).unwrap(), pdf);
                assert_eq!(
                    neutron_core::attachments::read_pdf(&file.data, true)
                        .unwrap()
                        .text
                        .trim(),
                    "数学家：方格覆盖 120 个排列"
                );
            }
        }
    }
}
