use super::CLEANUP;
use reqwest::{Client, header::HeaderMap};
use rmcp::{
    model::{
        ClientJsonRpcMessage, ClientNotification, RequestId, ServerJsonRpcMessage, ServerResult,
    },
    transport::{
        common::client_side_sse::BoxedSseResponse,
        streamable_http_client::{
            StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse as Response,
        },
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

type Error = StreamableHttpError<reqwest::Error>;

// rmcp serializes HTTP POSTs. Interrupt a pending JSON request so the worker
// can send notifications/cancelled before the server finishes that request.
#[derive(Clone)]
pub(super) struct Http {
    client: Arc<OnceLock<Client>>,
    interrupt: CancellationToken,
    limit: Duration,
    custom: HeaderMap,
    requests: Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
}

impl Http {
    pub fn new(interrupt: CancellationToken, limit: Duration, custom: HeaderMap) -> Self {
        Self {
            client: Arc::default(),
            interrupt,
            limit,
            custom,
            requests: Arc::default(),
        }
    }

    pub fn cancel(&self, id: &RequestId) {
        self.requests
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_default()
            .cancel();
    }

    fn client(&self) -> Result<&Client, Error> {
        self.client.get().ok_or(Error::TransportChannelClosed)
    }

    pub(super) fn build(&self, uri: &str, mut headers: HeaderMap) -> Result<Client, Error> {
        use crate::transport::pool::Pool;
        static CLIENTS: Pool<(bool, Duration, Option<reqwest::header::HeaderValue>)> = Pool::new();
        let direct = reqwest::Url::parse(uri)
            .ok()
            .is_some_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")));
        let version = headers.get("mcp-protocol-version").cloned();
        let build = || {
            headers.insert(
                "http-referer",
                reqwest::header::HeaderValue::from_static(
                    "https://github.com/Proton1917/neutron-studio",
                ),
            );
            headers.insert(
                "x-title",
                reqwest::header::HeaderValue::from_static("Neutron Studio"),
            );
            headers.extend(self.custom.clone());
            let mut builder = Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .default_headers(headers)
                .connect_timeout(self.limit.max(Duration::from_secs(180)) + CLEANUP);
            if direct {
                builder = builder.no_proxy();
            }
            Ok(builder.build()?)
        };
        // Credentials stay in this session and must never enter the shared client pool.
        if self.custom.is_empty() {
            CLIENTS.get((direct, self.limit, version), build)
        } else {
            build()
        }
    }
}

impl StreamableHttpClient for Http {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
    ) -> Result<Response, Error> {
        let notification = match &message {
            ClientJsonRpcMessage::Notification(n) => Some(&n.notification),
            _ => None,
        };
        let initializing = matches!(
            notification,
            Some(ClientNotification::InitializedNotification(_))
        );
        let cancelling = matches!(
            notification,
            Some(ClientNotification::CancelledNotification(_))
        );
        let request = match &message {
            ClientJsonRpcMessage::Request(req) => Some(req.id.clone()),
            _ => None,
        };
        let stop = {
            let mut requests = self.requests.lock().unwrap();
            if let Some(ClientNotification::CancelledNotification(n)) = notification {
                requests.remove(&n.params.request_id);
            }
            request
                .as_ref()
                .map(|id| requests.entry(id.clone()).or_default().clone())
                .unwrap_or_default()
        };
        let limit = if self.client.get().is_none() {
            self.limit.max(Duration::from_secs(180))
        } else {
            self.limit
        };
        let post = async {
            if let Some(client) = self.client.get() {
                return client
                    .post_message(uri.clone(), message, session.clone(), None)
                    .await;
            }
            let initial = self.build(&uri, HeaderMap::new())?;
            let response = initial
                .post_message(uri.clone(), message, None, None)
                .await?;
            let (reply, id) = response.expect_initialized::<reqwest::Error>().await?;
            if let ServerJsonRpcMessage::Response(result) = &reply
                && let ServerResult::InitializeResult(info) = &result.result
            {
                let mut headers = HeaderMap::new();
                let version =
                    info.protocol_version.to_string().parse().map_err(|_| {
                        Error::UnexpectedServerResponse("invalid MCP version".into())
                    })?;
                headers.insert("mcp-protocol-version", version);
                let _ = self.client.set(self.build(&uri, headers)?);
            }
            Ok(Response::Json(reply, id))
        };
        let result = tokio::select! {
            biased;
            _ = stop.cancelled() => Err(Error::TransportChannelClosed),
            _ = self.interrupt.cancelled(), if !cancelling => Err(Error::TransportChannelClosed),
            result = post => result,
            _ = tokio::time::sleep(limit + CLEANUP) => Err(Error::TransportChannelClosed),
            _ = tokio::time::sleep(CLEANUP), if cancelling => Err(Error::TransportChannelClosed),
        };
        if let Some(id) = request {
            self.requests.lock().unwrap().remove(&id);
        }
        // The SDK's normal DELETE runs only after notifications/initialized succeeds.
        if initializing
            && !matches!(result, Ok(Response::Accepted))
            && let Some(id) = session
        {
            let _ = self.delete_session(uri, id, None).await;
        }
        result
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        last_event_id: Option<String>,
        _: Option<String>,
    ) -> Result<BoxedSseResponse, Error> {
        self.client()?
            .get_stream(uri, session, last_event_id, None)
            .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _: Option<String>,
    ) -> Result<(), Error> {
        tokio::time::timeout(CLEANUP, self.client()?.delete_session(uri, session, None))
            .await
            .unwrap_or(Err(Error::TransportChannelClosed))
    }
}
