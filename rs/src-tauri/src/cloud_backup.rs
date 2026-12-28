//! Remote backups use the same portable snapshot and restore checks as local backups.
mod remote;

use neutron_core::{power::Activity, settings, store::Store, transport};
use remote::{Destination, Remote, RemoteFile};
use serde::Deserialize;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Manager, WebviewWindow};
use tokio::sync::Semaphore;
use uuid::Uuid;

static TRANSFER: Semaphore = Semaphore::const_new(1);
const INTERRUPTED: &str = "备份操作已中断。";

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Action {
    List,
    Upload { file_name: String, skip_files: bool },
    Restore { file_name: String },
    Delete { file_name: String },
}

struct Staging(PathBuf);

impl Staging {
    fn new(dir: &Path) -> Result<Self, String> {
        let path = dir.join(format!(".cloud-backup-{}", Uuid::new_v4()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| "无法创建备份暂存目录。")?;
        Ok(Self(path))
    }

    fn file(&self) -> PathBuf {
        self.0.join("backup.nsrs")
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.file());
        let _ = fs::remove_dir(&self.0);
    }
}

#[tauri::command]
pub async fn cloud_backup(
    window: WebviewWindow,
    destination: Destination,
    action: Action,
) -> Result<Vec<RemoteFile>, String> {
    crate::files::main_only(&window)?;
    let dir = crate::data_dir(window.app_handle())?;
    let db = window.state::<Arc<Store>>().inner().clone();
    run(db, dir, destination, action).await
}

async fn run(
    db: Arc<Store>,
    dir: PathBuf,
    destination: Destination,
    action: Action,
) -> Result<Vec<RemoteFile>, String> {
    let _transfer = TRANSFER
        .try_acquire()
        .map_err(|_| "另一项云备份操作正在进行。")?;
    let remote = Remote::new(destination)?;
    let (client, activity) = {
        let _lock = crate::profile::MAINTENANCE
            .try_lock()
            .map_err(|_| "正在维护本机资料。")?;
        crate::profile::ensure_available(&dir)?;
        let proxy = settings::load(&dir)?.proxy;
        let rules = db.record("preferences", "app.proxy.bypass_rules")?;
        let (client, _) = transport::client_for(
            proxy.as_deref(),
            rules.as_ref().and_then(|v| v.as_str()).unwrap_or_default(),
            remote.endpoint.as_str(),
        )
        .map_err(|err| err.to_string())?;
        (client, Activity::begin())
    };
    match action {
        Action::List => return remote.list(&client).await,
        Action::Delete { file_name } => remote.delete(&client, &file_name).await?,
        Action::Upload {
            file_name,
            skip_files,
        } => {
            let archive = tokio::task::spawn_blocking(move || {
                let _lock = crate::profile::MAINTENANCE
                    .try_lock()
                    .map_err(|_| "正在维护本机资料。")?;
                crate::profile::ensure_available(&dir)?;
                let archive = Staging::new(&dir)?;
                db.export_backup(&archive.file(), skip_files)?;
                Ok::<_, String>(archive)
            })
            .await
            .map_err(|_| INTERRUPTED)??;
            remote.upload(&client, &file_name, &archive.file()).await?;
        }
        Action::Restore { file_name } => {
            let archive = Staging::new(&dir)?;
            remote
                .download(&client, &file_name, &archive.file())
                .await?;
            tokio::task::spawn_blocking(move || {
                let _lock = crate::profile::MAINTENANCE
                    .try_lock()
                    .map_err(|_| "正在维护本机资料。")?;
                crate::profile::ensure_available(&dir)?;
                drop(activity);
                crate::backup::restore(&db, &dir, &archive.file())
            })
            .await
            .map_err(|_| INTERRUPTED)??;
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod interop;
