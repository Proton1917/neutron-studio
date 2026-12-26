//! A fresh application profile, real engine events and a manually paced loopback provider.
use neutron_core::{
    engine::{Choice, Engine, Submission},
    model::{Message, ModelConfig, Protocol, Status},
    settings::{self, Settings},
    store::Store,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::mpsc::{self, UnboundedReceiver},
    time::timeout,
};
use uuid::Uuid;

pub struct Profile(pub PathBuf);

impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Profile {
    pub fn new() -> Self {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.context/tmp");
        fs::create_dir_all(&parent).unwrap();
        let dir = parent.join(format!("paths-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    pub fn configure(&self, models: Vec<ModelConfig>) {
        let settings = Settings {
            default_model: models[0].id.clone(),
            models,
            proxy: Some(String::new()),
        };
        settings::save(&self.0, &settings).unwrap();
        for model in &settings.models {
            assert_eq!(
                reqwest::Url::parse(&model.endpoint).unwrap().host_str(),
                Some("127.0.0.1")
            );
            assert!(!settings::has_api_key(&self.0, model).unwrap());
        }
    }

    pub fn open(&self) -> Studio {
        let store = Arc::new(Store::open(&self.0.join("neutron.sqlite3")).unwrap());
        let (tx, events) = mpsc::unbounded_channel();
        let engine = Engine::new(
            store.clone(),
            self.0.clone(),
            Default::default(),
            move |m| {
                tx.send(m.clone()).unwrap();
            },
        );
        Studio {
            engine,
            store,
            events,
        }
    }
}

pub struct Studio {
    pub engine: Arc<Engine>,
    pub store: Arc<Store>,
    events: UnboundedReceiver<Message>,
}

impl Studio {
    pub fn submit(
        &self,
        question: &str,
        models: &[&str],
        pro: bool,
        effort: Option<&str>,
    ) -> Result<(), String> {
        self.engine.send(Submission {
            topic_id: "default".into(),
            text: question.into(),
            attachments: vec![],
            models: models
                .iter()
                .map(|id| Choice {
                    id: (*id).into(),
                    effort: effort.map(str::to_owned),
                })
                .collect(),
            pro,
            edit_id: None,
        })
    }

    pub async fn until(&mut self, predicate: impl Fn(&Message) -> bool) -> Message {
        timeout(Duration::from_secs(12), async {
            loop {
                let m = self.events.recv().await.unwrap();
                if predicate(&m) {
                    return m;
                }
                assert!(
                    m.status.is_active(),
                    "unexpected {:?}: {:?}",
                    m.status,
                    m.error
                );
            }
        })
        .await
        .expect("engine did not emit the expected event")
    }

    pub async fn terminal(&mut self) -> Message {
        let m = self.until(|m| !m.status.is_active()).await;
        let saved = self.store.message(&m.id).unwrap();
        assert_eq!(saved.status, m.status);
        assert_eq!(saved.segments, m.segments);
        assert_eq!(saved.usage, m.usage);
        assert_eq!(saved.revision, m.revision);
        saved
    }

    pub async fn complete(&mut self) -> Message {
        let m = self.terminal().await;
        assert_eq!(m.status, Status::Complete, "{:?}", m.error);
        m
    }
}

pub fn model(endpoint: &str, id: &str) -> ModelConfig {
    ModelConfig {
        id: id.into(),
        name: id.into(),
        model: id.into(),
        protocol: Protocol::OpenRouter,
        endpoint: endpoint.into(),
        max_tokens: Some(512),
        tools: true,
        max_tool_rounds: 1,
        ..Default::default()
    }
}

pub async fn service(args: &[&str], dir: &Path) -> (Child, String) {
    let mut child = Command::new("/usr/bin/python3")
        .env_clear()
        .env("TMPDIR", dir)
        .arg("-B")
        .args(args)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (child, line)
}

pub struct Provider(TcpListener);

impl Provider {
    pub async fn new() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    pub fn model(&self, id: &str) -> ModelConfig {
        model(&format!("http://{}/v1", self.0.local_addr().unwrap()), id)
    }

    pub async fn request(&self, api: &str) -> Request {
        timeout(Duration::from_secs(10), async {
            let mut reader = BufReader::new(self.0.accept().await.unwrap().0);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
            }
            assert!(headers.starts_with(&format!("POST /v1/{api} HTTP/1.1\r\n")));
            let headers = headers.to_ascii_lowercase();
            assert!(!headers.contains("authorization:") && !headers.contains("x-api-key:"));
            let len: usize = headers
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            assert!(len < 1_000_000);
            let mut bytes = vec![0; len];
            reader.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["stream"], true);
            Request {
                body,
                socket: reader.into_inner(),
            }
        })
        .await
        .expect("provider did not receive a request")
    }
}

pub struct Request {
    pub body: Value,
    socket: TcpStream,
}

impl Request {
    pub async fn send(mut self, event: Value, done: bool) -> TcpStream {
        let end = if done { "data: [DONE]\n\n" } else { "" };
        let wire = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n{end}"
        );
        self.socket.write_all(wire.as_bytes()).await.unwrap();
        self.socket
    }

    pub async fn chat(
        self,
        delta: Value,
        finish: Option<&str>,
        input: u64,
        cost: f64,
    ) -> TcpStream {
        self.send(json!({
            "choices":[{"index":0, "delta": delta, "finish_reason":finish}],
            "usage":{"prompt_tokens":input, "completion_tokens":7, "cost":cost,
                "completion_tokens_details":{"reasoning_tokens":2}, "prompt_tokens_details":{"cached_tokens":3}}
        }), finish.is_some()).await
    }

    pub async fn answer(self, text: &str, input: u64, cost: f64) {
        self.chat(json!({"content":text}), Some("stop"), input, cost)
            .await;
    }
}
