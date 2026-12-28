//! Signed-in model identity and provider credentials stay on the native side.
mod download;

use base64::{Engine, engine::general_purpose::STANDARD};
use download::DownloadEvent;
use neutron_core::{
    chat,
    model::{ModelConfig, Protocol},
    settings,
    store::Store,
    transport::{self, TransportError},
};
use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, State, ipc::Channel};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct PaintingRequests(Mutex<HashMap<String, Running>>);

struct Running {
    token: CancellationToken,
    pending: Option<(String, oneshot::Sender<bool>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInput {
    model_id: String,
    prompt: String,
    mode: Option<String>,
    #[serde(default)]
    param_values: Map<String, Value>,
    #[serde(default)]
    input_images: Vec<String>,
    mask: Option<String>,
    request_timeout_ms: Option<u64>,
}

impl ImageInput {
    fn timeout(&self) -> Duration {
        Duration::from_millis(
            self.request_timeout_ms
                .unwrap_or(1_800_000)
                .clamp(10_000, 1_800_000),
        )
    }
}

struct Image {
    bytes: Vec<u8>,
    ext: &'static str,
}

impl Image {
    const LIMIT: usize = 16 * 1024 * 1024;

    fn decode(encoded: &str) -> Result<Self, String> {
        let data = if encoded.starts_with("data:image/") {
            encoded
                .split_once(";base64,")
                .ok_or("需要 Base64 编码的图片")?
                .1
        } else {
            encoded
        };
        if data.len() > Self::LIMIT.div_ceil(3) * 4 {
            return Err("单张图片超过 16 MiB".into());
        }
        let bytes = STANDARD.decode(data).map_err(|_| "图片编码无效")?;
        Self::from_bytes(bytes)
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        let ext = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "jpeg"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "webp"
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            "gif"
        } else {
            return Err("未收到有效的 PNG、JPEG、WebP 或 GIF 图片。".into());
        };
        if bytes.len() > Self::LIMIT {
            return Err("单张图片超过 16 MiB".into());
        }
        Ok(Self { bytes, ext })
    }
}

fn endpoint(model: &ModelConfig, edit: bool) -> Result<Url, String> {
    let base = model.endpoint.trim_end_matches('/');
    let root = [
        "/images/generations",
        "/images/edits",
        "/images",
        "/responses",
        "/chat/completions",
    ]
    .iter()
    .find_map(|s| base.strip_suffix(s))
    .unwrap_or(base);
    let path = match model.protocol {
        Protocol::OpenRouter => "images",
        Protocol::Chat | Protocol::Responses if edit => "images/edits",
        Protocol::Chat | Protocol::Responses => "images/generations",
        _ => return Err("该协议暂不支持绘图，请选择 OpenAI 兼容或 OpenRouter 图像模型。".into()),
    };
    Url::parse(&format!("{root}/{path}")).map_err(|_| "绘图接口地址无效".into())
}

fn payload(model: &ModelConfig, input: &ImageInput) -> Result<Value, String> {
    if input.prompt.trim().is_empty() {
        return Err("请填写绘图提示词。".into());
    }
    match input.mode.as_deref() {
        Some("edit") if input.input_images.is_empty() => {
            return Err("请先添加需要编辑的图片。".into());
        }
        None | Some("generate" | "edit") => {}
        _ => return Err("此绘图接口只支持生成和编辑图片。".into()),
    }
    if input.mask.is_some()
        && (input.input_images.is_empty() || model.protocol == Protocol::OpenRouter)
    {
        return Err("蒙版仅支持 OpenAI 兼容的图片编辑接口。".into());
    }
    let router = model.protocol == Protocol::OpenRouter;
    let mut body = json!({"model": model.model, "prompt":input.prompt, "n":1});
    if router {
        let mut references = Vec::new();
        for image in &input.input_images {
            if !image.starts_with("data:image/") {
                return Err("参考图必须是本地图片。".into());
            }
            Image::decode(image)?;
            references.push(json!({"type":"image_url","image_url":{"url":image}}));
        }
        if !references.is_empty() {
            body["input_references"] = Value::Array(references);
        }
        chat::apply_provider(&mut body, model)?;
    } else if input.input_images.is_empty()
        && !model.model.starts_with("gpt-image-")
        && !model.model.starts_with("chatgpt-image-")
    {
        body["response_format"] = json!("b64_json");
    }
    for (key, value) in &input.param_values {
        if value.is_null() || matches!(value.as_str(), Some("" | "auto")) {
            continue;
        }
        if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            return Err("绘图参数格式无效。".into());
        }
        match key.as_str() {
            "numImages" if value.as_u64().is_some_and(|n| n > 0) => body["n"] = value.clone(),
            "size" | "quality" | "background" | "seed" => body[key] = value.clone(),
            "aspectRatio" if router => {
                let ratio = value.as_str().ok_or("图片比例无效")?;
                let ratio = ratio
                    .strip_prefix("ASPECT_")
                    .unwrap_or(ratio)
                    .replacen('_', ":", 1);
                body["aspect_ratio"] = json!(ratio);
            }
            "resolution" if router => body["resolution"] = value.clone(),
            "complexity" | "style" | "moderation" if !router => body[key] = value.clone(),
            "outputFormat" => body["output_format"] = value.clone(),
            "outputCompression" => {
                if matches!(
                    input
                        .param_values
                        .get("outputFormat")
                        .and_then(Value::as_str),
                    Some("jpeg" | "webp")
                ) {
                    body["output_compression"] = value.clone();
                }
            }
            "frameCount" | "frameDurationMs"
                if !router
                    && input
                        .param_values
                        .get("outputFormat")
                        .and_then(Value::as_str)
                        == Some("gif") =>
            {
                body[if key == "frameCount" {
                    "frame_count"
                } else {
                    "frame_duration_ms"
                }] = value.clone();
            }
            _ => {
                return Err(format!(
                    "当前绘图接口不支持参数 {key}，请调整参数或更换模型。"
                ));
            }
        }
    }
    Ok(body)
}

