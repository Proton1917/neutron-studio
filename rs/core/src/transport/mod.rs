//! One provider request per attempt. The caller owns retry policy and protocol completion.
mod bypass;
mod diagnostic;
pub(crate) mod pool;
mod sse;
#[cfg(test)]
mod tests;

use crate::model::WireRequest;
pub(crate) use diagnostic::stream_error;
use reqwest::{Client, Proxy, Url, header, redirect, retry};
pub(crate) use sse::SseDecoder;
pub use sse::SseFrame;
use std::time::Duration;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TransportError {
    #[error("已停止生成")]
    Cancelled,
    #[error("Astra 持续推理已到期，请点击继续生成以续期 24 小时")]
    Deadline,
    #[error("请填写 HTTP、HTTPS 或 SOCKS 代理地址，不含账号、密码、路径或查询参数")]
    Proxy,
    #[error("无法初始化网络客户端")]
    Client,
    #[error("请求地址、请求头或参数无效")]
    Request,
    #[error("连接失败，请检查网络、代理和证书")]
    Connect,
    #[error("请求或响应超时")]
    Timeout,
    #[error("响应传输中断")]
    Interrupted,
    #[error("HTTP {0}，{reason}", reason = http_reason(*.0))]
    Http(u16),
    #[error("HTTP {0}，{1}")]
    HttpHint(u16, &'static str),
    #[error("服务未返回 SSE 事件流，请检查接口地址及模型协议")]
    NotStream,
    #[error("事件流包含无效的 UTF-8 数据")]
    Encoding,
    #[error("单个流式事件超过 32 MiB")]
    FrameTooLarge,
    #[error("响应在事件接收完整前中断")]
    IncompleteFrame,
    #[error("{0}")]
    Protocol(String),
    #[error("{0}")]
    MissingEnd(String),
}

fn http_reason(code: u16) -> &'static str {
    match code {
        300..=399 => "服务要求重定向，请直接填写最终接口地址",
        400 | 422 => "服务不接受当前请求，请检查模型和参数",
        401 => "请检查 API 密钥",
        403 => "请检查账号和模型访问权限",
        402 => "供应商余额不足或需要付费",
        404 | 405 => "请检查接口地址、协议和模型名称",
        407 => "代理要求认证，请检查系统代理或更换代理地址",
        408 => "服务等待请求超时",
        413 => "请求过大，请缩短上下文或减小附件",
        429 => "已达到供应商的速率或用量限制",
        500..=599 => "供应商或网关暂时不可用",
        _ => "请求未成功",
    }
}

impl TransportError {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Connect
                | Self::Timeout
                | Self::Interrupted
                | Self::IncompleteFrame
                | Self::MissingEnd(_)
                | Self::Http(408 | 500 | 502..=504 | 529)
                | Self::HttpHint(408 | 500 | 502..=504 | 529, _)
        )
    }

    // reqwest errors can contain the full URL, including query credentials.
    pub fn network(error: reqwest::Error) -> Self {
        if error.is_builder() {
            Self::Request
        } else if error.is_timeout() {
            Self::Timeout
        } else if error.is_connect() {
            // reqwest wraps an HTTPS proxy's 407 in hyper-util's private tunnel error.
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                if cause.to_string() == "tunnel error: proxy authorization required" {
                    return Self::Http(407);
                }
                source = cause.source();
            }
            Self::Connect
        } else {
            Self::Interrupted
        }
    }
}

pub(crate) fn proxy(address: &str) -> Result<Url, TransportError> {
    let (_, authority) = address.split_once("://").ok_or(TransportError::Proxy)?;
    // URL parsing normally strips controls and collapses "/path/.." to "/".
    if address.contains(|c: char| c.is_control() || c.is_whitespace())
        || authority
            .strip_suffix('/')
            .unwrap_or(authority)
            .contains(['/', '\\'])
    {
        return Err(TransportError::Proxy);
    }
    let url = Url::parse(address).map_err(|_| TransportError::Proxy)?;
    if !matches!(
        url.scheme(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) || !url.has_host()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(TransportError::Proxy);
    }
    Ok(url)
}

/// None uses the system proxy, an empty string selects direct mode.
pub fn client(address: Option<&str>) -> Result<Client, TransportError> {
    configured_client(address, "")
}

