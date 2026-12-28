//! Read ZIP members with the macOS system decoder. Never delegate extraction or execute package hooks.
use serde_json::Value;
use std::{
    collections::HashSet,
    ffi::{CStr, c_char, c_int, c_void},
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    ptr,
};

const INVALID: &str = "压缩包损坏、加密或使用了不支持的格式。";
const PATH_ERROR: &str = "压缩包含不安全、重复或大小写冲突的路径。";
const LIMIT: &str = "扩展包超出大小或文件数量限制。";
const WRITE_ERROR: &str = "无法在应用资料目录中写入扩展包。";
const MAX_MANIFEST: usize = 1024 * 1024;
const MAX_UNPACKED: u64 = 512 * 1024 * 1024;

#[link(name = "archive")]
unsafe extern "C" {
    fn archive_read_new() -> *mut c_void;
    fn archive_read_support_format_zip(a: *mut c_void) -> c_int;
    fn archive_read_open_memory(a: *mut c_void, data: *const u8, size: usize) -> c_int;
    fn archive_read_next_header(a: *mut c_void, e: *mut *mut c_void) -> c_int;
    fn archive_read_data(a: *mut c_void, data: *mut u8, size: usize) -> isize;
    fn archive_read_free(a: *mut c_void) -> c_int;
    fn archive_entry_pathname_utf8(e: *mut c_void) -> *const c_char;
    fn archive_entry_filetype(e: *mut c_void) -> libc::mode_t;
    fn archive_entry_hardlink(e: *mut c_void) -> *const c_char;
    fn archive_entry_symlink(e: *mut c_void) -> *const c_char;
    fn archive_entry_size(e: *mut c_void) -> i64;
}

struct Reader(*mut c_void);

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the only owner of the live archive pointer.
        unsafe {
            archive_read_free(self.0);
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // SAFETY: the decoder is open and receives exactly the writable capacity of buf.
        let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr(), buf.len()) };
        usize::try_from(n).map_err(|_| std::io::ErrorKind::InvalidData.into())
    }
}