fn edit_request(
    request: RequestBuilder,
    body: Value,
    input: &ImageInput,
) -> Result<RequestBuilder, String> {
    let boundary = uuid::Uuid::new_v4().to_string();
    let mut bytes = Vec::new();
    for (key, value) in body.as_object().ok_or("图片编辑参数无效")? {
        let text = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        bytes.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{text}\r\n"
            )
            .bytes(),
        );
    }
    let field = if input.input_images.len() == 1 {
        "image"
    } else {
        "image[]"
    };
    let images = input.input_images.iter().map(|data| (field, data));
    for (name, data) in images.chain(input.mask.iter().map(|data| ("mask", data))) {
        let Image { bytes: file, ext } = Image::decode(data)?;
        bytes.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"image.{ext}\"\r\nContent-Type: image/{ext}\r\n\r\n").bytes());
        bytes.extend(file);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend(format!("--{boundary}--\r\n").bytes());
    Ok(request
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(bytes))
}

async fn generate(
    client: &Client,
    auth: &settings::ProviderAuth,
    model: &ModelConfig,
    input: &ImageInput,
) -> Result<Value, String> {
    let edit = !input.input_images.is_empty();
    let url = endpoint(model, edit)?;
    let body = payload(model, input)?;
    let mut request = client.post(url).header("Accept", "application/json");
    if !auth.key.is_empty() {
        request = request.bearer_auth(&auth.key);
    }
    let router = model.protocol == Protocol::OpenRouter;
    if router {
        for (name, value) in chat::openrouter_headers() {
            request = request.header(name, value);
        }
    }
    let request = if edit && !router {
        edit_request(request, body, input)?
    } else {
        request.json(&body)
    };
    let network = |error| TransportError::network(error).to_string();
    let mut response = request
        .headers(auth.headers.clone())
        .send()
        .await
        .map_err(network)?;
    if !response.status().is_success() {
        return Err(TransportError::Http(response.status().as_u16()).to_string());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if bytes.len() + chunk.len() > 128 * 1024 * 1024 {
            return Err("绘图响应超过 128 MiB，请减少生成张数。".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "绘图接口未返回 JSON 数据。".into())
}

fn store_images(db: &Store, images: Vec<Image>) -> Result<Vec<Value>, String> {
    images
        .into_iter()
        .map(|Image { bytes, ext }| {
            let name = format!("绘图-{}.{ext}", uuid::Uuid::new_v4());
            db.add_file_item(&name, &format!("image/{ext}"), &bytes)
        })
        .collect()
}

struct Job<'a> {
    active: &'a PaintingRequests,
    id: &'a str,
    token: CancellationToken,
    started: Instant,
    events: Option<Channel<DownloadEvent>>,
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.active.0.lock().unwrap().remove(self.id);
    }
}

