//! Only explicitly discovered servers can advertise tools. Each operation owns its
//! transport so stopping one answer cannot kill a concurrent answer's session.
mod config;
mod credentials;
pub use config::save_edit;
pub use credentials::Edit;
mod http;
use crate::model::{Tool, ToolCall};
pub use config::{load, save, save_permissions};
use rmcp::{
    ClientHandler, RoleClient, ServiceExt,
    model::{
        CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam,
        ReadResourceRequest, ReadResourceRequestParams, ResourceContents, ServerResult,
    },
    service::{NotificationContext, PeerRequestOptions, RequestHandle, RunningService},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::watch,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Endpoint {
    Stdio { command: String, args: Vec<String> },
    Http { url: String },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub name: String,
    pub endpoint: Endpoint,
    pub timeout_secs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<credentials::Fields>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    pub config: Config,
    pub enabled: bool,
    pub tools: Vec<ExternalTool>,
    pub resources: Vec<Resource>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ExternalTool {
    pub name: String,
    pub alias: String,
    pub description: String,
    pub parameters: Value,
    pub enabled: bool,
    #[serde(default, rename = "autoApprove")]
    pub auto_approve: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Value>,
}

impl ExternalTool {
    pub fn allows_automatic(&self) -> bool {
        self.auto_approve
            && self.enabled
            && !self.description.trim().is_empty()
            && self.parameters.get("type").is_some_and(|v| v == "object")
            && self.policy.as_ref().is_some_and(Value::is_object)
    }

    pub fn same_definition(&self, other: &Self) -> bool {
        self.alias == other.alias
            && self.name == other.name
            && self.description == other.description
            && self.parameters == other.parameters
            && self.policy == other.policy
    }
}

fn policy(tool: &rmcp::model::Tool) -> Value {
    serde_json::json!({
        "annotations": tool.annotations,
        "execution": tool.execution,
        "outputSchema": tool.output_schema,
        "visibility": tool.meta.as_ref().and_then(|m| m.get("ui")).and_then(|ui| ui.get("visibility"))
    })
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Resource {
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

// Arguments are visible in the process list and persisted outside the Keychain.
fn credential_argument(raw: &str) -> bool {
    fn secret(name: &str) -> bool {
        matches!(
            name.to_ascii_lowercase().replace(['-', '_'], "").as_str(),
            "apikey"
                | "xapikey"
                | "token"
                | "accesstoken"
                | "authtoken"
                | "password"
                | "clientsecret"
                | "authorization"
                | "proxyauthorization"
                | "bearer"
        )
    }
    let arg = raw.trim();
    let name = arg.split(['=', ':', ' ', '\t']).next().unwrap_or_default();
    if (arg.starts_with('-') || arg.len() != name.len()) && secret(name) {
        return true;
    }
    let value = arg
        .strip_prefix('-')
        .and_then(|s| s.split_once('='))
        .map_or(arg, |(_, v)| v);
    reqwest::Url::parse(value).is_ok_and(|url| {
        !url.username().is_empty()
            || url.password().is_some()
            || url.query_pairs().any(|(key, _)| secret(&key))
    })
}

impl Config {
    fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.timeout_secs == 0 {
            return Err("请填写服务名称和正整数秒数。".into());
        }
        match &self.endpoint {
            Endpoint::Stdio { command, .. } if command.trim().is_empty() => {
                Err("请填写可执行文件路径。".into())
            }
            Endpoint::Stdio { args, .. } if args.iter().any(|arg| credential_argument(arg)) => {
                Err("启动参数会明文保存，请移除密钥、密码或认证头。".into())
            }
            Endpoint::Http { url } => {
                if url.contains(|c: char| c.is_control() || c.is_whitespace() || c == '\\')
                    || url
                        .split_once("://")
                        .is_none_or(|(_, rest)| rest.starts_with('/'))
                {
                    return Err("请填写完整的 HTTP 或 HTTPS 地址。".into());
                }
                let url =
                    reqwest::Url::parse(url).map_err(|_| "请填写完整的 HTTP 或 HTTPS 地址。")?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host().is_none()
                    || url.port() == Some(0)
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err("服务地址仅支持 HTTP 或 HTTPS，不能含凭据、查询参数或片段。".into());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn limit(&self) -> Duration {
        Duration::from_secs(self.timeout_secs.into())
    }
}

pub fn validate(servers: &[Server]) -> Result<(), String> {
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    let mut aliases = HashSet::new();
    for server in servers {
        server.config.validate()?;
        if let Some(id) = &server.id
            && (!ids.insert(id) || Uuid::parse_str(id).is_err())
        {
            return Err("MCP 服务标识无效或重复。".into());
        }
        if !names.insert(server.config.name.trim()) {
            return Err("服务名称重复，请使用不同名称。".into());
        }
        let mut tool_names = HashSet::new();
        for tool in &server.tools {
            if tool.name.trim().is_empty()
                || !tool_names.insert(&tool.name)
                || !tool.alias.starts_with("mcp_")
                || !aliases.insert(&tool.alias)
            {
                return Err("工具标识冲突，请重新发现工具。".into());
            }
        }
    }
    Ok(())
}

pub fn find_tool<'a>(servers: &'a [Server], alias: &str) -> Option<(&'a Server, &'a ExternalTool)> {
    enabled(servers).find(|(_, tool)| tool.alias == alias)
}

fn enabled(servers: &[Server]) -> impl Iterator<Item = (&Server, &ExternalTool)> {
    servers.iter().filter(|s| s.enabled).flat_map(|server| {
        server
            .tools
            .iter()
            .filter(|t| t.enabled)
            .map(move |t| (server, t))
    })
}

pub fn tools(servers: &[Server]) -> Vec<Tool> {
    enabled(servers)
        .map(|(server, t)| Tool {
            name: t.alias.clone(),
            description: format!("{} / {}\n{}", server.config.name, t.name, t.description),
            parameters: t.parameters.clone(),
        })
        .collect()
}

struct Handler(watch::Sender<Option<ProgressNotificationParam>>);
impl ClientHandler for Handler {
    async fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        self.0.send_replace(Some(params));
    }
}

type Client = RunningService<RoleClient, Handler>;
struct Session {
    client: Client,
    child: Option<Child>,
    interrupt: CancellationToken,
    progress: watch::Receiver<Option<ProgressNotificationParam>>,
}

const STOPPED: &str = "MCP 请求已取消。";
const CLEANUP: Duration = Duration::from_millis(350);

async fn timed<T>(
    config: &Config,
    cancel: &CancellationToken,
    operation: &str,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(STOPPED.into()),
        result = timeout(config.limit(), work) => result.unwrap_or_else(|_| {
            Err(format!("MCP {operation}超时（{} 秒）。", config.timeout_secs))
        }),
    }
}

impl Session {
    async fn open(config: &Config, cancel: &CancellationToken) -> Result<Self, String> {
        config.validate()?;
        timed(config, cancel, "连接", async {
            let values = match &config.fields {
                Some(fields) => credentials::read(fields, &config.endpoint).await?,
                None => Default::default(),
            };
            Self::connect(config, values).await
        })
        .await
    }

    async fn connect(config: &Config, values: credentials::Values) -> Result<Self, String> {
        let (tx, progress) = watch::channel(None);
        let handler = Handler(tx);
        let mut child = None;
        let interrupt = CancellationToken::new();
        let guard = interrupt.clone().drop_guard();
        let client = match &config.endpoint {
            Endpoint::Stdio { command, args } => {
                // A desktop app may inherit credentials unrelated to this server.
                let mut cmd = Command::new(command);
                cmd.env_clear().env(
                    "PATH",
                    "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                );
                for key in ["HOME", "USER", "LANG", "TMPDIR"] {
                    if let Some(value) = std::env::var_os(key) {
                        cmd.env(key, value);
                    }
                }
                let mut process = cmd
                    .envs(&values)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("启动 MCP 服务失败，请检查文件路径与执行权限。{e}"))?;
                let io = (
                    process.stdout.take().unwrap(),
                    process.stdin.take().unwrap(),
                );
                child = Some(process);
                handler.serve(io).await
            }
            Endpoint::Http { url } => {
                let transport = StreamableHttpClientTransport::with_client(
                    http::Http::new(interrupt, config.limit(), credentials::headers(&values)?),
                    StreamableHttpClientTransportConfig::with_uri(url.clone()),
                );
                handler.serve(transport).await
            }
        }
        .map_err(|_| "MCP 初始化失败，请检查服务地址、参数和协议。")?;
        Ok(Self {
            client,
            child,
            interrupt: guard.disarm(),
            progress,
        })
    }

    async fn cancel(&self, handle: RequestHandle<RoleClient>, reason: &str) {
        self.interrupt.cancel();
        let _ = timeout(CLEANUP, handle.cancel(Some(reason.to_owned()))).await;
    }

    async fn close(mut self) {
        self.interrupt.cancel();
        let _ = self.client.close_with_timeout(CLEANUP).await;
        if let Some(mut child) = self.child.take()
            && timeout(CLEANUP, child.wait()).await.is_err()
        {
            let _ = child.kill().await;
        }
    }
}

async fn visible_tools(client: &Client) -> Result<Vec<rmcp::model::Tool>, String> {
    if client
        .peer_info()
        .is_none_or(|i| i.capabilities.tools.is_none())
    {
        return Ok(Vec::new());
    }
    let mut tools = client
        .list_all_tools()
        .await
        .map_err(|_| "MCP 工具发现失败。")?;
    tools.retain(|t| {
        t.meta
            .as_ref()
            .and_then(|m| m.get("ui"))
            .and_then(|ui| ui.get("visibility"))
            .is_none_or(|v| {
                v.as_array()
                    .is_some_and(|values| values.iter().any(|item| item == "model"))
            })
    });
    Ok(tools)
}

fn alias(server: &str, name: &str) -> String {
    let slug = |s: &str, n| {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(n)
            .collect::<String>()
    };
    // A refreshed catalog gets new IDs, so an old approval cannot target a replacement endpoint.
    format!(
        "mcp_{}_{}_{:.12}",
        slug(server, 12),
        slug(name, 34),
        Uuid::new_v4().simple().to_string()
    )
}

pub async fn discover(config: Config, cancel: CancellationToken) -> Result<Server, String> {
    let session = Session::open(&config, &cancel).await?;
    let info = session.client.peer_info();
    let version = info.map(|i| i.server_info.version.clone());
    let instructions = info.and_then(|i| i.instructions.clone());
    let catalog = timed(&config, &cancel, "发现工具和资源", async {
        let tools = visible_tools(&session.client)
            .await?
            .into_iter()
            .map(|t| ExternalTool {
                auto_approve: false,
                policy: Some(policy(&t)),
                alias: alias(&config.name, &t.name),
                name: t.name.into_owned(),
                description: t.description.unwrap_or_default().into_owned(),
                parameters: Value::Object((*t.input_schema).clone()),
                enabled: true,
            })
            .collect();
        let resources = if session
            .client
            .peer_info()
            .is_some_and(|i| i.capabilities.resources.is_some())
        {
            session
                .client
                .list_all_resources()
                .await
                .map_err(|_| "MCP 资源发现失败。")?
                .into_iter()
                .map(|r| Resource {
                    name: r.raw.name,
                    uri: r.raw.uri,
                    description: r.raw.description,
                    mime_type: r.raw.mime_type,
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok((tools, resources))
    })
    .await;
    session.close().await;
    let (tools, resources) = catalog?;
    Ok(Server {
        id: Some(Uuid::new_v4().to_string()),
        version,
        instructions,
        config,
        enabled: true,
        tools,
        resources,
    })
}

pub async fn read(
    server: &Server,
    uri: String,
    cancel: CancellationToken,
) -> Result<String, String> {
    Ok(read_preview(server, uri, cancel).await?.text)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CatalogQuery {
    Prompts,
    Templates,
    Prompt {
        name: String,
        args: Option<std::collections::HashMap<String, String>>,
    },
}

pub async fn catalog_query(
    server: &Server,
    query: CatalogQuery,
    cancel: CancellationToken,
) -> Result<Value, String> {
    if !server.enabled {
        return Err("MCP 服务器已停用。".into());
    }
    let session = Session::open(&server.config, &cancel).await?;
    let result = timed(&server.config, &cancel, "读取提示词或资源模板", async {
        let client = &session.client;
        let caps = &client.peer_info().ok_or("MCP 服务已断开。")?.capabilities;
        let value = match query {
            CatalogQuery::Prompts if caps.prompts.is_some() => serde_json::to_value(
                client
                    .list_all_prompts()
                    .await
                    .map_err(|_| "MCP 提示词发现失败。")?,
            ),
            CatalogQuery::Templates if caps.resources.is_some() => {
                match client.list_all_resource_templates().await {
                    Ok(rows) => serde_json::to_value(rows),
                    Err(rmcp::ServiceError::McpError(e))
                        if e.code == rmcp::model::ErrorCode::METHOD_NOT_FOUND =>
                    {
                        return Ok(Value::Array(vec![]));
                    }
                    Err(_) => return Err("MCP 资源模板发现失败。".into()),
                }
            }
            CatalogQuery::Prompt { name, args } => {
                if caps.prompts.is_none() {
                    return Err("MCP 服务不支持提示词。".into());
                }
                let prompt = client
                    .get_prompt(rmcp::model::GetPromptRequestParams {
                        name,
                        meta: None,
                        arguments: args.map(|args| {
                            args.into_iter()
                                .map(|(k, v)| (k, Value::String(v)))
                                .collect()
                        }),
                    })
                    .await
                    .map_err(|_| "MCP 提示词读取失败，请检查名称与参数。")?;
                serde_json::to_value(prompt)
            }
            _ => return Ok(Value::Array(vec![])),
        };
        value.map_err(|_| "无法读取 MCP 目录。".into())
    })
    .await;
    session.close().await;
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcePreview {
    pub text: String,
    pub mime_type: Option<String>,
    pub is_binary: bool,
}

pub async fn read_preview(
    server: &Server,
    uri: String,
    cancel: CancellationToken,
) -> Result<ResourcePreview, String> {
    let resource = server
        .resources
        .iter()
        .find(|r| r.uri == uri)
        .ok_or("请先发现该资源。")?;
    let session = Session::open(&server.config, &cancel).await?;
    let request = ReadResourceRequest::new(ReadResourceRequestParams { uri, meta: None });
    let contents = async {
        let mut handle = session
            .client
            .send_request_with_option(
                ClientRequest::ReadResourceRequest(request),
                PeerRequestOptions::no_options(),
            )
            .await
            .map_err(|_| "MCP 服务已断开。")?;
        match timed(&server.config, &cancel, "读取资源", async {
            Ok((&mut handle.rx).await)
        })
        .await
        {
            Ok(Ok(Ok(ServerResult::ReadResourceResult(result)))) => Ok(result),
            Ok(_) => Err("MCP 资源读取失败。".into()),
            Err(reason) => {
                session.cancel(handle, &reason).await;
                Err(reason)
            }
        }
    }
    .await;
    session.close().await;
    let contents = contents?.contents;
    let is_binary = !contents.is_empty()
        && contents
            .iter()
            .all(|content| matches!(content, ResourceContents::BlobResourceContents { .. }));
    let mime_type = contents
        .iter()
        .find_map(|content| match content {
            ResourceContents::TextResourceContents { uri, mime_type, .. }
            | ResourceContents::BlobResourceContents { uri, mime_type, .. }
                if uri == &resource.uri =>
            {
                mime_type.clone()
            }
            _ => None,
        })
        .or_else(|| resource.mime_type.clone());
    let text = contents
        .into_iter()
        .map(|content| match content {
            ResourceContents::TextResourceContents { text, .. } => text,
            ResourceContents::BlobResourceContents { mime_type, .. } => {
                let kind = mime_type
                    .as_deref()
                    .or(resource.mime_type.as_deref())
                    .unwrap_or("application/octet-stream");
                format!("二进制资源（{kind}），无法预览。")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ResourcePreview {
        text,
        mime_type,
        is_binary,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Cancelled(String),
    #[error("{0}")]
    Uncertain(String),
}

impl From<String> for CallError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

pub async fn call(
    servers: &[Server],
    call: &ToolCall,
    approved: bool,
    cancel: CancellationToken,
    progress: impl FnMut(String) + Send,
) -> Result<String, String> {
    call_outcome(servers, call, approved, cancel, progress)
        .await
        .map_err(|e| e.to_string())
}

pub async fn call_outcome(
    servers: &[Server],
    call: &ToolCall,
    approved: bool,
    cancel: CancellationToken,
    progress: impl FnMut(String) + Send,
) -> Result<String, CallError> {
    if !approved {
        return Err(CallError::Failed("已拒绝调用，工具未执行。".into()));
    }
    call_checked(servers, call, cancel, |_, _| Ok(()), progress).await
}

pub(crate) async fn call_checked(
    servers: &[Server],
    call: &ToolCall,
    cancel: CancellationToken,
    check: impl FnOnce(&Server, &ExternalTool) -> Result<(), String> + Send,
    mut progress: impl FnMut(String) + Send,
) -> Result<String, CallError> {
    let (server, tool) = find_tool(servers, &call.name)
        .ok_or_else(|| CallError::Failed("MCP 工具未启用或已变更。".into()))?;
    let args = call
        .arguments
        .as_object()
        .ok_or_else(|| CallError::Failed("MCP 参数必须为 JSON 对象。".into()))?;
    let config = &server.config;
    let before_dispatch = |reason: String| {
        if cancel.is_cancelled() {
            CallError::Cancelled(STOPPED.into())
        } else {
            CallError::Failed(reason)
        }
    };
    let mut session = Session::open(config, &cancel)
        .await
        .map_err(before_dispatch)?;
    let outcome = async {
        let current = timed(config, &cancel, "核对工具", visible_tools(&session.client)).await.map_err(before_dispatch)?;
        let mut matches = current.iter().filter(|t| t.name == tool.name);
        if !matches.next().is_some_and(|t| {
            t.description.as_deref().unwrap_or_default() == tool.description
                && tool.parameters.as_object() == Some(t.input_schema.as_ref())
                && tool.policy.as_ref().is_none_or(|p| *p == policy(t))
        }) || matches.next().is_some() {
            return Err(CallError::Failed("MCP 工具已变更，请重新发现。".into()));
        }
        check(server, tool)?;
        if cancel.is_cancelled() {
            return Err(CallError::Cancelled(STOPPED.into()));
        }
        let request = CallToolRequest::new(CallToolRequestParams {
            name: tool.name.clone().into(),
            arguments: Some(args.clone()),
            meta: None,
            task: None,
        });
        let mut handle = session.client.send_request_with_option(
            ClientRequest::CallToolRequest(request),
            PeerRequestOptions::no_options(),
        ).await.map_err(|_| CallError::Failed("MCP 服务已断开，工具未执行。".into()))?;

        let response = timed(config, &cancel, "调用工具", async {
            loop {
                tokio::select! {
                    Ok(()) = session.progress.changed() => {
                        let update = session.progress.borrow_and_update().clone();
                        if let Some(p) = update.filter(|p| p.progress_token == handle.progress_token) {
                            let total = p.total.map(|total| format!("/{total}")).unwrap_or_default();
                            let label = format!("{}{} {}", p.progress, total, p.message.unwrap_or_default());
                            progress(label.trim_end().into());
                        }
                    }
                    result = &mut handle.rx => break Ok(result),
                }
            }
        }).await;
        match response {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(rmcp::ServiceError::McpError(_)))) => Err(CallError::Failed("MCP 请求失败，请核对服务状态和参数。".into())),
            Ok(_) => Err(CallError::Uncertain("MCP 连接中断，工具执行状态未知。".into())),
            Err(e) => {
                session.cancel(handle, &e).await;
                Err(CallError::Uncertain(format!("{e}请核实外部操作是否已完成。")))
            }
        }
    }.await;
    session.close().await;
    let ServerResult::CallToolResult(result) = outcome? else {
        return Err(CallError::Uncertain(
            "MCP 返回了无效的工具结果，请核实外部操作是否已完成。".into(),
        ));
    };
    let mut parts = result
        .content
        .into_iter()
        .map(|c| {
            c.raw
                .as_text()
                .map(|t| t.text.clone())
                .unwrap_or_else(|| serde_json::json!(c.raw).to_string())
        })
        .collect::<Vec<_>>();
    if let Some(data) = result.structured_content {
        parts.push(data.to_string());
    }
    let content = parts.join("\n");
    if result.is_error == Some(true) {
        Err(CallError::Failed(format!("MCP 工具执行失败。{content}")))
    } else {
        Ok(content)
    }
}

#[cfg(test)]
mod tests;
