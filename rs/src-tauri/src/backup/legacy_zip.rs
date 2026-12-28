//! Read the v7 Data layout through the macOS ZIP decoder. Never unpack an archive as a profile.
use neutron_core::{
    attachments::MAX_ATTACHMENT_BYTES,
    legacy::DATABASE,
    settings,
    store::{ImportReport, Store},
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    ffi::{CStr, c_char, c_int, c_void},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    ptr,
};
use uuid::Uuid;

const INVALID: &str = "旧版 ZIP 损坏、加密或缺少必需的备份内容。";
const UNSAFE: &str = "旧版 ZIP 含不安全的路径、链接或重复文件。";
const LARGE: &str = "旧版 ZIP 的大小、解压比例或文件数量超出安全限制。";
const DISK: &str = "无法在隔离目录中读取旧版备份，请检查可用空间和文件权限。";
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;

#[link(name = "archive")]
unsafe extern "C" {
    fn archive_read_new() -> *mut c_void;
    fn archive_read_support_format_zip_seekable(a: *mut c_void) -> c_int;
    fn archive_read_open_fd(a: *mut c_void, fd: c_int, block: usize) -> c_int;
    fn archive_read_next_header(a: *mut c_void, e: *mut *mut c_void) -> c_int;
    fn archive_read_data(a: *mut c_void, buf: *mut u8, size: usize) -> isize;
    fn archive_read_free(a: *mut c_void) -> c_int;
    fn archive_entry_pathname_utf8(e: *mut c_void) -> *const c_char;
    fn archive_entry_filetype(e: *mut c_void) -> libc::mode_t;
    fn archive_entry_is_encrypted(e: *mut c_void) -> c_int;
    fn archive_entry_hardlink(e: *mut c_void) -> *const c_char;
    fn archive_entry_symlink(e: *mut c_void) -> *const c_char;
    fn archive_entry_size(e: *mut c_void) -> i64;
}

struct Reader(*mut c_void);

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: Reader uniquely owns the archive. The borrowed fd remains open until after drop.
        unsafe {
            archive_read_free(self.0);
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: The decoder receives one writable slice for this synchronous call.
        let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr(), buf.len()) };
        usize::try_from(n).map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

// Bound the seekable decoder's index before it allocates entries. v7 writes no comments or disk spans.
fn index(file: &File, len: u64) -> Result<u64, &'static str> {
    if !(98..=MAX_BYTES).contains(&len) {
        return Err(if len > MAX_BYTES { LARGE } else { INVALID });
    }
    let mut tail = [0; 98];
    file.read_exact_at(&mut tail, len - 98)
        .map_err(|_| INVALID)?;
    let word =
        |offset: usize| u16::from_le_bytes(tail[offset..offset + 2].try_into().unwrap()) as u64;
    let dword =
        |offset: usize| u32::from_le_bytes(tail[offset..offset + 4].try_into().unwrap()) as u64;
    let qword = |offset: usize| u64::from_le_bytes(tail[offset..offset + 8].try_into().unwrap());
    if &tail[76..80] != b"PK\x05\x06" || dword(80) != 0 || word(84) != word(86) || word(96) != 0 {
        return Err(INVALID);
    }
    let (count, bytes, start, end) = if &tail[56..60] == b"PK\x06\x07" {
        if &tail[0..4] != b"PK\x06\x06"
            || qword(4) != 44
            || qword(16) != 0
            || qword(24) != qword(32)
            || dword(60) != 0
            || qword(64) != len - 98
            || dword(72) != 1
        {
            return Err(INVALID);
        }
        (qword(32), qword(40), qword(48), len - 98)
    } else {
        (word(86), dword(88), dword(92), len - 22)
    };
    if count > 250_000 || bytes > 128 * 1024 * 1024 {
        return Err(LARGE);
    }
    if count < 3 || count * 46 > bytes || start.checked_add(bytes) != Some(end) {
        return Err(INVALID);
    }
    Ok(count)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    app_name: String,
    version: u64,
    resources: Resources,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resources {
    cache: bool,
    data: bool,
    database: bool,
    app_claude: bool,
    #[serde(rename = "indexedDB")]
    indexed_db: bool,
    local_storage: bool,
}

fn parse_metadata(bytes: &[u8]) -> Result<bool, &'static str> {
    let meta: Metadata = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if !matches!(meta.app_name.as_str(), "Cherry Studio" | "Neutron Studio") {
        return Err("所选文件不是 Cherry Studio 或 Neutron Studio 备份。");
    }
    if meta.version != 7 {
        return Err("仅支持旧版 v7 ZIP 备份。");
    }
    let r = meta.resources;
    if !r.cache || !r.data || r.database || r.app_claude || r.indexed_db != r.local_storage {
        return Err(INVALID);
    }
    Ok(r.indexed_db)
}

fn managed(path: &str) -> bool {
    let Some(name) = path.strip_prefix("Data/Files/") else {
        return false;
    };
    let (id, ext) = name.split_once('.').unwrap_or((name, ""));
    id.len() == 36
        && Uuid::try_parse(id).is_ok()
        && !ext.contains(['.', '/'])
        && !ext.contains(char::is_whitespace)
}

