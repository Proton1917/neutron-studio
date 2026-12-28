//! Keep signed result URLs in Rust. Only the origin and a one-use decision ID reach the renderer.
use super::{Image, Job, ModelConfig, Protocol, TransportError};
use neutron_core::web::{is_public_address, public_addresses};
use reqwest::{Client, Url, header, redirect, retry};
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashMap, net::IpAddr, time::Duration};
use tokio::sync::oneshot;

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DownloadEvent {
    Confirm {
        ticket: String,
        origin: String,
        provider: bool,
        authenticated: bool,
    },
    Partial {
        skipped: usize,
        reason: String,
    },
}

struct Access<'a> {
    job: &'a Job<'a>,
    client: &'a Client,
    key: &'a str,
    provider: Url,
    decisions: HashMap<(String, bool), bool>,
}

impl Access<'_> {
    async fn confirm(&mut self, target: &Url, authenticated: bool) -> Result<(), String> {
        let origin = target.origin().ascii_serialization();
        let key = (origin.clone(), authenticated);
        let allowed = if let Some(decision) = self.decisions.get(&key) {
            *decision
        } else {
            let events = self.job.events.as_ref().ok_or("需要确认图片来源。")?;
            let ticket = uuid::Uuid::new_v4().to_string();
            let (sender, receiver) = oneshot::channel();
            self.job
                .active
                .0
                .lock()
                .unwrap()
                .get_mut(self.job.id)
                .ok_or("绘图任务已结束。")?
                .pending = Some((ticket.clone(), sender));
            events
                .send(DownloadEvent::Confirm {
                    ticket,
                    origin,
                    authenticated,
                    provider: target.origin() == self.provider.origin(),
                })
                .map_err(|_| "无法确认图片来源。")?;
            let allowed = receiver.await.map_err(|_| "下载确认已关闭。")?;
            self.decisions.insert(key, allowed);
            allowed
        };
        if allowed {
            Ok(())
        } else {
            Err("已取消下载该来源的图片。".into())
        }
    }

    async fn download(&mut self, mut target: Url) -> Result<Image, String> {
        let mut can_auth = !self.key.is_empty() && target.origin() == self.provider.origin();
        let mut authenticated = false;
        let mut redirects = 0;
        loop {
            let provider = target.origin() == self.provider.origin();
            check_source(&target, provider)?;
            self.confirm(&target, authenticated).await?;
            let client = if provider {
                self.client.clone()
            } else {
                public_client(&target).await?
            };
            let mut request = client.get(target.clone()).header(header::ACCEPT, "image/*");
            if authenticated {
                request = request.bearer_auth(self.key);
            }
            let response = request.send().await.map_err(network)?;
            let status = response.status().as_u16();
            if matches!(status, 401 | 403) && can_auth && !authenticated {
                authenticated = true;
                continue;
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                redirects += 1;
                if redirects > 20 {
                    return Err("图片地址重定向次数过多。".into());
                }
                let next = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| target.join(s).ok())
                    .ok_or("图片重定向地址无效。")?;
                if next.origin() != target.origin() {
                    can_auth = false;
                    authenticated = false;
                }
                target = next;
                continue;
            }
            return read_image(response).await;
        }
    }
}

fn network(error: reqwest::Error) -> String {
    TransportError::network(error).to_string()
}

fn host(url: &Url) -> &str {
    url.host_str()
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
}

fn check_source(url: &Url, provider: bool) -> Result<(), String> {
    if !matches!(url.scheme(), "https" | "http")
        || host(url).is_empty()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("图片地址必须是未嵌入账号或密码的 HTTP 或 HTTPS 链接。".into());
    }
    let name = host(url);
    let invalid = match name.parse::<IpAddr>() {
        Ok(ip) => !is_public_address(ip),
        Err(_) => {
            !name.contains('.')
                || [
                    ".localhost",
                    ".local",
                    ".internal",
                    ".home.arpa",
                    ".lan",
                    ".localdomain",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        }
    };
    if !provider && invalid {
        return Err("已阻止访问供应商以外的本机或内部网络图片地址。".into());
    }
    Ok(())
}

async fn public_client(url: &Url) -> Result<Client, String> {
    let addresses = public_addresses(url)
        .await
        .map_err(|_| "无法确认图片域名解析到安全的公网地址，未下载。")?;
    // Preserve the TLS name while using only the addresses just checked.
    Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .connect_timeout(Duration::from_secs(30))
        .resolve_to_addrs(url.host_str().ok_or("图片地址缺少主机名。")?, &addresses)
        .build()
        .map_err(network)
}

async fn read_image(mut response: reqwest::Response) -> Result<Image, String> {
    if !response.status().is_success() {
        return Err(format!(
            "图片下载失败（HTTP {}）。",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|len| len > Image::LIMIT as u64)
    {
        return Err("单张图片超过 16 MiB。".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if bytes.len() + chunk.len() > Image::LIMIT {
            return Err("单张图片超过 16 MiB。".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Image::from_bytes(bytes)
}

pub(super) async fn outputs(
    job: &Job<'_>,
    client: &Client,
    key: &str,
    model: &ModelConfig,
    response: &Value,
) -> Result<Vec<Image>, String> {
    let rows = response["data"]
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or("供应商未返回图片，请检查图像模型、提示词及内容限制。")?;
    let provider = Url::parse(&model.endpoint).map_err(|_| "供应商地址无效。")?;
    let mut access = Access {
        job,
        client,
        provider,
        key: if model.protocol == Protocol::Chat {
            key
        } else {
            ""
        },
        decisions: HashMap::new(),
    };
    let mut images = Vec::new();
    let mut failed = String::new();
    let mut total = 0;
    for row in rows {
        let value = row["b64_json"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| row["url"].as_str())
            .unwrap_or_default();
        let result = if value.starts_with("data:image/") {
            Image::decode(value)
        } else if let Ok(url) = Url::parse(value) {
            access.download(url).await
        } else {
            Image::decode(value)
        };
        match result {
            Ok(image) => {
                total += image.bytes.len();
                if total > 128 * 1024 * 1024 {
                    return Err("图片总量超过 128 MiB，请减少生成张数。".into());
                }
                images.push(image);
            }
            Err(error) => failed = error,
        }
    }
    if images.is_empty() {
        return Err(failed);
    }
    if !failed.is_empty()
        && let Some(events) = &job.events
    {
        let _ = events.send(DownloadEvent::Partial {
            skipped: rows.len() - images.len(),
            reason: failed,
        });
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_result_rejects_non_web_userinfo_and_internal_addresses_before_confirmation() {
        for address in [
            "file:///artifact.png",
            "https://user@images.invalid/a",
            "http://169.254.169.254/",
            "https://localhost./",
            "http://[::ffff:127.0.0.1]/",
            "https://node.lan/",
            "http://127.1/",
            "http://10.0.0.2/",
            "https://[::1]/",
            "http://host.local/",
        ] {
            assert!(check_source(&Url::parse(address).unwrap(), false).is_err());
        }
        assert!(check_source(&Url::parse("http://127.0.0.1:3123/item").unwrap(), true).is_ok());
        assert!(
            check_source(
                &Url::parse("https://cdn.example.invalid/i.png?sig=test").unwrap(),
                false
            )
            .is_ok()
        );
    }
}
