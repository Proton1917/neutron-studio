//! Read a committed view including WAL frames without letting SQLite touch the old profile.
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, ErrorKind},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const BUSY: &str = "旧版资料正在写入。请等待保存结束，或退出旧版后重新导入。";
const INVALID: &str = "无法读取旧版资料，请检查数据库和文件权限。";

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Eq, PartialEq)]
struct Stamp {
    identity: (u64, u64),
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<Metadata> for Stamp {
    fn from(m: Metadata) -> Self {
        Self {
            identity: (m.dev(), m.ino()),
            length: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

fn open(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::from(ErrorKind::InvalidData));
    }
    Ok(file)
}

fn stamp(path: &Path) -> Result<Option<Stamp>, &'static str> {
    match open(path) {
        Ok(file) => Ok(Some(file.metadata().map_err(|_| INVALID)?.into())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(INVALID),
    }
}

fn copy(src: &Path, dst: &Path, len: u64) -> Result<(), &'static str> {
    let mut src = open(src).map_err(|_| BUSY)?;
    // APFS can snapshot these already-open files without streaming the entire library through memory.
    #[cfg(target_os = "macos")]
    {
        use std::{
            ffi::CString,
            os::{fd::AsRawFd, unix::ffi::OsStrExt},
        };
        let name = CString::new(dst.as_os_str().as_bytes()).map_err(|_| INVALID)?;
        // SAFETY: the file descriptor and NUL-terminated destination live through the call.
        if unsafe { libc::fclonefileat(src.as_raw_fd(), libc::AT_FDCWD, name.as_ptr(), 0) } == 0 {
            return Ok(());
        }
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dst)
        .map_err(|_| "无法创建旧版资料的临时副本。")?;
    let copied = io::copy(&mut std::io::Read::take(&mut src, len), &mut output)
        .map_err(|_| "复制旧版资料失败，请检查可用空间。")?;
    if copied != len {
        return Err(BUSY);
    }
    Ok(())
}

pub(crate) fn with_snapshot<T>(
    path: &Path,
    scratch: &Path,
    use_db: impl FnOnce(&Connection, bool) -> Result<T, String>,
) -> Result<T, String> {
    let wal = path.with_extension("sqlite-wal");
    let journal = path.with_extension("sqlite-journal");
    let stamps = || -> Result<_, &'static str> {
        if stamp(&journal)?.is_some() {
            return Err(BUSY);
        }
        Ok((stamp(path)?.ok_or("未找到旧版资料库。")?, stamp(&wal)?))
    };
    let original = stamps()?;
    let target = scratch.join(format!(".legacy-{}", Uuid::new_v4()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&target)
        .map_err(|_| "无法创建隔离导入目录。")?;
    let stage = Staging(target);
    let local = stage.0.join("archive.sqlite");
    copy(path, &local, original.0.length)?;
    if let Some(log) = &original.1
        && log.length > 0
    {
        copy(&wal, &local.with_extension("sqlite-wal"), log.length)?;
    }
    if stamps()? != original {
        return Err(BUSY.into());
    }
    // SQLite builds its own shared-memory index beside the private copy and ignores uncommitted tails.
    let db = Connection::open_with_flags(
        &local,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| INVALID)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; BEGIN;",
    )
    .map_err(|_| INVALID)?;
    let valid = db
        .query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
        .map_err(|_| INVALID)?;
    if valid != "ok" {
        return Err("旧库副本的一致性检查未通过，未导入。".into());
    }
    use_db(&db, original.1.is_some_and(|log| log.length > 0))
}
