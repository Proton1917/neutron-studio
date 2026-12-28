//! Desktop sessions are registered by saved server ID. Standalone discovery owns its transport.
use super::{Config, STOPPED, Server, Session};
use futures_util::future::join_all;
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Change {
    Tools,
    Resources,
    Prompts,
    Updated { uri: String },
    Closed,
}

pub(super) type Notify = Arc<dyn Fn(Change) + Send + Sync>;
struct Slot {
    config: Config,
    notify: Notify,
    stop: CancellationToken,
    session: tokio::sync::Mutex<Option<Session>>,
}

type Sessions = HashMap<String, Arc<Slot>>;
static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(Mutex::default);

impl Slot {
    async fn close(&self) {
        self.stop.cancel();
        if let Some(session) = self.session.lock().await.take() {
            session.close().await;
        }
    }
}

pub async fn disconnect(id: &str) {
    let slot = SESSIONS.lock().unwrap().remove(id);
    if let Some(slot) = slot {
        slot.close().await;
    }
}

pub async fn shutdown() {
    let slots = std::mem::take(&mut *SESSIONS.lock().unwrap());
    join_all(slots.values().map(|slot| slot.close())).await;
}

pub async fn attach(
    server: &Server,
    notify: impl Fn(Change) + Send + Sync + 'static,
) -> Result<(), String> {
    let id = server
        .id
        .as_ref()
        .filter(|_| server.enabled)
        .ok_or("请先启用已保存的 MCP 服务。")?;
    let previous = {
        let mut sessions = SESSIONS.lock().unwrap();
        if sessions
            .get(id)
            .is_some_and(|slot| slot.config == server.config)
        {
            return Ok(());
        }
        sessions.insert(
            id.clone(),
            Arc::new(Slot {
                config: server.config.clone(),
                notify: Arc::new(notify),
                stop: CancellationToken::new(),
                session: tokio::sync::Mutex::new(None),
            }),
        )
    };
    if let Some(previous) = previous {
        previous.close().await;
    }
    Ok(())
}

pub(super) async fn acquire(
    server: &Server,
    cancel: &CancellationToken,
) -> Result<Session, String> {
    let registered = server
        .id
        .as_ref()
        .and_then(|id| SESSIONS.lock().unwrap().get(id).cloned());
    let Some(slot) = registered else {
        return Session::open(&server.config, cancel).await;
    };
    if !server.enabled || slot.config != server.config {
        return Err("MCP 连接配置已更改，请重新连接。".into());
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(STOPPED.into()),
        _ = slot.stop.cancelled() => Err(STOPPED.into()),
        result = async {
            let mut held = slot.session.lock().await;
            if let Some(current) = held.as_ref()
                && !current.client.is_transport_closed() && !current.closed.is_cancelled() {
                return Ok(current.clone());
            }
            if let Some(old) = held.take() {
                old.close().await;
            }
            let session = Session::open_with(&server.config, cancel, Some((server,slot.notify.clone()))).await?;
            *held = Some(session.clone());
            Ok(session)
        } => result
    }
}

pub async fn observe(
    server: &Server,
    uri: String,
    request_id: String,
    cancel: CancellationToken,
) -> Result<bool, String> {
    if !server.enabled || !server.resources.iter().any(|r| r.uri == uri) {
        return Err("请先发现已启用服务的资源。".into());
    }
    let session = acquire(server, &cancel).await?;
    if !session.shared {
        session.close().await;
        return Err("该服务没有注册常驻连接。".into());
    }
    if session
        .client
        .peer_info()
        .and_then(|info| info.capabilities.resources.as_ref())
        .is_none_or(|r| r.subscribe != Some(true))
    {
        return Ok(false);
    }
    let mut requests = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(STOPPED.into()),
        requests = session.observers.lock() => requests
    };
    if requests.contains_key(&request_id) || requests.len() >= 256 {
        return Err("资源订阅重复或已达上限。".into());
    }
    if !requests.values().any(|v| v == &uri) {
        if requests
            .values()
            .collect::<std::collections::HashSet<_>>()
            .len()
            >= 128
        {
            return Err("该连接的订阅资源数已达上限。".into());
        }
        let request = rmcp::model::SubscribeRequest::new(rmcp::model::SubscribeRequestParams {
            uri: uri.clone(),
            meta: None,
        });
        let result = session
            .request(
                &server.config,
                &cancel,
                "订阅资源",
                rmcp::model::ClientRequest::SubscribeRequest(request),
                |_| {},
            )
            .await
            .map_err(|e| e.to_string())?;
        if !matches!(result, rmcp::model::ServerResult::EmptyResult(_)) {
            return Err("资源订阅响应格式错误。".into());
        }
    }
    requests.insert(request_id, uri);
    Ok(true)
}

pub async fn unobserve(id: &str, request_id: &str) {
    let slot = SESSIONS.lock().unwrap().get(id).cloned();
    let Some(slot) = slot else {
        return;
    };
    let Some(session) = slot.session.lock().await.clone() else {
        return;
    };
    let mut requests = session.observers.lock().await;
    if let Some(uri) = requests.remove(request_id)
        && !requests.values().any(|v| v == &uri)
    {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            session
                .client
                .unsubscribe(rmcp::model::UnsubscribeRequestParams { uri, meta: None }),
        )
        .await;
    }
}
