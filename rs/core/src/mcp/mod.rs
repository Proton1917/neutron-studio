//! Only explicitly discovered servers can advertise tools. Requests share a desktop connection
//! but retain independent cancellation, progress tokens and approval checks.
mod config;
mod credentials;
pub use config::save_edit;
pub use credentials::Edit;
mod http;
pub mod interaction;
mod runtime;
mod sse;
use crate::model::{Tool, ToolCall};
pub use config::{load, save, save_permissions};
use rmcp::{
    ClientHandler, RoleClient, ServiceExt,
    model::{
        CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam,
        ReadResourceRequest, ReadResourceRequestParams, ResourceContents, ServerResult,
    },
    service::{NotificationContext, Peer, PeerRequestOptions, RequestContext, RequestHandle},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
pub use runtime::{Change, attach, disconnect, observe, shutdown, unobserve};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, process::Stdio, time::Duration};
use tokio::{process::Command, sync::broadcast, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Endpoint {
    Stdio {
        command: String,
        args: Vec<String>,
        #[serde(
            default,
            rename = "registryUrl",
            skip_serializing_if = "Option::is_none"
        )]
        registry_url: Option<String>,
    },
    Http {
        url: String,
    },
    Sse {
        url: String,
    },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub name: String,
    pub endpoint: Endpoint,
    pub timeout_secs: u32,
    #[serde(default)]
    pub long_running: bool,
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
    let mut policy = serde_json::json!({
        "annotations": tool.annotations,
        "execution": tool.execution,
        "outputSchema": tool.output_schema,
        "visibility": tool.meta.as_ref().and_then(|m| m.get("ui")).and_then(|ui| ui.get("visibility"))
    });
    if let Some(uri) = tool
        .meta
        .as_ref()
        .and_then(|m| m.get("ui"))
        .and_then(|ui| ui.get("resourceUri"))
        .and_then(Value::as_str)
        .filter(|uri| uri.starts_with("ui://") && uri.len() <= 8192)
    {
        policy["resourceUri"] = Value::String(uri.into());
    }
    policy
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