impl PaintingRequests {
    fn start<'a>(&'a self, id: &'a str) -> Result<Job<'a>, String> {
        let mut active = self.0.lock().unwrap();
        if id.is_empty() || active.contains_key(id) {
            return Err("绘图请求编号为空或重复。".into());
        }
        let token = CancellationToken::new();
        active.insert(
            id.to_owned(),
            Running {
                token: token.clone(),
                pending: None,
            },
        );
        Ok(Job {
            active: self,
            id,
            token,
            started: Instant::now(),
            events: None,
        })
    }

    fn abort(&self, id: &str) {
        if let Some(running) = self.0.lock().unwrap().get(id) {
            running.token.cancel();
        }
    }

    fn decide(&self, id: &str, ticket: &str, allow: bool) -> Result<(), String> {
        let mut active = self.0.lock().unwrap();
        let job = active.get_mut(id).ok_or("绘图任务已结束。")?;
        let (_, sender) = job
            .pending
            .take_if(|(expected, _)| expected == ticket)
            .ok_or("该下载请求已失效。")?;
        sender.send(allow).map_err(|_| "绘图任务已结束。".into())
    }
}

#[tauri::command]
pub fn painting_download_decision(
    active: State<'_, PaintingRequests>,
    request_id: String,
    ticket: String,
    allow: bool,
) -> Result<(), String> {
    active.decide(&request_id, &ticket, allow)
}

#[tauri::command]
pub fn painting_abort(active: State<'_, PaintingRequests>, request_id: String) {
    active.abort(&request_id)
}

#[tauri::command]
pub async fn painting_generate(
    app: AppHandle,
    db: State<'_, Arc<Store>>,
    active: State<'_, PaintingRequests>,
    request_id: String,
    input: ImageInput,
    events: Channel<DownloadEvent>,
) -> Result<Vec<Value>, String> {
    let mut job = active.start(&request_id)?;
    job.events = Some(events);
    let _activity = neutron_core::power::Activity::begin();
    let db = db.inner().clone();
    let dir = crate::data_dir(&app)?;
    let state = db.clone();
    let model_id = input.model_id.clone();
    let limit = input.timeout().min(Duration::from_secs(30));
    let read = crate::settings::read_provider(limit, move || {
        let settings = settings::load(&dir)?;
        let model = settings
            .models
            .into_iter()
            .find(|m| m.id == model_id)
            .ok_or("绘图模型已被删除，请重新选择。")?;
        let rules = state.record("preferences", "app.proxy.bypass_rules")?;
        let (client, _) = transport::client_for(
            settings.proxy.as_deref(),
            rules.as_ref().and_then(Value::as_str).unwrap_or_default(),
            &model.endpoint,
        )
        .map_err(|e| e.to_string())?;
        let auth = settings::provider_auth(&dir, &model, None)?;
        Ok::<_, String>((client, auth, model))
    });
    let (client, auth, model) = tokio::select! {
        biased;
        _ = job.token.cancelled() => return Err("绘图已取消。".into()),
        result = read => result?,
    };
    execute(&job, db, client, &auth, &model, &input).await
}

