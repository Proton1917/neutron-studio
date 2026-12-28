use neutron_core::{
    model::ModelConfig,
    settings::{self, KeyView, ProviderKey, Settings},
};
use std::time::Duration;
use tauri::AppHandle;
use tokio::{sync::Semaphore, task::JoinSet, time::sleep};

const READ_TIMEOUT: &str = "读取供应商设置或钥匙串超时，请检查钥匙串是否已解锁。";

// A stalled native call keeps its permit until it returns. Subsequent readers wait asynchronously.
static READER: Semaphore = Semaphore::const_new(1);

pub(crate) async fn read_provider<T: Send + 'static>(
    limit: Duration,
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = sleep(limit) => Err(READ_TIMEOUT.into()),
        result = async {
            let permit = READER.acquire().await.map_err(|_| "读取供应商设置中断")?;
            let mut job = JoinSet::new();
            job.spawn_blocking(move || {
                let _permit = permit;
                read()
            });
            job.join_next().await.ok_or("读取供应商设置中断")?.map_err(|_| "读取供应商设置中断")?
        } => result,
    }
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Result<Settings, String> {
    settings::load(&crate::data_dir(&app)?)
}

#[tauri::command]
pub async fn reset_invalid_settings(app: AppHandle) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::reset_invalid(&dir))
        .await
        .map_err(|_| "恢复设置时任务意外结束")?
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        settings::save(&dir, &settings)?;
        Ok(settings)
    })
    .await
    .map_err(|_| "保存设置时任务意外结束")?
}

#[tauri::command]
pub async fn has_api_key(app: AppHandle, model: ModelConfig) -> Result<bool, String> {
    let dir = crate::data_dir(&app)?;
    read_provider(Duration::from_millis(500), move || {
        settings::has_api_key(&dir, &model)
    })
    .await
}

#[tauri::command]
pub async fn provider_keys(app: AppHandle, model: ModelConfig) -> Result<Vec<KeyView>, String> {
    let dir = crate::data_dir(&app)?;
    read_provider(Duration::from_secs(2), move || {
        settings::provider_keys(&dir, &model)
    })
    .await
}

#[tauri::command]
pub async fn update_provider_keys(
    app: AppHandle,
    model: ModelConfig,
    keys: Vec<ProviderKey>,
) -> Result<Vec<KeyView>, String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::update_provider_keys(&dir, &model, keys))
        .await
        .map_err(|_| "更新密钥中断")?
}

#[tauri::command]
pub async fn provider_headers(
    app: AppHandle,
    model: ModelConfig,
    reveal: bool,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let dir = crate::data_dir(&app)?;
    read_provider(Duration::from_secs(2), move || {
        settings::provider_headers(&dir, &model, reveal)
    })
    .await
}

#[tauri::command]
pub async fn reveal_provider_key(
    app: AppHandle,
    model: ModelConfig,
    id: String,
) -> Result<String, String> {
    let dir = crate::data_dir(&app)?;
    read_provider(Duration::from_secs(2), move || {
        settings::reveal_provider_key(&dir, &model, &id)
    })
    .await
}

#[tauri::command]
pub async fn update_provider_headers(
    app: AppHandle,
    model: ModelConfig,
    patch: Option<settings::HeaderPatch>,
) -> Result<(), String> {
    let dir = crate::data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        settings::update_provider_headers(&dir, &model, patch)
    })
    .await
    .map_err(|_| "更新供应商请求头中断")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn cancelled_or_expired_setup_never_dispatches_after_the_reader_returns() {
        for cancel in [false, true] {
            let (entered, ready) = oneshot::channel();
            let (release, barrier) = mpsc::channel();
            let token = CancellationToken::new();
            let caller = token.clone();
            let dispatched = Arc::new(AtomicUsize::new(0));
            let writes = dispatched.clone();
            let limit = if cancel {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(150)
            };
            let request = tokio::spawn(async move {
                let setup = read_provider(limit, move || {
                    entered.send(()).unwrap();
                    barrier
                        .recv_timeout(Duration::from_secs(3))
                        .map_err(|_| "test watchdog")?;
                    Ok(())
                });
                tokio::select! {
                    biased;
                    _ = caller.cancelled() => return Err("cancelled".to_owned()),
                    result = setup => result?,
                }
                writes.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            ready.await.unwrap();
            if cancel {
                token.cancel();
            }
            let outcome = tokio::time::timeout(Duration::from_secs(1), request)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(outcome, if cancel { "cancelled" } else { READ_TIMEOUT });

            // The underlying blocking call has not returned. Queued work must expire without starting.
            let waiting =
                || read_provider::<()>(Duration::from_millis(20), || panic!("unexpected dispatch"));
            let (one, two) = tokio::join!(waiting(), waiting());
            assert_eq!(one.unwrap_err(), READ_TIMEOUT);
            assert_eq!(two.unwrap_err(), READ_TIMEOUT);
            release.send(()).unwrap();
            read_provider(Duration::from_secs(1), || Ok(()))
                .await
                .unwrap();
            assert_eq!(dispatched.load(Ordering::SeqCst), 0);
        }
    }
}
