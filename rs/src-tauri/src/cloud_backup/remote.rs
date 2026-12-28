use chrono::{DateTime, Utc};
use neutron_core::transport::TransportError;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode, Url,
    header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, IF_NONE_MATCH},
};
use ring::{digest, hmac};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, time::Duration};
use tokio::{fs::File, io::AsyncWriteExt};

const INVALID: &str = "请检查云端地址、路径和认证信息。远程连接需要 HTTPS。";
const INVALID_FILE: &str = "请选择当前目录中的 .nsrs 备份文件。";
const INVALID_LIST: &str = "云端未返回有效的备份列表，请检查地址与读取权限。";
const DISK: &str = "无法读写暂存文件，请检查可用空间和资料目录权限。";
const MAX_LIST: usize = 8 * 1024 * 1024;
const DAV_PROPERTIES: &str = r#"<d:propfind xmlns:d="DAV:"><d:prop>
    <d:getcontentlength/><d:getlastmodified/><d:resourcetype/>
</d:prop></d:propfind>"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Destination {
    endpoint: String,
    path: String,
    user: String,
    secret: String,
    s3: Option<S3>,
}

#[derive(Deserialize)]
struct S3 {
    region: String,
    bucket: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub file_name: String,
    pub modified_time: String,
    pub size: u64,
}

pub struct Remote {
    pub endpoint: Url,
    config: Destination,
    prefix: String,
}

fn field(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && !value.contains(['/', '\\'])
        && !value.contains(char::is_control)
}

fn valid_file(value: &str) -> bool {
    field(value) && value.ends_with(".nsrs") && !value.starts_with('.') && value.len() <= 255
}

fn escape(value: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(value, SET).to_string()
}

fn network(err: reqwest::Error) -> String {
    TransportError::network(err).to_string()
}

fn checked(response: Response) -> Result<Response, String> {
    match response.status() {
        StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => Ok(response),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err("云端拒绝访问，请检查账号、凭据和目录权限。".into())
        }
        StatusCode::NOT_FOUND => Err("云端未找到备份文件或目录。".into()),
        StatusCode::PRECONDITION_FAILED => Err("云端已有同名备份，请更换文件名。".into()),
        status if status.is_redirection() => Err("云端返回重定向，请直接填写最终地址。".into()),
        status => Err(format!("云备份请求失败（HTTP {}）。", status.as_u16())),
    }
}

impl Remote {
    pub fn new(config: Destination) -> Result<Self, String> {
        let endpoint = Url::parse(&config.endpoint).map_err(|_| INVALID)?;
        let loopback = matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]"));
        if !(endpoint.scheme() == "https" || loopback && endpoint.scheme() == "http")
            || !endpoint.has_host()
            || endpoint.port() == Some(0)
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || config.endpoint.contains(['\\', '@'])
            || config
                .endpoint
                .contains(|c: char| c.is_control() || c.is_whitespace())
            || config.user.trim().is_empty()
            || config.user.contains([':', '\r', '\n'])
            || config.secret.is_empty()
        {
            return Err(INVALID.into());
        }
        if let Some(s3) = &config.s3
            && (!field(&s3.bucket)
                || !field(&s3.region)
                || !s3
                    .region
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                || !config
                    .user
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')))
        {
            return Err(INVALID.into());
        }
        let mut prefix = String::new();
        let root = config.path.trim_matches('/');
        if !root.is_empty() {
            if !root.split('/').all(field) {
                return Err(INVALID.into());
            }
            prefix = format!("{root}/");
        }
        Ok(Self {
            endpoint,
            config,
            prefix,
        })
    }

    fn path(&self, key: &str) -> Url {
        let mut url = self.endpoint.clone();
        let mut path = url.path().trim_end_matches('/').to_string();
        if let Some(s3) = &self.config.s3 {
            path.push('/');
            path.push_str(&escape(&s3.bucket));
        }
        path.push('/');
        path.push_str(&key.split('/').map(escape).collect::<Vec<_>>().join("/"));
        url.set_path(&path);
        url
    }

    fn file_url(&self, name: &str) -> Result<Url, String> {
        if !valid_file(name) {
            return Err(INVALID_FILE.into());
        }
        Ok(self.path(&format!("{}{name}", self.prefix)))
    }

