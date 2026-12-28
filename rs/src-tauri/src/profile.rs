//! The default RS folder owns the profile selection. Only preboot touches a closed database.
use block2::RcBlock;
use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn};
use objc2_foundation::{NSDate, NSSet, NSString};
use objc2_web_kit::{
    WKWebView, WKWebsiteDataTypeCookies, WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeFetchCache,
    WKWebsiteDataTypeIndexedDBDatabases, WKWebsiteDataTypeLocalStorage,
    WKWebsiteDataTypeMemoryCache, WKWebsiteDataTypeSessionStorage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;

pub static MAINTENANCE: Mutex<()> = Mutex::new(());
static RESTARTING: AtomicBool = AtomicBool::new(false);
const DATABASE: &str = "neutron.sqlite3";
const LOCK: &str = "neutron.sqlite3.lock";
const LOCATION: &str = ".rs-profile.json";
const FILES: &[&str] = &[
    "settings.json",
    "mcp.json",
    "window-bounds.json",
    "neutron.sqlite3-journal",
    "neutron.sqlite3-wal",
    DATABASE,
];
const BUSY: &str = "已有资料维护操作正在进行，请稍后重试。";
const UNSAFE: &str = "资料位置或文件已改变，不能使用链接或特殊文件。";

pub fn ensure_available(dir: &Path) -> Result<(), String> {
    if RESTARTING.load(Ordering::Acquire) {
        return Err("即将重新启动，请稍后重试。".into());
    }
    folder(dir).map(|_| ())
}

fn idle() -> Result<(), String> {
    if neutron_core::power::has_activity() {
        return Err("请等待当前任务完成，或先停止任务再试。".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    path: PathBuf,
    device: u64,
    inode: u64,
}

fn location(path: &Path, meta: &fs::Metadata) -> Location {
    Location {
        path: path.to_owned(),
        device: meta.dev(),
        inode: meta.ino(),
    }
}

fn folder(path: &Path) -> Result<Location, String> {
    let meta = path.symlink_metadata().map_err(|_| "无法读取资料目录。")?;
    if !meta.is_dir()
        || path.parent().is_none()
        || path.canonicalize().as_deref().ok() != Some(path)
    {
        return Err(UNSAFE.into());
    }
    Ok(location(path, &meta))
}

fn open_file(path: &Path) -> Result<Option<File>, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UNSAFE.into()),
    };
    let meta = file.metadata().map_err(|_| UNSAFE)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(UNSAFE.into());
    }
    Ok(Some(file))
}

fn regular(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(UNSAFE.into()),
    }
}

// Pin the parent through unlink. A moved folder must never redirect cleanup into its replacement.
fn remove_owned(parent: &Location, path: &Path, expected: &fs::Metadata) -> Result<(), String> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY)
        .open(&parent.path)
        .map_err(|_| UNSAFE)?;
    if path.parent() != Some(&parent.path)
        || location(&parent.path, &dir.metadata().map_err(|_| UNSAFE)?) != *parent
    {
        return Err(UNSAFE.into());
    }
    let name = std::ffi::CString::new(path.file_name().ok_or(UNSAFE)?.as_encoded_bytes())
        .map_err(|_| UNSAFE)?;
    let fd = dir.as_raw_fd();
    let mut actual = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fstatat initializes stat on success. The filename contains just one component.
    if unsafe {
        libc::fstatat(
            fd,
            name.as_ptr(),
            actual.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(UNSAFE.into());
    }
    let actual = unsafe { actual.assume_init() };
    if actual.st_dev as u64 != expected.dev()
        || actual.st_ino != expected.ino()
        || actual.st_mode & libc::S_IFMT != libc::S_IFREG
        || actual.st_nlink != 1
    {
        return Err(UNSAFE.into());
    }
    if unsafe { libc::unlinkat(fd, name.as_ptr(), 0) } != 0 {
        return Err("文件清理失败，请检查目录权限。".into());
    }
    Ok(())
}