async fn execute(
    job: &Job<'_>,
    db: Arc<Store>,
    client: Client,
    auth: &settings::ProviderAuth,
    model: &ModelConfig,
    input: &ImageInput,
) -> Result<Vec<Value>, String> {
    let timeout = input
        .timeout()
        .checked_sub(job.started.elapsed())
        .ok_or("绘图准备超时，尚未发送请求。")?;
    let request = async {
        let response = generate(&client, auth, model, input).await?;
        download::outputs(job, &client, &auth.key, model, &response).await
    };
    let images = tokio::select! {
        biased;
        _ = job.token.cancelled() => return Err("绘图已取消。".into()),
        result = tokio::time::timeout(timeout, request) => {
            result.map_err(|_| "绘图超时，请检查供应商的任务状态。")??
        }
    };
    tokio::task::spawn_blocking(move || store_images(&db, images))
        .await
        .map_err(|_| "保存绘图中断")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
    };

    const PNG: &[u8] = include_bytes!("../../../build/icons/128x128.png");

    async fn receive(server: &TcpListener) -> (TcpStream, String, Vec<u8>) {
        let mut socket = BufReader::new(server.accept().await.unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(socket.read_line(&mut head).await.unwrap() > 0);
        }
        let headers = head.to_ascii_lowercase();
        for value in headers
            .lines()
            .filter_map(|s| s.strip_prefix("authorization:"))
        {
            assert_eq!(value.trim(), "bearer");
        }
        let size = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; size];
        socket.read_exact(&mut body).await.unwrap();
        (socket.into_inner(), head, body)
    }

    fn subscribe(job: &mut Job<'_>) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        job.events = Some(Channel::new(move |body| {
            tx.send(body.deserialize::<Value>().unwrap()).unwrap();
            Ok(())
        }));
        rx
    }

    async fn asset(server: &TcpListener, path: &str, authenticated: bool) -> TcpStream {
        let mut socket = BufReader::new(server.accept().await.unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(socket.read_line(&mut head).await.unwrap() > 0);
        }
        assert!(head.starts_with(&format!("GET {path} HTTP/1.1\r\n")));
        let head = head.to_ascii_lowercase();
        assert!(
            !head.contains("x-art-studio:")
                && !head.contains("cookie:")
                && !head.contains("referer:")
        );
        assert_eq!(head.contains("authorization:"), authenticated);
        socket.into_inner()
    }

    #[tokio::test]
    async fn url_confirmation_precedes_get_and_only_generation_carries_custom_headers() {
        let active = PaintingRequests::default();
        let mut job = active.start("signed-art").unwrap();
        let mut events = subscribe(&mut job);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let model = ModelConfig {
            model: "test".into(),
            endpoint: format!("{base}/v1"),
            ..Default::default()
        };
        let input: ImageInput =
            serde_json::from_value(json!({"modelId":"demo","prompt":"海边"})).unwrap();
        let db = Arc::new(Store::open(Path::new(":memory:")).unwrap());
        let mut auth = settings::ProviderAuth::default();
        auth.headers
            .insert("x-art-studio", "fixture".parse().unwrap());
        let server = async {
            let (mut socket, headers, _) = receive(&listener).await;
            assert!(headers.to_lowercase().contains("x-art-studio: fixture"));
            let payload=json!({"data":[{"url":format!("HTTP://{}/item?signature=private-query",listener.local_addr().unwrap())}]}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}",payload.len()).as_bytes()).await.unwrap();
            let event = events.recv().await.unwrap();
            assert_eq!(event["kind"], "confirm");
            assert_eq!(event["origin"], base);
            assert_eq!(event["authenticated"], false);
            assert!(!event.to_string().contains("private-query"));
            let ticket = event["ticket"].as_str().unwrap();
            assert!(active.decide("other", ticket, true).is_err());
            assert!(active.decide("signed-art", "stale", true).is_err());
            assert!(
                tokio::time::timeout(Duration::from_millis(75), listener.accept())
                    .await
                    .is_err()
            );
            active.decide("signed-art", ticket, true).unwrap();
            assert!(active.decide("signed-art", ticket, true).is_err());
            let mut first = asset(&listener, "/item?signature=private-query", false).await;
            first.write_all(b"HTTP/1.1 302 Found\r\nLocation: /final.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            let mut last = asset(&listener, "/final.png", false).await;
            last.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",
                    PNG.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            last.write_all(PNG).await.unwrap();
        };
        let draw = execute(
            &job,
            db.clone(),
            transport::client(Some("")).unwrap(),
            &auth,
            &model,
            &input,
        );
        let (_, result) =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(server, draw) })
                .await
                .unwrap();
        let files = result.unwrap();
        assert_eq!(files.len(), 1);
        let file = db.read_file_item(files[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(file.data, STANDARD.encode(PNG));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn deny_other_origin_keeps_inline_image_without_contacting_it() {
        let active = PaintingRequests::default();
        let mut job = active.start("mixed").unwrap();
        let mut events = subscribe(&mut job);
        let model = ModelConfig {
            endpoint: "https://api.example.invalid/v1".into(),
            ..Default::default()
        };
        let client = transport::client(Some("")).unwrap();
        let batch = json!({"data":[{"url":"https://images.example.invalid/download?sig=public-fixture"},
            {"url":"https://images.example.invalid/second"},{"b64_json":STANDARD.encode(PNG)}]});
        let decide = async {
            let event = events.recv().await.unwrap();
            assert_eq!(event["provider"], false);
            assert_eq!(event["origin"], "https://images.example.invalid");
            active
                .decide("mixed", event["ticket"].as_str().unwrap(), false)
                .unwrap();
            let partial = events.recv().await.unwrap();
            assert_eq!(partial["kind"], "partial");
            assert_eq!(partial["skipped"], 2);
        };
        let fetch = download::outputs(&job, &client, "", &model, &batch);
        let (_, result) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(decide, fetch)
        })
        .await
        .unwrap();
        let images = result.unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].bytes, PNG);
    }

    #[tokio::test]
    async fn authenticated_retry_needs_a_fresh_decision_and_cannot_redirect_to_another_port() {
        let active = PaintingRequests::default();
        let mut job = active.start("retry").unwrap();
        let mut events = subscribe(&mut job);
        let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = ModelConfig {
            endpoint: format!("http://{}/v1", origin.local_addr().unwrap()),
            ..Default::default()
        };
        let client = transport::client(Some("")).unwrap();
        let batch = json!({"data":[{"url":format!("{}/image",model.endpoint)}]});
        let accept = async {
            let first = events.recv().await.unwrap();
            active
                .decide("retry", first["ticket"].as_str().unwrap(), true)
                .unwrap();
            let mut socket = asset(&origin, "/v1/image", false).await;
            socket
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let second = events.recv().await.unwrap();
            assert_eq!(second["authenticated"], true);
            assert_ne!(first["ticket"], second["ticket"]);
            active
                .decide("retry", second["ticket"].as_str().unwrap(), true)
                .unwrap();
            let mut socket = asset(&origin, "/v1/image", true).await;
            socket.write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://{}/image\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",other.local_addr().unwrap()).as_bytes()).await.unwrap();
        };
        let fetch = download::outputs(&job, &client, "synthetic-only", &model, &batch);
        let (_, result) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(accept, fetch)
        })
        .await
        .unwrap();
        assert!(result.is_err_and(|e| e.contains("内部网络")));
        assert!(
            tokio::time::timeout(Duration::from_millis(75), other.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn cancelling_while_waiting_for_approval_does_not_download_or_commit() {
        let active = PaintingRequests::default();
        let mut job = active.start("pause").unwrap();
        let mut events = subscribe(&mut job);
        let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = ModelConfig {
            endpoint: format!("http://{}/v1", origin.local_addr().unwrap()),
            ..Default::default()
        };
        let input = serde_json::from_value(json!({"modelId":"demo","prompt":"海边"})).unwrap();
        let store = Arc::new(Store::open(Path::new(":memory:")).unwrap());
        let serve = async {
            let (mut socket, _, _) = receive(&origin).await;
            let answer = json!({"data":[{"url":format!("{}/photo",model.endpoint)}]}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await.unwrap();
            let event = events.recv().await.unwrap();
            active.abort("pause");
            event
        };
        let auth = settings::ProviderAuth::default();
        let draw = execute(
            &job,
            store.clone(),
            transport::client(Some("")).unwrap(),
            &auth,
            &model,
            &input,
        );
        let (event, result) =
            tokio::time::timeout(Duration::from_secs(4), async { tokio::join!(serve, draw) })
                .await
                .unwrap();
        assert_eq!(result.unwrap_err(), "绘图已取消。");
        drop(job);
        assert!(
            active
                .decide("pause", event["ticket"].as_str().unwrap(), true)
                .is_err()
        );
        assert!(store.file_items(None).unwrap().is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), origin.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn routes_images_locally_and_reopens_the_original_bytes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let path = root.join("paint.sqlite3");
        let data = STANDARD.encode(PNG);
        let uri = format!("data:image/png;base64,{data}");
        let active = PaintingRequests::default();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut ids = Vec::new();
        for (protocol, edit) in [
            (Protocol::Chat, false),
            (Protocol::OpenRouter, true),
            (Protocol::Responses, true),
        ] {
            let db = Arc::new(Store::open(&path).unwrap());
            let model = ModelConfig {
                protocol,
                endpoint: format!(
                    "http://{}/v1/chat/completions",
                    server.local_addr().unwrap()
                ),
                model: "image-model".into(),
                ..Default::default()
            };
            let params = if protocol == Protocol::OpenRouter {
                json!({"aspectRatio":"ASPECT_16_9","resolution":"2K","quality":"high","outputFormat":"webp","outputCompression":80})
            } else {
                json!({"size":"1024x1024","quality":"high","numImages":1})
            };
            let input:ImageInput = serde_json::from_value(json!({"modelId":"local","prompt":"海边","paramValues":params,
                "mode":if edit {"edit"} else {"generate"},"inputImages":if edit {vec![&uri]} else {vec![]}})).unwrap();
            let job = active.start("draw").unwrap();
            let respond = async {
                let (mut socket, head, body) = receive(&server).await;
                let response = if protocol==Protocol::OpenRouter {
                    assert!(head.starts_with("POST /v1/images "));
                    assert!(head.to_lowercase().contains("x-openrouter-title: neutron studio"));
                    let wire:Value=serde_json::from_slice(&body).unwrap();
                    assert_eq!(wire,json!({"model":"image-model","prompt":"海边","n":1,
                        "aspect_ratio":"16:9","resolution":"2K","quality":"high","output_format":"webp","output_compression":80,
                        "input_references":[{"type":"image_url","image_url":{"url":uri}}]}));
                    json!({"data":[{"b64_json":data,"media_type":"image/png"}]})
                } else {
                    if edit {
                        assert!(head.starts_with("POST /v1/images/edits "));
                        assert!(head.contains("multipart/form-data; boundary="));
                        assert!(body.windows(PNG.len()).any(|b|b==PNG));
                    } else {
                        assert!(head.starts_with("POST /v1/images/generations "));
                        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(),json!({
                            "model":"image-model","prompt":"海边","size":"1024x1024","n":1,"quality":"high","response_format":"b64_json"
                        }));
                    }
                    json!({"data":[{"b64_json":data}]})
                }.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",response.len(),response).as_bytes()).await.unwrap();
            };
            let auth = settings::ProviderAuth::default();
            let request = execute(
                &job,
                db,
                transport::client(Some("")).unwrap(),
                &auth,
                &model,
                &input,
            );
            let (_, result) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(respond, request)
            })
            .await
            .unwrap();
            let rows = result.unwrap();
            assert_eq!(rows.len(), 1);
            ids.push(rows[0]["id"].as_str().unwrap().to_string());
        }
        {
            let db = Store::open(&path).unwrap();
            assert_eq!(db.file_items(None).unwrap().len(), 3);
            for id in ids {
                let file = db.read_file_item(&id).unwrap();
                assert_eq!(file.mime, "image/png");
                assert_eq!(file.data, data);
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_pending_image_drops_http_without_a_file() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = ModelConfig {
            endpoint: format!("http://{}/v1", server.local_addr().unwrap()),
            model: "local".into(),
            ..Default::default()
        };
        let input: ImageInput =
            serde_json::from_value(json!({"modelId":"local","prompt":"海边"})).unwrap();
        let db = Arc::new(Store::open(Path::new(":memory:")).unwrap());
        let active = PaintingRequests::default();
        let job = active.start("draw").unwrap();
        let other = active.start("other").unwrap();
        assert!(active.start("draw").is_err());
        let observe = async {
            let (mut socket, _, _) = receive(&server).await;
            active.abort("draw");
            assert_eq!(socket.read(&mut [0; 1]).await.unwrap(), 0);
        };
        let auth = settings::ProviderAuth::default();
        let request = execute(
            &job,
            db.clone(),
            transport::client(Some("")).unwrap(),
            &auth,
            &model,
            &input,
        );
        let (_, result) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(observe, request)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "绘图已取消。");
        assert!(db.file_items(None).unwrap().is_empty());
        assert!(!other.token.is_cancelled());
        drop(job);
        assert!(active.start("draw").is_ok());
    }

    #[tokio::test]
    #[ignore = "requires the pinned 2.3.5 renderer workspace dependencies"]
    async fn native_json_matches_the_original_image_sdks_on_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let serve = async {
            let mut requests = vec![];
            for _ in 0..4 {
                let (mut socket, head, bytes) = receive(&listener).await;
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                requests.push((head.lines().next().unwrap().to_owned(), body));
                let response =
                    json!({"data":[{"b64_json":STANDARD.encode(PNG),"media_type":"image/png"}]})
                        .to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
            }
            requests
        };
        let send = async {
            let result = tokio::process::Command::new("node")
                .env_clear()
                .env("PATH",std::env::var_os("PATH").unwrap_or_default())
                .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .kill_on_drop(true)
                .args(["--input-type=module","-e", r#"
import {readFileSync} from 'node:fs'
import {createOpenRouter} from '@openrouter/ai-sdk-provider'
import {createOpenAI} from '@ai-sdk/openai'
const config = {baseURL:process.argv[1],apiKey:''}
const data=readFileSync('build/icons/128x128.png')
const input={prompt:'海边',n:1,size:'1024x1024'}
await createOpenAI(config).imageModel('image-model').doGenerate({...input,providerOptions:{openai:{quality:'high'}}})
await createOpenRouter(config).imageModel('image-model').doGenerate({...input,aspectRatio:'16:9',
    files:[{type:'file',mediaType:'image/png',data}],
    providerOptions:{openrouter:{resolution:'2K',quality:'high',output_format:'webp',output_compression:80}}})
"#,&base])
                .output().await.unwrap();
            assert!(result.status.success(), "原版图像 SDK 未完成请求");
            let client = transport::client(Some("")).unwrap();
            for protocol in [Protocol::Chat, Protocol::OpenRouter] {
                let model = ModelConfig {
                    protocol,
                    endpoint: base.clone(),
                    model: "image-model".into(),
                    ..Default::default()
                };
                let mut input: ImageInput =
                    serde_json::from_value(json!({"modelId":"id","prompt":"海边",
                    "paramValues":{"quality":"high","size":"1024x1024"}}))
                    .unwrap();
                if protocol == Protocol::OpenRouter {
                    input
                        .input_images
                        .push(format!("data:image/png;base64,{}", STANDARD.encode(PNG)));
                    input.param_values.extend(serde_json::from_value::<Map<String,Value>>(
                        json!({"aspectRatio":"ASPECT_16_9","resolution":"2K","outputFormat":"webp","outputCompression":80})
                    ).unwrap());
                }
                generate(&client, &settings::ProviderAuth::default(), &model, &input)
                    .await
                    .unwrap();
            }
        };
        let (requests, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(serve, send) })
                .await
                .unwrap();
        for i in 0..2 {
            assert_eq!(requests[i].0, requests[i + 2].0);
            assert!(
                requests[i].1 == requests[i + 2].1,
                "图片请求参数不一致：{}",
                requests[i].0
            );
        }
    }

    #[test]
    fn unsupported_routes_and_invalid_base64_are_rejected() {
        assert!(
            endpoint(
                &ModelConfig {
                    protocol: Protocol::Anthropic,
                    ..Default::default()
                },
                false
            )
            .is_err()
        );
        assert!(Image::decode(&STANDARD.encode("not an image")).is_err());
    }
}
