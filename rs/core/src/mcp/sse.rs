//! Legacy HTTP+SSE uses one GET stream and a server-provided, same-origin POST endpoint.
use crate::transport::{SseDecoder, SseFrame};
use reqwest::{Client, Response, Url, header};
use rmcp::{
    RoleClient,
    model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    transport::Transport,
};
use std::{collections::VecDeque, time::Duration};

pub(super) struct Sse {
    client: Client,
    response: Response,
    decoder: SseDecoder,
    frames: VecDeque<SseFrame>,
    endpoint: Url,
    limit: Duration,
}

impl Sse {
    pub async fn connect(
        client: Client,
        url: &str,
        limit: Duration,
    ) -> Result<Option<Self>, String> {
        let response = client
            .get(url)
            .header(header::ACCEPT, "text/event-stream")
            .send()
            .await
            .map_err(|_| "无法建立 MCP SSE 连接。")?;
        if response.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            return Ok(None);
        }
        if !response.status().is_success()
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("text/event-stream")
                })
        {
            return Err("服务器未返回 MCP 事件流。".into());
        }
        let endpoint = response.url().clone();
        let mut transport = Self {
            client,
            response,
            decoder: Default::default(),
            frames: Default::default(),
            endpoint,
            limit,
        };
        let first = transport
            .frame()
            .await
            .ok_or("MCP 事件流在连接期间断开。")?;
        if first.event.as_deref() != Some("endpoint") {
            return Err("MCP 事件流未提供消息地址。".into());
        }
        let target = transport
            .endpoint
            .join(&first.data)
            .map_err(|_| "MCP 消息地址无效。")?;
        if target.origin() != transport.endpoint.origin()
            || !target.username().is_empty()
            || target.password().is_some()
            || target.fragment().is_some()
        {
            return Err("MCP 消息地址必须与事件流同源，不得包含身份信息或片段。".into());
        }
        transport.endpoint = target;
        Ok(Some(transport))
    }

    async fn frame(&mut self) -> Option<SseFrame> {
        loop {
            if let Some(frame) = self.frames.pop_front() {
                return Some(frame);
            }
            let bytes = self.response.chunk().await.ok()??;
            for byte in bytes {
                if let Some(frame) = self.decoder.feed(byte).ok()? {
                    self.frames.push_back(frame);
                }
            }
        }
    }
}

impl Transport<RoleClient> for Sse {
    type Error = std::io::Error;
    fn send(
        &mut self,
        item: ClientJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let request = self
            .client
            .post(self.endpoint.clone())
            .timeout(self.limit)
            .json(&item);
        async move {
            let response = request
                .send()
                .await
                .map_err(|_| std::io::Error::other("MCP 消息发送失败。"))?;
            if !response.status().is_success() {
                return Err(std::io::Error::other("MCP 服务拒绝了消息。"));
            }
            Ok(())
        }
    }
    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        loop {
            let frame = self.frame().await?;
            if matches!(frame.event.as_deref(), Some("message") | None) {
                return serde_json::from_str(&frame.data).ok();
            }
        }
    }
    async fn close(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}