fn database(dir: &Path) -> Result<Location, String> {
    let path = dir.join(DATABASE);
    let mut file = open_file(&path)?.ok_or("未找到 RS 资料库。")?;
    let mut header = [0; 72];
    if file.read_exact(&mut header).is_err()
        || &header[..16] != b"SQLite format 3\0"
        || &header[68..] != b"NSRS"
    {
        return Err("请选择空目录或已有的 RS 资料目录。".into());
    }
    Ok(location(&path, &file.metadata().map_err(|_| UNSAFE)?))
}

fn lease(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "无法锁定资料目录。")?;
    let meta = file.metadata().map_err(|_| UNSAFE)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(UNSAFE.into());
    }
    file.try_lock()
        .map_err(|_| "资料目录正在使用，请先关闭其他 RS 实例。")?;
    Ok(file)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Boot {
    current: Location,
    pending: Option<Change>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Change {
    Reset {
        db: Location,
    },
    Relocate {
        target: Location,
        copy: bool,
        existing: Option<Location>,
    },
}

fn save(base: &Path, state: &Boot) -> Result<(), String> {
    let temporary = base.join(format!(".profile-{}.tmp", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW_ANY)
        .open(&temporary)
        .map_err(|_| "无法写入资料目录设置。")?;
    let result = (|| -> io::Result<()> {
        serde_json::to_writer(&mut file, state)?;
        file.sync_all()?;
        fs::rename(&temporary, base.join(LOCATION))?;
        File::open(base)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(|_| "无法保存资料目录设置。".into())
}

fn check_files(dir: &Path) -> Result<(), String> {
    for name in FILES.iter().copied().chain(["neutron.sqlite3-shm", LOCK]) {
        regular(&dir.join(name))?;
    }
    Ok(())
}

fn inspect(
    base: &Path,
    source: &Path,
    target: &Path,
    isolated: bool,
) -> Result<Option<Location>, &'static str> {
    if !target.is_absolute() {
        return Err("target_not_absolute");
    }
    if target.parent().is_none() {
        return Err("target_root");
    }
    if target == source {
        return Err("same_path");
    }
    if target.starts_with(source) {
        return Err("target_inside_source");
    }
    if source.starts_with(target) {
        return Err("target_contains_source");
    }
    if isolated && target.parent() != base.parent()
        || target != base && (target.starts_with(base) || base.starts_with(target))
        || target.components().any(|c| {
            let part = c.as_os_str().to_string_lossy().to_ascii_lowercase();
            matches!(
                part.as_str(),
                "cherrystudio" | ".cherrystudio" | "neutron studio" | "cherrystudio personal"
            ) || part.ends_with(".app")
        })
        || !isolated
            && [
                "/System",
                "/Library",
                "/Applications",
                "/usr",
                "/private",
                "/bin",
                "/sbin",
            ]
            .iter()
            .any(|path| target.starts_with(path))
    {
        return Err("target_protected");
    }
    if !isolated
        && std::env::home_dir().is_some_and(|home| {
            target == home
                || [
                    "Desktop",
                    "Documents",
                    "Downloads",
                    "Pictures",
                    "Music",
                    "Movies",
                    "Library",
                ]
                .iter()
                .any(|part| target == home.join(part))
        })
    {
        return Err("target_protected");
    }
    folder(target).map_err(|_| "target_not_directory")?;
    for parent in target.ancestors() {
        if parent.join("Data/cherrystudio.sqlite").exists()
            || parent.join("cherrystudio.sqlite").exists()
        {
            return Err("target_protected");
        }
        if isolated && Some(parent) == base.parent() {
            break;
        }
    }
    let name = std::ffi::CString::new(target.as_os_str().as_encoded_bytes())
        .map_err(|_| "target_not_directory")?;
    if unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return Err("target_parent_unwritable");
    }
    let mut entries = fs::read_dir(target).map_err(|_| "target_not_directory")?;
    if entries.next().is_none() {
        return Ok(None);
    }
    if target.join("SingletonLock").symlink_metadata().is_ok()
        || target.join("SingletonSocket").symlink_metadata().is_ok()
    {
        return Err("target_in_use");
    }
    check_files(target).map_err(|_| "target_protected")?;
    if let Some(lock) = open_file(&target.join(LOCK)).map_err(|_| "target_protected")? {
        lock.try_lock().map_err(|_| "target_in_use")?;
    }
    database(target).map(Some).map_err(|_| "target_not_empty")
}

fn copy_files(source: &Path, target: &Location) -> Result<(), String> {
    check_files(source)?;
    database(source)?;
    let mut created = Vec::new();
    let result = (|| {
        // The exclusive store leases cover both the original database and its WAL.
        for name in FILES {
            let Some(mut src) = open_file(&source.join(name))? else {
                continue;
            };
            let path = target.path.join(name);
            let mut dst = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW_ANY)
                .open(&path)
                .map_err(|_| "目标目录已改变，未覆盖已有文件。")?;
            created.push((path, dst.metadata().map_err(|_| UNSAFE)?));
            let bytes = io::copy(&mut src, &mut dst).map_err(|_| "复制资料失败，已保留原目录。")?;
            if src.metadata().map_err(|_| UNSAFE)?.len() != bytes || dst.sync_all().is_err() {
                return Err("资料复制未完成，已保留原目录。".into());
            }
        }
        if folder(&target.path)? != *target {
            return Err(UNSAFE.into());
        }
        database(&target.path)?;
        File::open(&target.path)
            .and_then(|f| f.sync_all())
            .map_err(|_| "无法保存复制的资料。".into())
    })();
    if result.is_err() {
        for (path, meta) in created {
            remove_owned(target, &path, &meta)?;
        }
    }
    result
}

fn apply(
    base: &Path,
    current: &Location,
    change: Change,
    isolated: bool,
) -> Result<Location, String> {
    if folder(&current.path)? != *current {
        return Err(UNSAFE.into());
    }
    let dir = &current.path;
    let _source = lease(&dir.join(LOCK))?;
    match change {
        Change::Reset { db } => {
            if database(dir)? != db {
                return Err(UNSAFE.into());
            }
            check_files(dir)?;
            for name in FILES.iter().copied().chain(["neutron.sqlite3-shm"]) {
                let path = dir.join(name);
                if let Some(meta) = regular(&path)? {
                    remove_owned(current, &path, &meta)?;
                }
            }
            Ok(current.clone())
        }
        Change::Relocate {
            target,
            copy,
            existing,
        } => {
            if folder(&target.path)? != target
                || inspect(base, dir, &target.path, isolated)
                    .map_err(|_| "目标目录已改变或正在使用。")?
                    != existing
                || copy && existing.is_some()
            {
                return Err(UNSAFE.into());
            }
            let destination = lease(&target.path.join(LOCK))?;
            if copy && let Err(reason) = copy_files(dir, &target) {
                remove_owned(
                    &target,
                    &target.path.join(LOCK),
                    &destination.metadata().map_err(|_| UNSAFE)?,
                )?;
                return Err(reason);
            }
            Ok(target)
        }
    }
}

pub struct Profile {
    pub dir: PathBuf,
    base: PathBuf,
    current: Location,
    selected: Mutex<Option<Location>>,
    notice: Mutex<Option<String>>,
    isolated: bool,
}

impl Profile {
    fn open(base: PathBuf, isolated: bool) -> Result<Self, String> {
        if !base.is_absolute() {
            return Err(UNSAFE.into());
        }
        if !base.try_exists().map_err(|_| UNSAFE)? {
            let ancestor = base
                .ancestors()
                .find(|path| path.symlink_metadata().is_ok())
                .ok_or(UNSAFE)?;
            folder(ancestor)?;
            fs::create_dir_all(&base).map_err(|_| "无法创建 RS 资料目录。")?;
        }
        let default = folder(&base)?;
        let _startup = lease(&base.join(".rs-startup.lock"))?;
        let mut state = match open_file(&base.join(LOCATION))? {
            None => Boot {
                current: default,
                pending: None,
            },
            Some(file) => serde_json::from_reader::<_, Boot>(file.take(32 * 1024))
                .map_err(|_| "无法读取 RS 资料目录设置。")?,
        };
        let mut notice = None;
        if isolated && state.current.path.parent() != base.parent()
            || folder(&state.current.path)? != state.current
        {
            return Err(UNSAFE.into());
        }
        if let Some(change) = state.pending.take() {
            // Consume the authorization before changing files so a stale request cannot run twice.
            save(&base, &state)?;
            match apply(&base, &state.current, change, isolated) {
                Ok(next) => {
                    if next != state.current {
                        state.current = next;
                        save(&base, &state)?;
                    }
                }
                Err(reason) => notice = Some(format!("资料操作未完成。{reason}")),
            }
        }
        check_files(&state.current.path)?;
        Ok(Self {
            dir: state.current.path.clone(),
            base,
            current: state.current,
            isolated,
            selected: Mutex::default(),
            notice: Mutex::new(notice),
        })
    }

    fn stage(&self, change: Change) -> Result<(), String> {
        ensure_available(&self.dir)?;
        idle()?;
        if folder(&self.dir)? != self.current {
            return Err(UNSAFE.into());
        }
        check_files(&self.dir)?;
        let _startup = lease(&self.base.join(".rs-startup.lock"))?;
        save(
            &self.base,
            &Boot {
                current: self.current.clone(),
                pending: Some(change),
            },
        )?;
        RESTARTING.store(true, Ordering::Release);
        Ok(())
    }
}

pub fn startup(app: &AppHandle, base: PathBuf) -> Result<PathBuf, String> {
    static STARTUP: Mutex<()> = Mutex::new(());
    let _guard = STARTUP.lock().map_err(|_| BUSY)?;
    if let Some(profile) = app.try_state::<Profile>() {
        return Ok(profile.dir.clone());
    }
    let profile = Profile::open(base, std::env::var_os("NEUTRON_RS_DATA_DIR").is_some())?;
    let dir = profile.dir.clone();
    app.manage(profile);
    Ok(dir)
}

pub fn selected(window: &WebviewWindow, path: &Path) {
    if let Some(profile) = window.try_state::<Profile>() {
        *profile.selected.lock().unwrap() = folder(path).ok();
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    NormalCache,
    SiteData,
    Logs,
    OrphanedData,
    LegacyV1,
}

fn web_data(window: &WebviewWindow, group: Group, remove: bool) -> Result<bool, String> {
    let expected = window
        .config()
        .app
        .windows
        .iter()
        .find(|config| config.label == window.label())
        .and_then(|config| config.profile_identifier)
        .map(Uuid::from_bytes);
    let (tx, rx) = mpsc::channel();
    let isolated = std::env::var_os("NEUTRON_RS_DATA_DIR").is_some();
    window
        .with_webview(move |handle| {
            // Tauri supplies the main window's own WKWebView on the AppKit thread.
            let view = unsafe { &*handle.inner().cast::<WKWebView>() };
            let store = unsafe { view.configuration().websiteDataStore() };
            let matches = if isolated {
                !unsafe { store.isPersistent() }
            } else {
                expected.is_some_and(|expected| {
                    unsafe { store.identifier() }.is_some_and(|id| {
                        Uuid::try_parse(&id.UUIDString().to_string()) == Ok(expected)
                    })
                })
            };
            if !matches {
                return;
            }
            let types = unsafe {
                if group == Group::NormalCache {
                    NSSet::from_slice(&[
                        WKWebsiteDataTypeMemoryCache,
                        WKWebsiteDataTypeDiskCache,
                        WKWebsiteDataTypeFetchCache,
                    ])
                } else {
                    NSSet::from_slice(&[
                        WKWebsiteDataTypeCookies,
                        WKWebsiteDataTypeSessionStorage,
                        WKWebsiteDataTypeLocalStorage,
                        WKWebsiteDataTypeIndexedDBDatabases,
                    ])
                }
            };
            if remove {
                let completion = RcBlock::new(move || {
                    let _ = tx.send(true);
                });
                unsafe {
                    store.removeDataOfTypes_modifiedSince_completionHandler(
                        &types,
                        &NSDate::distantPast(),
                        &completion,
                    )
                };
            } else {
                let completion = RcBlock::new(
                    move |records: std::ptr::NonNull<
                        objc2_foundation::NSArray<objc2_web_kit::WKWebsiteDataRecord>,
                    >| {
                        let _ = tx.send(unsafe { records.as_ref() }.count() > 0);
                    },
                );
                unsafe { store.fetchDataRecordsOfTypes_completionHandler(&types, &completion) };
            }
        })
        .map_err(|_| "无法访问主窗口缓存。")?;
    rx.recv_timeout(Duration::from_secs(20))
        .map_err(|_| "无法确认 RS 专用网站存储的操作结果。".into())
}

fn stale(name: &str, group: Group, meta: &fs::Metadata) -> bool {
    let Ok(time) = meta.modified() else {
        return false;
    };
    if group == Group::Logs {
        let today = chrono::Local::now().date_naive();
        let date = chrono::DateTime::<chrono::Local>::from(time).date_naive();
        let name = name.strip_suffix(".gz").unwrap_or(name);
        let Some((stem, tail)) = name.rsplit_once(".log") else {
            return false;
        };
        let log = tail.is_empty()
            || tail
                .strip_prefix('.')
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        return log && date < today && !stem.contains(&today.to_string());
    }
    let temp = [
        (".mcp-", ".json"),
        (".settings-", ".json"),
        (".window-", ".tmp"),
        (".profile-", ".tmp"),
    ];
    time.elapsed()
        .is_ok_and(|duration| duration.as_secs() > 86400)
        && temp.iter().any(|(start, end)| {
            name.strip_prefix(start)
                .and_then(|s| s.strip_suffix(end))
                .is_some_and(|id| Uuid::try_parse(id).is_ok())
        })
}

fn cleanup_files(root: &Path, group: Group, remove: bool) -> Result<(u64, usize), String> {
    if !root.try_exists().map_err(|_| UNSAFE)? {
        return Ok((0, 0));
    }
    let dir = folder(root)?;
    let mut bytes = 0;
    let mut count = 0;
    for entry in fs::read_dir(root).map_err(|_| UNSAFE)? {
        let entry = entry.map_err(|_| UNSAFE)?;
        let path = entry.path();
        let meta = path.symlink_metadata().map_err(|_| UNSAFE)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || !stale(&entry.file_name().to_string_lossy(), group, &meta)
        {
            continue;
        }
        if remove {
            remove_owned(&dir, &path, &meta)?;
        }
        bytes += meta.len();
        count += 1;
    }
    Ok((bytes, count))
}

fn cleanup(
    window: &WebviewWindow,
    profile: &Profile,
    group: Group,
    remove: bool,
) -> Result<Value, String> {
    let (bytes, present) = match group {
        Group::NormalCache | Group::SiteData => {
            let present = web_data(window, group, remove)?;
            // Public WebKit records expose data types, but do not expose byte counts.
            ((!present).then_some(0), present)
        }
        Group::LegacyV1 => (Some(0), false),
        Group::Logs | Group::OrphanedData => {
            let root = match group {
                Group::Logs if !profile.isolated => window
                    .path()
                    .app_log_dir()
                    .map_err(|_| "无法定位日志目录。")?,
                Group::Logs => profile.dir.join("logs"),
                _ => profile.dir.clone(),
            };
            let (bytes, count) = cleanup_files(&root, group, remove)?;
            (Some(bytes), count > 0)
        }
    };
    if remove {
        Ok(json!({"group":group, "status":if present {"cleared"} else {"not_found"}}))
    } else {
        Ok(json!({"group":group, "size":{"bytes":bytes,
            "accuracy":if bytes.is_some() {"exact"} else {"unavailable"},
            "completeness":if bytes.is_some() {"complete"} else {"partial"}}}))
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    Notice,
    Inspect { path: PathBuf },
    Relocate { path: PathBuf, copy: bool },
    Reset,
    InspectCache { groups: Vec<Group> },
    ClearCache { groups: Vec<Group> },
}

#[tauri::command]
pub async fn profile_action(window: WebviewWindow, action: Action) -> Result<Value, String> {
    crate::files::main_only(&window)?;
    let profile = window.state::<Profile>();
    if matches!(action, Action::Notice) {
        return Ok(json!(profile.notice.lock().unwrap().take()));
    }
    if let Action::InspectCache { ref groups } | Action::ClearCache { ref groups } = action {
        let remove = matches!(action, Action::ClearCache { .. });
        let groups = groups.clone();
        return tauri::async_runtime::spawn_blocking(move || {
            let profile = window.state::<Profile>();
            let _guard = if remove {
                let lock = MAINTENANCE.try_lock().map_err(|_| BUSY)?;
                ensure_available(&profile.dir)?;
                idle()?;
                Some(lock)
            } else { None };
            let results: Vec<_> = groups.into_iter().map(|group| {
                cleanup(&window, &profile, group, remove).unwrap_or_else(|_| if remove {
                    json!({"group":group,"status":"failed"})
                } else {
                    json!({"group":group,"size":{"bytes":null,"accuracy":"unavailable","completeness":"partial"}})
                })
            }).collect();
            Ok(json!({"results":results}))
        }).await.map_err(|_| "缓存操作中断。")?;
    }
    ensure_available(&profile.dir)?;
    idle()?;
    let (change, title, detail) = match action {
        Action::Inspect { ref path } | Action::Relocate { ref path, .. } => {
            let grant = profile
                .selected
                .lock()
                .unwrap()
                .clone()
                .ok_or("请重新选择资料目录。")?;
            if &grant.path != path || folder(path)? != grant {
                return Err(UNSAFE.into());
            }
            let existing = match inspect(&profile.base, &profile.dir, path, profile.isolated) {
                Ok(id) => id,
                Err(reason) if matches!(action, Action::Inspect { .. }) => {
                    return Ok(json!({"valid":false,"reason":reason}));
                }
                Err(_) => return Err("目标目录已改变或不可用，请重新选择。".into()),
            };
            let Action::Relocate { copy, .. } = action else {
                return Ok(json!({"valid":true,"targetEmpty":existing.is_none()}));
            };
            if copy && existing.is_some() {
                return Err("只能复制到空目录。".into());
            }
            let label = if copy {
                "复制并切换资料目录"
            } else {
                "切换资料目录"
            };
            let info = format!(
                "将重启并使用以下目录。原目录保留。钥匙串条目不会复制，新目录可能需要重新配置凭据。\n{}",
                path.display()
            );
            (
                Change::Relocate {
                    target: grant,
                    copy,
                    existing,
                },
                label,
                info,
            )
        }
        Action::Reset => {
            let path = profile.dir.join(DATABASE);
            check_files(&profile.dir)?;
            let meta = regular(&path)?.ok_or(UNSAFE)?;
            let info = format!(
                "重启后将永久清除以下 RS 目录中的对话、助手、附件和设置。钥匙串、备份、日志和旧版资料会保留。\n{}",
                profile.dir.display()
            );
            (
                Change::Reset {
                    db: location(&path, &meta),
                },
                "重置应用数据",
                info,
            )
        }
        _ => unreachable!(),
    };
    let confirmed = crate::files::panel(&window, move |mtm| {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(&detail));
        alert.addButtonWithTitle(&NSString::from_str("取消"));
        alert.addButtonWithTitle(&NSString::from_str(title));
        Ok(alert.runModal() == NSAlertSecondButtonReturn)
    })
    .await?;
    if confirmed {
        let owner = window.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let profile = owner.state::<Profile>();
            let _guard = MAINTENANCE.try_lock().map_err(|_| BUSY)?;
            ensure_available(&profile.dir)?;
            idle()?;
            if matches!(change, Change::Reset { .. }) {
                web_data(&owner, Group::NormalCache, true)?;
                web_data(&owner, Group::SiteData, true)?;
            }
            profile.stage(change)
        })
        .await
        .map_err(|_| "资料操作中断。")??;
        neutron_core::mcp::shutdown().await;
        window.app_handle().request_restart();
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neutron_core::store::Store;
    use std::{os::unix::fs::symlink, time::SystemTime};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    impl Fixture {
        fn new() -> Self {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.context/tmp")
                .canonicalize()
                .unwrap();
            let temp = root.join(format!("rs-profile-{}", Uuid::new_v4()));
            fs::create_dir(&temp).unwrap();
            Self(temp)
        }
        fn dir(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir(&path).unwrap();
            path
        }
        fn profile(&self) -> Profile {
            let p = Profile::open(self.0.join("profile"), true).unwrap();
            let db = Store::open(&p.dir.join(DATABASE)).unwrap();
            db.patch_records(
                "preferences",
                json!({"ui.theme_mode":"dark"}).as_object().unwrap(),
                &[],
            )
            .unwrap();
            fs::write(p.dir.join("mcp.json"), b"[]").unwrap();
            p
        }
    }
    fn schedule(p: &Profile, change: Change) {
        save(
            &p.base,
            &Boot {
                current: p.current.clone(),
                pending: Some(change),
            },
        )
        .unwrap();
    }

    #[test]
    fn closed_database_and_preferences_survive_copy_reopen_and_switch_back() {
        let temp = Fixture::new();
        let p = temp.profile();
        let dest = temp.dir("数学");
        fs::write(p.dir.join("private.txt"), "unrelated").unwrap();
        schedule(
            &p,
            Change::Relocate {
                target: folder(&dest).unwrap(),
                copy: true,
                existing: None,
            },
        );
        assert!(!dest.join(DATABASE).exists());
        for _ in 0..2 {
            let next = Profile::open(p.base.clone(), true).unwrap();
            assert_eq!(next.dir, dest, "{:?}", next.notice);
            assert_eq!(fs::read(dest.join("mcp.json")).unwrap(), b"[]");
            assert!(!dest.join("private.txt").exists());
            let db = Store::open(&dest.join(DATABASE)).unwrap();
            assert_eq!(
                db.record("preferences", "ui.theme_mode").unwrap(),
                Some(json!("dark"))
            );
        }
        let next = Profile::open(p.base.clone(), true).unwrap();
        schedule(
            &next,
            Change::Relocate {
                target: p.current,
                copy: false,
                existing: Some(database(&p.dir).unwrap()),
            },
        );
        assert_eq!(Profile::open(p.base.clone(), true).unwrap().dir, p.dir);
        assert_eq!(fs::read(p.dir.join("private.txt")).unwrap(), b"unrelated");
    }

    #[test]
    fn changed_target_and_busy_profiles_never_receive_a_copy() {
        let temp = Fixture::new();
        let p = temp.profile();
        let dir = temp.dir("empty");
        let target = folder(&dir).unwrap();
        schedule(
            &p,
            Change::Relocate {
                target,
                copy: true,
                existing: None,
            },
        );
        fs::rename(&dir, temp.0.join("moved")).unwrap();
        fs::create_dir(&dir).unwrap();
        let next = Profile::open(p.base.clone(), true).unwrap();
        assert_eq!(next.dir, p.dir);
        assert!(next.notice.lock().unwrap().is_some());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let db = Store::open(&p.dir.join(DATABASE)).unwrap();
        assert!(
            apply(
                &p.base,
                &p.current,
                Change::Relocate {
                    target: folder(&dir).unwrap(),
                    copy: true,
                    existing: None
                },
                true
            )
            .is_err()
        );
        assert!(!dir.join(DATABASE).exists());
        drop(db);
        fs::write(dir.join("keep"), "public").unwrap();
        assert_eq!(
            inspect(&p.base, &p.dir, &dir, true),
            Err("target_not_empty")
        );
        assert_eq!(
            inspect(&p.base, &p.dir, &temp.dir("CherryStudio"), true),
            Err("target_protected")
        );
    }

    #[test]
    fn confirmed_reset_preserves_unrelated_files_and_cannot_run_twice() {
        let temp = Fixture::new();
        let p = temp.profile();
        let other = p.dir.join("restore-points");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("keep"), "public").unwrap();
        schedule(
            &p,
            Change::Reset {
                db: database(&p.dir).unwrap(),
            },
        );
        let fresh = Profile::open(p.base.clone(), true).unwrap();
        assert!(!fresh.dir.join("mcp.json").exists());
        assert_eq!(fs::read(other.join("keep")).unwrap(), b"public");
        let db = Store::open(&fresh.dir.join(DATABASE)).unwrap();
        assert_eq!(db.record("preferences", "ui.theme_mode").unwrap(), None);
        db.patch_records(
            "preferences",
            json!({"ui.theme_mode":"light"}).as_object().unwrap(),
            &[],
        )
        .unwrap();
        drop(db);
        let next = Profile::open(p.base.clone(), true).unwrap();
        let db = Store::open(&next.dir.join(DATABASE)).unwrap();
        assert_eq!(
            db.record("preferences", "ui.theme_mode").unwrap(),
            Some(json!("light"))
        );
    }

    #[test]
    fn reset_rejects_redirected_files_before_deleting_anything() {
        let temp = Fixture::new();
        let p = temp.profile();
        let other = temp.0.join("outside");
        fs::write(&other, b"keep").unwrap();
        let path = p.dir.join("settings.json");
        for hard in [true, false] {
            if hard {
                fs::hard_link(&other, &path).unwrap();
            } else {
                symlink(&other, &path).unwrap();
            }
            assert!(
                apply(
                    &p.base,
                    &p.current,
                    Change::Reset {
                        db: database(&p.dir).unwrap()
                    },
                    true
                )
                .is_err()
            );
            assert!(p.dir.join("mcp.json").exists());
            assert_eq!(fs::read(&other).unwrap(), b"keep");
            fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn failed_copy_cleans_its_own_files_without_overwriting_a_new_arrival() {
        let temp = Fixture::new();
        let p = temp.profile();
        let target = temp.dir("destination");
        fs::write(target.join(DATABASE), "unrelated").unwrap();
        assert!(copy_files(&p.dir, &folder(&target).unwrap()).is_err());
        assert_eq!(fs::read(target.join(DATABASE)).unwrap(), b"unrelated");
        assert!(!target.join("mcp.json").exists());
        assert!(p.dir.join("mcp.json").exists());
    }

    #[test]
    fn refused_tasks_and_redirected_parents_leave_no_pending_operation() {
        let temp = Fixture::new();
        let p = temp.profile();
        let original = temp.dir("outside");
        symlink(&original, temp.0.join("link")).unwrap();
        assert!(Profile::open(temp.0.join("link/escaped"), true).is_err());
        assert!(!original.join("escaped").exists());
        let _activity = neutron_core::power::Activity::begin();
        assert!(
            p.stage(Change::Reset {
                db: database(&p.dir).unwrap()
            })
            .is_err()
        );
        assert!(!p.base.join(LOCATION).exists());
    }

    #[test]
    fn cleanup_measures_and_removes_only_stale_owned_files() {
        let temp = Fixture::new();
        let dir = temp.dir("logs");
        let old = SystemTime::now() - Duration::from_secs(172800);
        let file = dir.join("2020-01-01.log.3.gz");
        fs::write(&file, b"test").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::write(dir.join("current.log"), b"test").unwrap();
        symlink(&file, dir.join("alias.log")).unwrap();
        let stale = dir.join(format!(".settings-{}.json", Uuid::new_v4()));
        fs::write(&stale, b"123").unwrap();
        File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(cleanup_files(&dir, Group::Logs, false).unwrap(), (4, 1));
        assert_eq!(cleanup_files(&dir, Group::Logs, true).unwrap(), (4, 1));
        assert!(
            !file.exists()
                && dir.join("current.log").exists()
                && dir.join("alias.log").is_symlink()
        );
        assert_eq!(
            cleanup_files(&dir, Group::OrphanedData, true).unwrap(),
            (3, 1)
        );
        assert!(!stale.exists());
    }
}