fn registry_env(command: &str) -> Result<&'static [&'static str], String> {
    match std::path::Path::new(command)
        .file_name()
        .and_then(|s| s.to_str())
    {
        Some("npx" | "npm" | "bun" | "bunx") => Ok(&["NPM_CONFIG_REGISTRY"]),
        Some("uv" | "uvx") => Ok(&["UV_DEFAULT_INDEX", "PIP_INDEX_URL"]),
        _ => Err("该命令不支持自定义包源。".into()),
    }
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
            Endpoint::Stdio {
                registry_url: Some(url),
                ..
            }
            | Endpoint::Http { url }
            | Endpoint::Sse { url } => {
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
                if let Endpoint::Stdio { command, .. } = &self.endpoint {
                    registry_env(command)?;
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

struct Handler {
    progress: broadcast::Sender<ProgressNotificationParam>,
    notify: Option<runtime::Notify>,
    server: Option<Server>,
}

impl Handler {
    async fn respond<R: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
        ctx: RequestContext<RoleClient>,
    ) -> Result<R, rmcp::ErrorData> {
        let server = self
            .server
            .as_ref()
            .ok_or_else(|| rmcp::ErrorData::invalid_request("该会话不支持交互。", None))?;
        let request =
            serde_json::json!({"jsonrpc":"2.0","method":method,"params":params,"id":ctx.id});
        let mut reply = interaction::answer(server, &request, ctx.ct).await;
        if let Some(error) = reply.get_mut("error") {
            return Err(serde_json::from_value(error.take())
                .unwrap_or_else(|_| rmcp::ErrorData::internal_error("MCP 交互失败。", None)));
        }
        serde_json::from_value(reply["result"].take())
            .map_err(|_| rmcp::ErrorData::invalid_request("MCP 交互响应格式错误。", None))
    }

    fn emit(&self, change: Change) {
        if let Some(notify) = &self.notify {
            notify(change);
        }
    }
}

impl ClientHandler for Handler {
    fn get_info(&self) -> rmcp::model::ClientInfo {
        let mut info = rmcp::model::ClientInfo::default();
        if self.server.is_some() {
            info.capabilities.roots = Some(Default::default());
            info.capabilities.sampling = Some(Default::default());
            info.capabilities.elicitation = Some(rmcp::model::ElicitationCapability {
                form: Some(Default::default()),
                url: None,
            });
            info.capabilities.extensions = Some(
                [(
                    "io.modelcontextprotocol/ui".into(),
                    serde_json::Map::from_iter([(
                        "mimeTypes".into(),
                        serde_json::json!(["text/html;profile=mcp-app"]),
                    )]),
                )]
                .into(),
            );
        }
        info
    }

    async fn create_message(
        &self,
        params: rmcp::model::CreateMessageRequestParams,
        ctx: RequestContext<RoleClient>,
    ) -> Result<rmcp::model::CreateMessageResult, rmcp::ErrorData> {
        self.respond("sampling/createMessage", params, ctx).await
    }

    async fn list_roots(
        &self,
        ctx: RequestContext<RoleClient>,
    ) -> Result<rmcp::model::ListRootsResult, rmcp::ErrorData> {
        self.respond("roots/list", serde_json::json!({}), ctx).await
    }

    async fn create_elicitation(
        &self,
        params: rmcp::model::CreateElicitationRequestParams,
        ctx: RequestContext<RoleClient>,
    ) -> Result<rmcp::model::CreateElicitationResult, rmcp::ErrorData> {
        self.respond("elicitation/create", params, ctx).await
    }

    async fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        let _ = self.progress.send(params);
    }
    async fn on_resource_updated(
        &self,
        params: rmcp::model::ResourceUpdatedNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        self.emit(Change::Updated { uri: params.uri });
    }
    async fn on_resource_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.emit(Change::Resources);
    }
    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.emit(Change::Tools);
    }
    async fn on_prompt_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.emit(Change::Prompts);
    }
}

type Client = Peer<RoleClient>;
#[derive(Clone)]
struct Session {
    client: Client,
    http: Option<http::Http>,
    interrupt: CancellationToken,
    _lifetime: std::sync::Arc<tokio_util::sync::DropGuard>,
    closed: CancellationToken,
    progress: broadcast::Sender<ProgressNotificationParam>,
    shared: bool,
    observers: std::sync::Arc<tokio::sync::Mutex<std::collections::HashMap<String, String>>>,
}

