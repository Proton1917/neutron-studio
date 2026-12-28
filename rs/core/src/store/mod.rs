use std::{
    fs::{File, OpenOptions},
    path::Path,
    sync::Mutex,
};

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

mod backup;
mod branches;
mod data_api;
mod files;
mod legacy_import;
pub use legacy_import::ImportReport;
mod library;
pub mod library_bridge;
mod messages;
mod queue;
mod records;
mod search;
mod view;
use messages::recover_interrupted;
pub use search::SearchHit;
pub use view::BranchNode;

#[cfg(test)]
mod tests;

const APP_ID: i64 = 0x4e535253; // NSRS
const MIGRATIONS: &[&str] = &[
    include_str!("001.sql"),
    include_str!("002.sql"),
    include_str!("003.sql"),
    include_str!("004.sql"),
];

pub struct Store {
    // File-backed WAL readers see a committed snapshot without delaying checkpoints.
    reader: Option<Mutex<Connection>>,
    connection: Mutex<Connection>,
    // Keep the writer lease until after SQLite closes. Ordinary read-only diagnostics still work.
    _lease: Option<File>,
}

#[derive(Debug, thiserror::Error)]
enum StoreError {
    #[error("本地资料库错误：{0}")]
    Sql(#[from] rusqlite::Error),
    #[error("消息数据格式错误：{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    History(String),
    #[error("无法打开资料目录：{0}")]
    File(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(&'static str),
}

type DbResult<T> = Result<T, StoreError>;
use StoreError::Invalid;

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::try_open(path).map_err(|error| error.to_string())
    }

    fn try_open(path: &Path) -> DbResult<Self> {
        let mut lease = None;
        let mut connection = if path == Path::new(":memory:") {
            Connection::open_in_memory()?
        } else {
            let mut lock_path = path.as_os_str().to_owned();
            lock_path.push(".lock");
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(lock_path)?;
            file.try_lock()
                .map_err(|_| Invalid("资料库正在使用或无法加锁，请关闭其他 RS 实例后重试"))?;
            lease = Some(file);
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?
        };
        connection.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA synchronous=FULL;",
        )?;
        migrate(&mut connection)?;
        connection.execute_batch("PRAGMA journal_mode=WAL;")?;
        library_bridge::track_library(&connection)?;
        transact(&mut connection, recover_interrupted)?;
        let reader = if lease.is_some() {
            let db = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            db.execute_batch("PRAGMA temp_store=MEMORY;")?;
            Some(Mutex::new(db))
        } else {
            None
        };
        Ok(Self {
            reader,
            connection: Mutex::new(connection),
            _lease: lease,
        })
    }

    fn read<T>(&self, run: impl FnOnce(&Connection) -> DbResult<T>) -> Result<T, String> {
        let reader = self.reader.as_ref().unwrap_or(&self.connection);
        let connection = reader.lock().map_err(|_| "资料库锁已失效")?;
        run(&connection).map_err(|error| error.to_string())
    }

    fn write<T>(&self, run: impl FnOnce(&Connection) -> DbResult<T>) -> Result<T, String> {
        let mut connection = self.connection.lock().map_err(|_| "资料库锁已失效")?;
        transact(&mut connection, run).map_err(|error| error.to_string())
    }
}

fn transact<T>(
    connection: &mut Connection,
    run: impl FnOnce(&Connection) -> DbResult<T>,
) -> DbResult<T> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = run(&tx)?;
    tx.commit()?;
    Ok(result)
}

fn migrate(connection: &mut Connection) -> DbResult<()> {
    let id: i64 = connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let version = version as usize;
    if id != APP_ID {
        let empty: bool = connection.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)",
            [],
            |row| row.get(0),
        )?;
        if id != 0 || version != 0 || !empty {
            return Err(Invalid("所选资料库不属于 Neutron Studio RS，已拒绝迁移"));
        }
    }
    if version > MIGRATIONS.len() {
        return Err(Invalid(
            "资料库由更新的 Neutron Studio RS 创建，请升级应用后打开",
        ));
    }
    if version == MIGRATIONS.len() {
        return Ok(());
    }
    transact(connection, |db| {
        for sql in &MIGRATIONS[version..] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "application_id", APP_ID)?;
        db.pragma_update(None, "user_version", MIGRATIONS.len() as u32)?;
        Ok(())
    })
}