    fn request(&self, client: &Client, method: Method, url: Url) -> Result<RequestBuilder, String> {
        let req = client
            .request(method.clone(), url.clone())
            .timeout(Duration::from_secs(15 * 60));
        let Some(s3) = &self.config.s3 else {
            return Ok(req.basic_auth(&self.config.user, Some(&self.config.secret)));
        };
        // S3 SigV4 signs the canonical request. HTTPS permits a streamed, unsigned payload.
        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let day = &stamp[..8];
        let scope = format!("{day}/{}/s3/aws4_request", s3.region);
        let mut host = url.host_str().ok_or(INVALID)?.to_string();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        let headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical = format!(
            "{method}\n{}\n{}\nhost:{host}\nx-amz-content-sha256:UNSIGNED-PAYLOAD\nx-amz-date:{stamp}\n\n{headers}\nUNSIGNED-PAYLOAD",
            url.path(),
            url.query().unwrap_or_default()
        );
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let request_hash = digest::digest(&digest::SHA256, canonical.as_bytes());
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
            hex(request_hash.as_ref())
        );
        let mut key = hmac::Key::new(
            hmac::HMAC_SHA256,
            format!("AWS4{}", self.config.secret).as_bytes(),
        );
        for value in [day, s3.region.as_str(), "s3", "aws4_request"] {
            key = hmac::Key::new(
                hmac::HMAC_SHA256,
                hmac::sign(&key, value.as_bytes()).as_ref(),
            );
        }
        let signature = hex(hmac::sign(&key, to_sign.as_bytes()).as_ref());
        let account = &self.config.user;
        let header = format!(
            "AWS4-HMAC-SHA256 Credential={account}/{scope}, SignedHeaders={headers}, Signature={signature}"
        );
        let mut auth = HeaderValue::from_str(&header).map_err(|_| INVALID)?;
        auth.set_sensitive(true);
        Ok(req
            .header(AUTHORIZATION, auth)
            .header("x-amz-content-sha256", "UNSIGNED-PAYLOAD")
            .header("x-amz-date", stamp))
    }

    fn properties(&self, client: &Client, url: Url, depth: &str) -> Result<RequestBuilder, String> {
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        Ok(self
            .request(client, method, url)?
            .header("Depth", depth)
            .header(CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(DAV_PROPERTIES))
    }

    async fn ensure_folder(&self, client: &Client) -> Result<(), String> {
        // A shared collection can permit file uploads without granting MKCOL on its parents.
        let mut missing = Vec::new();
        let mut path = self.prefix.as_str();
        while !path.is_empty() {
            let url = self.path(path);
            let response = self
                .properties(client, url.clone(), "0")?
                .send()
                .await
                .map_err(network)?;
            match response.status() {
                StatusCode::OK | StatusCode::MULTI_STATUS => break,
                StatusCode::NOT_FOUND => missing.push(url),
                _ => return checked(response).map(drop),
            }
            path = path
                .trim_end_matches('/')
                .rfind('/')
                .map_or("", |index| &path[..=index]);
        }
        for url in missing.into_iter().rev() {
            let method = Method::from_bytes(b"MKCOL").unwrap();
            let response = self
                .request(client, method, url)?
                .send()
                .await
                .map_err(network)?;
            checked(response)?;
        }
        Ok(())
    }

    pub async fn upload(&self, client: &Client, name: &str, source: &Path) -> Result<(), String> {
        let url = self.file_url(name)?;
        let file = File::open(source).await.map_err(|_| DISK)?;
        let len = file.metadata().await.map_err(|_| DISK)?.len();
        if self.config.s3.is_none() {
            self.ensure_folder(client).await?;
        }
        let response = self
            .request(client, Method::PUT, url)?
            .header(IF_NONE_MATCH, "*")
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(CONTENT_LENGTH, len)
            .body(file)
            .send()
            .await
            .map_err(network)?;
        checked(response)?;
        Ok(())
    }

    pub async fn download(&self, client: &Client, name: &str, target: &Path) -> Result<(), String> {
        let response = self
            .request(client, Method::GET, self.file_url(name)?)?
            .send()
            .await
            .map_err(network)?;
        let mut response = checked(response)?;
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(target)
            .await
            .map_err(|_| DISK)?;
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            file.write_all(&chunk).await.map_err(|_| DISK)?;
        }
        file.flush().await.map_err(|_| DISK)?;
        Ok(())
    }

    pub async fn delete(&self, client: &Client, name: &str) -> Result<(), String> {
        let response = self
            .request(client, Method::DELETE, self.file_url(name)?)?
            .send()
            .await
            .map_err(network)?;
        checked(response)?;
        Ok(())
    }

    pub async fn list(&self, client: &Client) -> Result<Vec<RemoteFile>, String> {
        let mut files = BTreeMap::new();
        let mut continuation: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut remaining = MAX_LIST;
        loop {
            let request = if self.config.s3.is_some() {
                let mut url = self.path("");
                let mut query =
                    format!("delimiter=%2F&list-type=2&prefix={}", escape(&self.prefix));
                if let Some(token) = &continuation {
                    query = format!("continuation-token={}&{query}", escape(token));
                }
                url.set_query(Some(&query));
                self.request(client, Method::GET, url)?
            } else {
                self.properties(client, self.path(&self.prefix), "1")?
            };
            let mut response = request.send().await.map_err(network)?;
            if self.config.s3.is_some() || response.status() != StatusCode::MULTI_STATUS {
                response = checked(response)?;
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(network)? {
                remaining = remaining.checked_sub(chunk.len()).ok_or(INVALID_LIST)?;
                body.extend(chunk);
            }
            let result: Listing =
                quick_xml::de::from_reader(body.as_slice()).map_err(|_| INVALID_LIST)?;
            match result {
                Listing::Multistatus { rows } if self.config.s3.is_none() => {
                    let root = self.path(&self.prefix);
                    for row in rows {
                        let Some(file) = row.file(&root) else {
                            continue;
                        };
                        files.insert(file.file_name.clone(), file);
                    }
                    break;
                }
                Listing::ListBucketResult {
                    contents,
                    truncated,
                    next,
                } if self.config.s3.is_some() => {
                    for entry in contents {
                        let Some(name) = entry
                            .key
                            .strip_prefix(&self.prefix)
                            .filter(|s| valid_file(s))
                        else {
                            continue;
                        };
                        files.insert(
                            name.to_string(),
                            RemoteFile {
                                file_name: name.to_string(),
                                modified_time: entry.last_modified,
                                size: entry.size,
                            },
                        );
                    }
                    if !truncated {
                        break;
                    }
                    let token = next
                        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                        .ok_or(INVALID_LIST)?;
                    continuation = Some(token);
                }
                _ => return Err(INVALID_LIST.into()),
            }
        }
        let mut files: Vec<_> = files.into_values().collect();
        files.sort_by(|a, b| b.modified_time.cmp(&a.modified_time));
        Ok(files)
    }
}