pub const STDIO_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const STOPPED: &str = "MCP 请求已取消。";
const MAX_DURATION: Duration = Duration::from_secs(600);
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
        Self::open_with(config, cancel, None).await
    }

    async fn open_with(
        config: &Config,
        cancel: &CancellationToken,
        registration: Option<(&Server, runtime::Notify)>,
    ) -> Result<Self, String> {
        config.validate()?;
        let mut opening = config.clone();
        opening.timeout_secs = opening.timeout_secs.max(180);
        timed(&opening, cancel, "连接", async {
            let values = match &config.fields {
                Some(fields) => credentials::read(fields, &config.endpoint).await?,
                None => Default::default(),
            };
            Self::connect_with(config, values, registration).await
        })
        .await
    }

    #[cfg(test)]
    async fn connect(config: &Config, values: credentials::Values) -> Result<Self, String> {
        Self::connect_with(config, values, None).await
    }

    async fn connect_with(
        config: &Config,
        values: credentials::Values,
        registration: Option<(&Server, runtime::Notify)>,
    ) -> Result<Self, String> {
        let (progress, _) = broadcast::channel(256);
        let (server, notify) = registration.map(|(s, n)| (s.clone(), n)).unzip();
        let handler = Handler {
            progress: progress.clone(),
            notify: notify.clone(),
            server,
        };
        let mut http = None;
        let mut child = None;
        let interrupt = CancellationToken::new();
        let guard = interrupt.clone().drop_guard();
        let client = match &config.endpoint {
            Endpoint::Stdio {
                command,
                args,
                registry_url,
            } => {
                // A desktop app may inherit credentials unrelated to this server.
                let mut cmd = Command::new(command);
                cmd.env_clear().env("PATH", STDIO_PATH);
                for key in ["HOME", "USER", "LANG", "TMPDIR"] {
                    if let Some(value) = std::env::var_os(key) {
                        cmd.env(key, value);
                    }
                }
                cmd.envs(&values);
                if let Some(registry) = registry_url {
                    for key in registry_env(command)? {
                        cmd.env(key, registry);
                    }
                }
                let mut process = cmd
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
                handler
                    .serve(io)
                    .await
                    .map_err(|_| "MCP 标准输入输出初始化失败。")?
            }
            Endpoint::Http { url } | Endpoint::Sse { url } => {
                let limit = if config.long_running {
                    MAX_DURATION
                } else {
                    config.limit()
                };
                let channel = http::Http::new(interrupt, limit, credentials::headers(&values)?);
                let stream = if matches!(&config.endpoint, Endpoint::Sse { .. }) {
                    let client = channel
                        .build(url, Default::default())
                        .map_err(|_| "无法初始化 SSE 客户端。")?;
                    sse::Sse::connect(client, url, limit).await?
                } else {
                    None
                };
                if let Some(stream) = stream {
                    handler
                        .serve(stream)
                        .await
                        .map_err(|_| "MCP SSE 初始化失败。")?
                } else {
                    http = Some(channel.clone());
                    let transport = StreamableHttpClientTransport::with_client(
                        channel,
                        StreamableHttpClientTransportConfig::with_uri(url.clone()),
                    );
                    handler
                        .serve(transport)
                        .await
                        .map_err(|_| "MCP HTTP 初始化失败。")?
                }
            }
        };
        let interrupt = guard.disarm();
        let closed = CancellationToken::new();
        let lease = Self {
            client: client.peer().clone(),
            http,
            interrupt: interrupt.clone(),
            _lifetime: std::sync::Arc::new(interrupt.clone().drop_guard()),
            closed: closed.clone(),
            progress,
            shared: notify.is_some(),
            observers: Default::default(),
        };
        let stop = client.cancellation_token();
        tokio::spawn(async move {
            let finished = closed.drop_guard();
            let mut running = std::pin::pin!(client.waiting());
            tokio::select! {
                _ = interrupt.cancelled() => {
                    stop.cancel();
                    let _ = timeout(CLEANUP, running).await;
                }
                _ = &mut running => {
                    if !interrupt.is_cancelled() && let Some(notify) = notify { notify(Change::Closed); }
                }
            }
            if let Some(mut child) = child
                && timeout(CLEANUP, child.wait()).await.is_err()
            {
                let _ = child.kill().await;
            }
            drop(finished);
        });
        Ok(lease)
    }

    async fn cancel(&self, handle: RequestHandle<RoleClient>, reason: &str) {
        if let Some(http) = &self.http {
            http.cancel(&handle.id);
        }
        let _ = timeout(CLEANUP, handle.cancel(Some(reason.to_owned()))).await;
    }

    async fn request(
        &self,
        config: &Config,
        cancel: &CancellationToken,
        operation: &str,
        request: ClientRequest,
        mut progress: impl FnMut(String) + Send,
    ) -> Result<ServerResult, CallError> {
        if cancel.is_cancelled() {
            return Err(CallError::Cancelled(STOPPED.into()));
        }
        let is_call = matches!(request, ClientRequest::CallToolRequest(_));
        let mut updates = self.progress.subscribe();
        let mut handle = self
            .client
            .send_request_with_option(request, PeerRequestOptions::no_options())
            .await
            .map_err(|_| CallError::Failed("MCP 服务已断开，未能发送请求。".into()))?;

        let now = tokio::time::Instant::now();
        let hard = now
            + if config.long_running {
                MAX_DURATION
            } else {
                config.limit()
            };
        let mut deadline = hard.min(now + config.limit());
        let response = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Err(STOPPED.to_owned()),
                _ = tokio::time::sleep_until(deadline) => {
                    let limit = if config.long_running && deadline == hard { MAX_DURATION } else { config.limit() };
                    break Err(format!("MCP {operation}超时（{} 秒）。",limit.as_secs()));
                }
                result = &mut handle.rx => break Ok(result),
                Ok(p) = updates.recv() => {
                    if p.progress_token != handle.progress_token { continue; }
                    if config.long_running {
                        deadline = hard.min(tokio::time::Instant::now() + config.limit());
                    }
                    let total = p.total.map(|total| format!("/{total}")).unwrap_or_default();
                    let label = format!("{}{} {}", p.progress, total, p.message.unwrap_or_default());
                    progress(label.trim_end().into());
                }
            }
        };
        match response {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(rmcp::ServiceError::McpError(_)))) => Err(CallError::Failed(
                "MCP 请求失败，请核对服务状态和参数。".into(),
            )),
            Ok(_) if !is_call => Err(CallError::Failed(format!("MCP {operation}失败。"))),
            Ok(_) => Err(CallError::Uncertain(
                "MCP 连接中断，工具执行状态未知。".into(),
            )),
            Err(e) => {
                self.cancel(handle, &e).await;
                if !is_call {
                    return Err(CallError::Failed(e));
                }
                Err(CallError::Uncertain(format!(
                    "{e}请核实外部操作是否已完成。"
                )))
            }
        }
    }

    async fn finish(self) {
        if !self.shared {
            self.close().await;
        }
    }

    async fn close(self) {
        self.interrupt.cancel();
        self.closed.cancelled().await;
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
    discover_session(config, cancel, session).await
}