fn scan(file: &mut File, len: u64, count: u64, target: Option<&Path>) -> Result<(), &'static str> {
    file.rewind().map_err(|_| INVALID)?;
    // SAFETY: The file descriptor outlives this local reader. libarchive only borrows it.
    let mut reader = unsafe {
        let raw = archive_read_new();
        if raw.is_null() {
            return Err(INVALID);
        }
        let reader = Reader(raw);
        if archive_read_support_format_zip_seekable(raw) != 0
            || archive_read_open_fd(raw, file.as_raw_fd(), 65536) != 0
        {
            return Err(INVALID);
        }
        reader
    };
    let mut seen = HashSet::new();
    let mut total = 0_u64;
    let mut full = None;
    let mut db = false;
    let mut cache = false;
    let mut extras = false;
    let mut indexed = false;
    let mut local = false;
    loop {
        let mut entry = ptr::null_mut();
        // SAFETY: Copy the name before advancing the reader, which owns the entry and its strings.
        let (path, kind, size) = unsafe {
            match archive_read_next_header(reader.0, &mut entry) {
                1 => break,
                0 if !entry.is_null() => (),
                _ => return Err(INVALID),
            }
            if archive_entry_is_encrypted(entry) != 0 {
                return Err(INVALID);
            }
            let name = archive_entry_pathname_utf8(entry);
            if name.is_null()
                || !archive_entry_symlink(entry).is_null()
                || !archive_entry_hardlink(entry).is_null()
            {
                return Err(UNSAFE);
            }
            (
                CStr::from_ptr(name)
                    .to_str()
                    .map_err(|_| UNSAFE)?
                    .to_owned(),
                archive_entry_filetype(entry),
                u64::try_from(archive_entry_size(entry)).map_err(|_| INVALID)?,
            )
        };
        let name = path.strip_suffix('/').unwrap_or(&path);
        if path.len() > 4096
            || name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || name.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !seen.insert(name.to_lowercase())
        {
            return Err(UNSAFE);
        }
        total = total.checked_add(size).ok_or(LARGE)?;
        if total > MAX_BYTES || total > len * 128 + 4 * 1024 * 1024 || seen.len() as u64 > count {
            return Err(LARGE);
        }
        if !matches!(kind, libc::S_IFREG | libc::S_IFDIR) || (kind == libc::S_IFREG && name != path)
        {
            return Err(UNSAFE);
        }
        if path.starts_with("IndexedDB/") {
            indexed = true;
            continue;
        }
        if path.starts_with("Local Storage/") {
            local = true;
            continue;
        }
        if kind == libc::S_IFDIR {
            if name != "Data" && !path.starts_with("Data/") {
                return Err(INVALID);
            }
            continue;
        }
        match name {
            "metadata.json" => {
                if size > 65536 {
                    return Err(LARGE);
                }
                let mut data = Vec::new();
                (&mut reader)
                    .take(size + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| INVALID)?;
                if data.len() as u64 != size {
                    return Err(INVALID);
                }
                full = Some(parse_metadata(&data)?);
                continue;
            }
            "cache.json" => {
                cache = size != 0;
                continue;
            }
            DATABASE => {
                db = size > 100;
            }
            "Data/cherrystudio.sqlite-wal"
            | "Data/cherrystudio.sqlite-shm"
            | "Data/cherrystudio.sqlite-journal" => return Err(INVALID),
            other if other.starts_with("Data/") => {
                extras = true;
                if size > MAX_ATTACHMENT_BYTES as u64 || !managed(other) {
                    continue;
                }
            }
            _ => return Err(INVALID),
        }
        if let Some(root) = target {
            let mut dst = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW_ANY)
                .open(root.join(name))
                .map_err(|_| DISK)?;
            let written =
                io::copy(&mut (&mut reader).take(size + 1), &mut dst).map_err(|_| INVALID)?;
            if written != size {
                return Err(INVALID);
            }
        }
    }
    if seen.len() as u64 != count
        || !cache
        || !db
        || full != Some(indexed)
        || indexed != local
        || extras && !indexed
    {
        return Err(INVALID);
    }
    Ok(())
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn import(db: &Store, dir: &Path, archive: &Path) -> Result<ImportReport, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(archive)
        .map_err(|_| INVALID)?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(UNSAFE.into());
    }
    let count = index(&file, meta.len())?;
    scan(&mut file, meta.len(), count, None)?;
    let work = dir.join(format!(".legacy-zip-{}", Uuid::new_v4()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&work)
        .map_err(|_| DISK)?;
    let stage = Stage(work);
    fs::create_dir_all(stage.0.join("Data/Files")).map_err(|_| DISK)?;
    scan(&mut file, meta.len(), count, Some(&stage.0))?;
    let after = file.metadata().map_err(|_| INVALID)?;
    if after.len() != meta.len() || after.modified().ok() != meta.modified().ok() {
        return Err("备份在读取时发生变化，请重新选择。".into());
    }
    let settings = settings::load(dir)?;
    super::with_point(dir, |previous| {
        db.export_backup(previous, false)?;
        db.import_legacy(
            &stage.0.join(DATABASE),
            &stage.0,
            &settings,
            None,
            None,
            None,
        )
        .map_err(|_| "旧版对话数据库损坏或格式不兼容，未导入。".into())
    })
}

#[cfg(test)]
mod tests;