#[derive(Deserialize)]
enum Listing {
    #[serde(rename = "multistatus")]
    Multistatus {
        #[serde(rename = "response", default)]
        rows: Vec<DavRow>,
    },
    ListBucketResult {
        #[serde(rename = "Contents", default)]
        contents: Vec<Object>,
        #[serde(rename = "IsTruncated", default)]
        truncated: bool,
        #[serde(rename = "NextContinuationToken")]
        next: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Object {
    key: String,
    size: u64,
    last_modified: String,
}

#[derive(Deserialize)]
struct DavRow {
    href: String,
    #[serde(default)]
    propstat: Vec<DavStatus>,
}

#[derive(Deserialize)]
struct DavStatus {
    prop: DavProperties,
    status: String,
}

#[derive(Deserialize)]
struct DavProperties {
    getcontentlength: Option<String>,
    getlastmodified: Option<String>,
    resourcetype: Option<ResourceType>,
}

#[derive(Deserialize)]
struct ResourceType {
    collection: Option<()>,
}

impl DavRow {
    fn file(self, root: &Url) -> Option<RemoteFile> {
        let href = root.join(&self.href).ok()?;
        if href.origin() != root.origin() || href.query().is_some() || href.fragment().is_some() {
            return None;
        }
        let raw = percent_decode_str(href.path()).decode_utf8().ok()?;
        let prefix = percent_decode_str(root.path()).decode_utf8().ok()?;
        let name = raw
            .strip_prefix(prefix.as_ref())
            .filter(|name| valid_file(name))?;
        let mut size = 0;
        let mut modified = String::new();
        let mut valid = false;
        for entry in self.propstat {
            if entry.status.split_whitespace().nth(1) != Some("200") {
                continue;
            }
            valid = true;
            if entry
                .prop
                .resourcetype
                .is_some_and(|kind| kind.collection.is_some())
            {
                return None;
            }
            if let Some(value) = entry.prop.getcontentlength.and_then(|v| v.parse().ok()) {
                size = value;
            }
            if let Some(time) = entry
                .prop
                .getlastmodified
                .and_then(|v| DateTime::parse_from_rfc2822(&v).ok())
            {
                modified = time.to_utc().to_rfc3339();
            }
        }
        valid.then(|| RemoteFile {
            file_name: name.to_string(),
            modified_time: modified,
            size,
        })
    }
}