fn safe_path(name: &str) -> bool {
    name.len() <= 4096
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub fn process(bytes: &[u8], directory: Option<&Path>) -> Result<Value, &'static str> {
    if bytes.is_empty() || bytes.len() > 100 * 1024 * 1024 {
        return Err(LIMIT);
    }
    // SAFETY: bytes remains borrowed until the reader has closed. The pointer is exclusively owned here.
    let reader = unsafe {
        let raw = archive_read_new();
        if raw.is_null() {
            return Err(INVALID);
        }
        let reader = Reader(raw);
        if archive_read_support_format_zip(raw) != 0
            || archive_read_open_memory(raw, bytes.as_ptr(), bytes.len()) != 0
        {
            return Err(INVALID);
        }
        reader
    };
    let mut seen = HashSet::new();
    let mut regular = HashSet::new();
    let mut total: u64 = 0;
    let mut manifest = Vec::new();
    let mut reader = reader;
    loop {
        let mut entry = ptr::null_mut();
        // SAFETY: libarchive owns each entry until the next header. Copy the path before decoding.
        let (path, kind, size) = unsafe {
            match archive_read_next_header(reader.0, &mut entry) {
                1 => break,
                0 if !entry.is_null() => (),
                _ => return Err(INVALID),
            }
            let name = archive_entry_pathname_utf8(entry);
            if name.is_null()
                || !archive_entry_symlink(entry).is_null()
                || !archive_entry_hardlink(entry).is_null()
            {
                return Err(PATH_ERROR);
            }
            (
                CStr::from_ptr(name)
                    .to_str()
                    .map_err(|_| PATH_ERROR)?
                    .to_owned(),
                archive_entry_filetype(entry),
                u64::try_from(archive_entry_size(entry)).map_err(|_| INVALID)?,
            )
        };
        let name = path.strip_suffix('/').unwrap_or(&path);
        if !safe_path(name) || !seen.insert(name.to_lowercase()) {
            return Err(PATH_ERROR);
        }
        total = total.checked_add(size).ok_or(LIMIT)?;
        if total > MAX_UNPACKED || seen.len() > 30_000 {
            return Err(LIMIT);
        }
        if kind == libc::S_IFDIR {
            continue;
        }
        if kind != libc::S_IFREG {
            return Err(PATH_ERROR);
        }
        regular.insert(name.to_owned());
        if name == "manifest.json" {
            if size > MAX_MANIFEST as u64 {
                return Err(LIMIT);
            }
            (&mut reader)
                .take(size + 1)
                .read_to_end(&mut manifest)
                .map_err(|_| INVALID)?;
            if manifest.len() as u64 != size {
                return Err(INVALID);
            }
        } else if let Some(root) = directory {
            let output = root.join(name);
            fs::create_dir_all(output.parent().ok_or(PATH_ERROR)?).map_err(|_| WRITE_ERROR)?;
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(output)
                .map_err(|_| WRITE_ERROR)?;
            let n =
                std::io::copy(&mut (&mut reader).take(size + 1), &mut file).map_err(|_| INVALID)?;
            if n != size {
                return Err(INVALID);
            }
            file.flush().map_err(|_| WRITE_ERROR)?;
        }
    }
    let manifest: Value =
        serde_json::from_slice(&manifest).map_err(|_| "缺少有效的 manifest.json。")?;
    let entry = manifest["server"]["entry_point"]
        .as_str()
        .ok_or("清单缺少服务入口。")?;
    let entry = entry.strip_prefix("./").unwrap_or(entry);
    if !regular.contains(entry) || entry == "manifest.json" {
        return Err("清单中的入口文件不存在。");
    }
    if let Some(root) = directory {
        // The manifest may contain user defaults. Runtime configuration is stored separately.
        if manifest["server"]["type"] == "binary" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join(entry), fs::Permissions::from_mode(0o700))
                .map_err(|_| WRITE_ERROR)?;
        }
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn fixture(entry: &str, extra: &str, version: &str) -> Vec<u8> {
        let run = Command::new("/usr/bin/python3")
            .args(["-I", "-B", "-c", r#"
from io import BytesIO
import json, sys, zipfile
buf = BytesIO()
with zipfile.ZipFile(buf, 'w', zipfile.ZIP_DEFLATED) as archive:
    archive.writestr('manifest.json', json.dumps({sys.argv[3]:'0.3','name':'demo','version':'1.0.0',
        'server':{'type':'python','entry_point':'server/main.py','mcp_config':{'command':'python3','args':['server/main.py']}}}))
    archive.writestr(sys.argv[1], b'# offline sample')
    if sys.argv[2] == 'symlink':
        info = zipfile.ZipInfo('unsafe-link')
        info.create_system = 3
        info.external_attr = 0o120777 << 16
        archive.writestr(info, 'server/main.py')
    elif sys.argv[2]:
        archive.writestr(sys.argv[2], b'# extra')
sys.stdout.buffer.write(buf.getvalue())
"#, entry,extra,version])
            .output().unwrap();
        assert!(run.status.success());
        run.stdout
    }

    #[test]
    fn both_formats_preview_then_extract_inert_files_without_overwrite() {
        for version in ["manifest_version", "dxt_version"] {
            let bytes = fixture("server/main.py", "另一目录/main.py", version);
            let manifest = process(&bytes, None).unwrap();
            assert_eq!(manifest[version], "0.3");
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.context/tmp")
                .join(format!("package-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let result = process(&bytes, Some(&dir));
            let file = fs::read(dir.join("server/main.py"));
            let second = process(&bytes, Some(&dir));
            fs::remove_dir_all(dir).unwrap();
            assert_eq!(result.unwrap(), manifest);
            assert_eq!(file.unwrap(), b"# offline sample");
            assert!(second.is_err());
        }
    }

    #[test]
    fn rejects_links_collisions_traversal_and_missing_entry() {
        for name in [
            "symlink",
            "SERVER/Main.py",
            "../escaped",
            "/absolute",
            "server\\main.py",
            "..\\escaped",
            "dir/../script",
        ] {
            assert_eq!(
                process(&fixture("server/main.py", name, "manifest_version"), None).err(),
                Some(PATH_ERROR),
                "{name}"
            );
        }
        assert!(process(&fixture("not-the-entry.py", "", "dxt_version"), None).is_err());
        assert!(process(b"not a zip", None).is_err());
    }
}