pub async fn rediscover(server: &Server, cancel: CancellationToken) -> Result<Server, String> {
    if !server.enabled {
        return Err("MCP 服务器已停用。".into());
    }
    let session = runtime::acquire(server, &cancel).await?;
    let mut discovered = discover_session(server.config.clone(), cancel, session).await?;
    discovered.id.clone_from(&server.id);
    Ok(discovered)
}

async fn discover_session(
    config: Config,
    cancel: CancellationToken,
    session: Session,
) -> Result<Server, String> {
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
    session.finish().await;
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
    let session = runtime::acquire(server, &cancel).await?;
    let result = async {
        let client = &session.client;
        let caps = &client.peer_info().ok_or("MCP 服务已断开。")?.capabilities;
        let value = match query {
            CatalogQuery::Prompts if caps.prompts.is_some() => {
                let rows = timed(&server.config, &cancel, "读取提示词目录", async {
                    client
                        .list_all_prompts()
                        .await
                        .map_err(|_| "MCP 提示词发现失败。".into())
                })
                .await?;
                serde_json::to_value(rows)
            }
            CatalogQuery::Templates if caps.resources.is_some() => {
                let rows = timed(&server.config, &cancel, "读取资源模板", async {
                    match client.list_all_resource_templates().await {
                        Ok(rows) => Ok(rows),
                        Err(rmcp::ServiceError::McpError(e))
                            if e.code == rmcp::model::ErrorCode::METHOD_NOT_FOUND =>
                        {
                            Ok(Vec::new())
                        }
                        Err(_) => Err("MCP 资源模板发现失败。".into()),
                    }
                })
                .await?;
                serde_json::to_value(rows)
            }
            CatalogQuery::Prompt { name, args } => {
                if caps.prompts.is_none() {
                    return Err("MCP 服务不支持提示词。".into());
                }
                let params = rmcp::model::GetPromptRequestParams {
                    name,
                    meta: None,
                    arguments: args.map(|args| {
                        args.into_iter()
                            .map(|(k, v)| (k, Value::String(v)))
                            .collect()
                    }),
                };
                let request =
                    ClientRequest::GetPromptRequest(rmcp::model::GetPromptRequest::new(params));
                match session
                    .request(&server.config, &cancel, "读取提示词", request, |_| {})
                    .await
                    .map_err(|e| e.to_string())?
                {
                    ServerResult::GetPromptResult(prompt) => serde_json::to_value(prompt),
                    _ => return Err("MCP 提示词返回格式不匹配。".into()),
                }
            }
            _ => return Ok(Value::Array(vec![])),
        };
        value.map_err(|_| "无法读取 MCP 目录。".into())
    }
    .await;
    session.finish().await;
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcePreview {
    pub text: String,
    pub mime_type: Option<String>,
    pub is_binary: bool,
}

pub async fn read_app(
    server: &Server,
    alias: &str,
    uri: String,
    cancel: CancellationToken,
) -> Result<String, String> {
    let permitted = server.enabled
        && server.tools.iter().any(|tool| {
            tool.enabled
                && tool.alias == alias
                && tool.policy.as_ref().and_then(|p| p["resourceUri"].as_str())
                    == Some(uri.as_str())
        });
    if !permitted || !uri.starts_with("ui://") {
        return Err("该工具未声明此界面资源。".into());
    }
    let mut items = read_contents(server, uri.clone(), cancel).await?;
    if items.len() == 1
        && let Some(ResourceContents::TextResourceContents {
            uri: source,
            mime_type: Some(mime),
            text,
            ..
        }) = items.pop()
        && source == uri
        && mime.split_once(';').is_some_and(|(kind, profile)| {
            kind.trim().eq_ignore_ascii_case("text/html") && profile.trim() == "profile=mcp-app"
        })
        && text.len() <= 2 * 1024 * 1024
    {
        return Ok(text);
    }
    Err("MCP 应用须返回同一地址、不超过 2 MiB 的 text/html;profile=mcp-app 文档。".into())
}

async fn read_contents(
    server: &Server,
    uri: String,
    cancel: CancellationToken,
) -> Result<Vec<ResourceContents>, String> {
    let session = runtime::acquire(server, &cancel).await?;
    let request = ReadResourceRequest::new(ReadResourceRequestParams { uri, meta: None });
    let result = session
        .request(
            &server.config,
            &cancel,
            "读取资源",
            ClientRequest::ReadResourceRequest(request),
            |_| {},
        )
        .await;
    session.finish().await;
    match result.map_err(|e| e.to_string())? {
        ServerResult::ReadResourceResult(r) => Ok(r.contents),
        _ => Err("MCP 资源返回格式不匹配。".into()),
    }
}

pub async fn read_preview(
    server: &Server,
    uri: String,
    cancel: CancellationToken,
) -> Result<ResourcePreview, String> {
    if !server.enabled {
        return Err("MCP 服务器已停用。".into());
    }
    let resource = server
        .resources
        .iter()
        .find(|r| r.uri == uri)
        .ok_or("请先发现该资源。")?;
    let contents = read_contents(server, uri, cancel).await?;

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
    progress: impl FnMut(String) + Send,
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
    let session = runtime::acquire(server, &cancel)
        .await
        .map_err(before_dispatch)?;
    let outcome = async {
        let current = timed(config, &cancel, "核对工具", visible_tools(&session.client))
            .await
            .map_err(before_dispatch)?;
        let mut matches = current.iter().filter(|t| t.name == tool.name);
        if !matches.next().is_some_and(|t| {
            t.description.as_deref().unwrap_or_default() == tool.description
                && tool.parameters.as_object() == Some(t.input_schema.as_ref())
                && tool.policy.as_ref().is_none_or(|p| *p == policy(t))
        }) || matches.next().is_some()
        {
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
        session
            .request(
                config,
                &cancel,
                "调用工具",
                ClientRequest::CallToolRequest(request),
                progress,
            )
            .await
    }
    .await;
    session.finish().await;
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
