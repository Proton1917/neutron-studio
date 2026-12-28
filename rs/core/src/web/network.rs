use super::{INVALID, Page};
use dom_query::Document;
use regex::Regex;
use reqwest::{Client, RequestBuilder, Response, Url};
use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

const UNSAFE: &str = "仅支持不含凭据的公开 HTTP(S) 网页，不能访问本机、内网或保留地址。";
const LARGE: &str = "网络工具响应超过 2 MiB。";
const MAX: usize = 2 * 1024 * 1024;

pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => !matches!(
            v.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(v) => {
            matches!(v.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    v.segments(),
                    [0x2001, 0x0000..=0x01ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, ..]
                )
        }
    }
}

pub(super) fn rules(patterns: Value) -> Result<Vec<Regex>, String> {
    let invalid = "无效的网址排除规则。";
    let mut rules = Vec::new();
    for raw in patterns.as_array().ok_or(invalid)? {
        let pattern = raw.as_str().ok_or(invalid)?.trim();
        if pattern.is_empty() {
            continue;
        }
        let expr = if pattern == "<all_urls>" {
            ".*".to_string()
        } else if let Some(raw) = pattern.strip_prefix('/').and_then(|p| p.strip_suffix('/')) {
            raw.to_string()
        } else if let Some((scheme, rest)) = pattern.split_once("://") {
            let (host, path) = rest.split_once('/').ok_or(invalid)?;
            let scheme = if scheme == "*" {
                "https?".into()
            } else {
                regex::escape(scheme)
            };
            let host = if host == "*" {
                "[^/]+".into()
            } else if let Some(host) = host.strip_prefix("*.") {
                format!("(?:[^/]+\\.)?{}", regex::escape(host))
            } else {
                regex::escape(host)
            };
            format!(
                "^(?i:{scheme}://{host})(?::[0-9]+)?/{}$",
                regex::escape(path).replace("\\*", ".*")
            )
        } else {
            regex::escape(pattern)
        };
        rules.push(Regex::new(&expr).map_err(|_| invalid)?);
    }
    Ok(rules)
}

pub(super) fn page_url(raw: &str, rules: &[Regex]) -> Result<Url, String> {
    if raw.len() > 4096 || raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err(UNSAFE.into());
    }
    let mut url = Url::parse(raw).map_err(|_| UNSAFE)?;
    url.set_fragment(None);
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query_pairs().any(|(key, _)| {
            let key = key.to_lowercase();
            key == "key"
                || key.ends_with("_key")
                || [
                    "apikey",
                    "token",
                    "password",
                    "signature",
                    "credential",
                    "secret",
                    "auth",
                    "session",
                ]
                .iter()
                .any(|s| key.contains(s))
        })
    {
        return Err(UNSAFE.into());
    }
    let host = url.host_str().ok_or(UNSAFE)?.trim_end_matches('.');
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !public(ip) {
            return Err(UNSAFE.into());
        }
    } else if !host.contains('.')
        || [
            ".localhost",
            ".local",
            ".lan",
            ".internal",
            ".home.arpa",
            ".localdomain",
            ".onion",
            ".invalid",
        ]
        .iter()
        .any(|tail| host.ends_with(tail))
    {
        return Err(UNSAFE.into());
    }
    if rules.iter().any(|r| r.is_match(url.as_str())) {
        return Err("网页命中排除规则。".into());
    }
    Ok(url)
}

pub async fn public_addresses(url: &Url) -> Result<Vec<SocketAddr>, String> {
    let host = url.host_str().ok_or(UNSAFE)?.trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or(UNSAFE)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if public(ip) {
            Ok(vec![SocketAddr::new(ip, port)])
        } else {
            Err(UNSAFE.into())
        };
    }
    let addresses: Vec<_> = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| "网页地址解析超时。")?
    .map_err(|_| "无法解析网页地址。")?
    .collect();
    if addresses.is_empty() || !addresses.iter().all(|a| public(a.ip())) {
        return Err(UNSAFE.into());
    }
    Ok(addresses)
}

pub(super) async fn send(request: RequestBuilder) -> Result<Response, String> {
    request
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| "网络工具连接失败。".to_owned())
}

pub(super) async fn read(mut response: Response) -> Result<String, String> {
    if !response.status().is_success() || response.status() == 202 {
        return Err(format!(
            "网络服务返回 HTTP {}。",
            response.status().as_u16()
        ));
    }
    if response.content_length().is_some_and(|n| n > MAX as u64) {
        return Err(LARGE.into());
    }
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "网络工具响应中断。")? {
        if bytes.len() + chunk.len() > MAX {
            return Err(LARGE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "响应不是 UTF-8 文本。".into())
}

pub(super) fn html_page(url: &str, html: &str) -> Result<Page, String> {
    let doc = Document::from(html);
    let title = doc.select_single("title").text().trim().to_owned();
    doc.select(
        "script,style,noscript,iframe,svg,nav,footer,template,form,[hidden],[aria-hidden=true]",
    )
    .remove();
    let main = doc.select_single("article,main,[role=main]");
    let body = if main.is_empty() {
        doc.select_single("body")
    } else {
        main
    };
    let content = body.formatted_text().trim().to_string();
    if content.is_empty() {
        return Err(INVALID.into());
    }
    Ok(Page {
        title,
        url: url.into(),
        content,
    })
}

pub(super) async fn fetch(input: &str, rules: &[Regex]) -> Result<Page, String> {
    let mut url = page_url(input, rules)?;
    for _ in 0..5 {
        let addresses = public_addresses(&url).await?;
        // Pin the checked answers for this hop, including every redirect.
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .resolve_to_addrs(url.host_str().ok_or(UNSAFE)?, &addresses)
            .build()
            .map_err(|_| "创建网页请求失败。")?;
        let response = send(client.get(url.clone()).header(
            "Accept",
            "text/html,text/plain,text/markdown,application/xhtml+xml",
        ))
        .await?;
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get("location")
                .and_then(|h| h.to_str().ok())
                .ok_or(UNSAFE)?;
            let target = page_url(url.join(next).map_err(|_| UNSAFE)?.as_str(), rules)?;
            if url.scheme() == "https" && target.scheme() != "https" {
                return Err(UNSAFE.into());
            }
            url = target;
            continue;
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        return match mime.as_str() {
            "text/html" | "application/xhtml+xml" => {
                html_page(url.as_str(), &read(response).await?)
            }
            "text/plain" | "text/markdown" | "application/json" => Ok(Page {
                title: url.to_string(),
                url: url.to_string(),
                content: read(response).await?,
            }),
            _ => Err("此网页未返回可读取的文本。".into()),
        };
    }
    Err("网页重定向次数过多。".into())
}