/// Report the route for this target. A system proxy can choose its route at connection time.
pub fn client_for(
    address: Option<&str>,
    bypass_rules: &str,
    target: &str,
) -> Result<(Client, &'static str), TransportError> {
    let target = Url::parse(target).map_err(|_| TransportError::Request)?;
    if !matches!(target.scheme(), "http" | "https") || !target.has_host() {
        return Err(TransportError::Request);
    }
    let route = match address {
        None => "fallback",
        Some("") => "direct",
        Some(_) if bypass::matches(bypass_rules, &target) => "bypassed",
        Some(_) => "proxy",
    };
    Ok((configured_client(address, bypass_rules)?, route))
}

fn configured_client(address: Option<&str>, bypass_rules: &str) -> Result<Client, TransportError> {
    static CLIENTS: pool::Pool<(Option<String>, String)> = pool::Pool::new();
    let key = (address.map(str::to_owned), bypass_rules.to_owned());
    CLIENTS.get(key, || {
        let builder = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120 * 60))
            .redirect(redirect::Policy::none())
            .retry(retry::never());
        let builder = match address {
            None => builder,
            Some("") => builder.no_proxy(),
            Some(address) => {
                let endpoint = proxy(address)?;
                let rules = bypass_rules.to_owned();
                builder.proxy(Proxy::custom(move |target| {
                    (!bypass::matches(&rules, target)).then(|| endpoint.clone())
                }))
            }
        };
        builder.build().map_err(|_| TransportError::Client)
    })
}

async fn post(
    client: &Client,
    request: WireRequest,
    accept: &'static str,
) -> Result<reqwest::Response, TransportError> {
    let mut post = client.post(request.url);
    if !request
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("accept"))
    {
        post = post.header(header::ACCEPT, accept);
    }
    for (name, value) in request.headers {
        let mut header =
            header::HeaderValue::from_str(&value).map_err(|_| TransportError::Request)?;
        header.set_sensitive(true);
        post = post.header(name, header);
    }
    let post = post.json(&request.body);
    drop(request.body);
    let response = post.send().await.map_err(TransportError::network)?;
    let mime = response.headers().get(header::CONTENT_TYPE).map(|v| {
        v.to_str()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
    });
    if !response.status().is_success()
        || accept == "text/event-stream"
            && mime.is_some_and(|mime| {
                ![
                    "text/event-stream",
                    "text/plain",
                    "application/octet-stream",
                ]
                .iter()
                .any(|ty| mime.eq_ignore_ascii_case(ty))
            })
    {
        let json = mime.is_some_and(|m| {
            m.eq_ignore_ascii_case("application/json")
                || m.eq_ignore_ascii_case("application/problem+json")
        });
        return Err(diagnostic::rejection(response, json).await);
    }
    Ok(response)
}

pub(crate) async fn json(
    client: &Client,
    request: WireRequest,
    cancel: CancellationToken,
) -> Result<serde_json::Value, TransportError> {
    let send = async {
        let mut response = post(client, request, "application/json").await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(TransportError::network)? {
            if bytes.len() + chunk.len() > sse::MAX_FRAME_BYTES {
                return Err(TransportError::FrameTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| TransportError::Protocol("供应商未返回完整的 JSON 响应".into()))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Cancelled),
        result = send => result,
    }
}

/// Delivers complete frames, including terminal and provider error frames, in wire order.
/// A clean HTTP EOF still requires the protocol decoder's finish check.
pub async fn stream(
    client: &Client,
    request: WireRequest,
    cancel: CancellationToken,
    mut on_frame: impl FnMut(SseFrame) -> Result<(), String> + Send,
) -> Result<(), TransportError> {
    stream_until(client, request, cancel, |frame| {
        on_frame(frame).map(|()| false)
    })
    .await
    .map(drop)
}

/// The protocol can also signal a terminal event in a data-only frame.
/// Returns false on HTTP EOF before a terminal event.
pub(crate) async fn stream_until(
    client: &Client,
    request: WireRequest,
    cancel: CancellationToken,
    mut on_frame: impl FnMut(SseFrame) -> Result<bool, String> + Send,
) -> Result<bool, TransportError> {
    let send = async {
        let mut response = post(client, request, "text/event-stream").await?;
        let mut decoder = SseDecoder::default();
        while let Some(chunk) = response.chunk().await.map_err(TransportError::network)? {
            for &byte in chunk.iter() {
                if let Some(frame) = decoder.feed(byte)? {
                    if cancel.is_cancelled() {
                        return Err(TransportError::Cancelled);
                    }
                    let terminal = frame.is_terminal();
                    let complete = on_frame(frame).map_err(TransportError::Protocol)?;
                    if terminal || complete {
                        return Ok(true);
                    }
                }
            }
        }
        decoder.finish().map(|()| false)
    };

    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(TransportError::Cancelled),
        result = send => result,
    }
}
