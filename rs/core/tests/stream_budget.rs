//! Run with cargo test --locked --offline --release -p neutron-core --test stream_budget -- --ignored --nocapture --test-threads=1
//! Synthetic SSE replay. Measurements end at the Engine callback, before Tauri or rendering.
use neutron_core::{
    engine::{Choice, Engine, Submission},
    model::{Message, ModelConfig, Role, Segment, Status, ToolStatus},
    recovery::count_tokens,
    settings::{self, Settings},
    store::Store,
};
use serde_json::{Value, json};
use std::{
    fmt::Write,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{sleep, timeout},
};
use uuid::Uuid;

const QUESTION: &str = "用配对法证明等差数列前 n 项和，逐项列出 n 从 1 到 1024 的验算。";
const THINKING: &str = "先按相反顺序配对，再核对奇数项的中点。";
const MODEL: &str = "loopback-proof";
const DEPTH: usize = 512;
const HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

struct Profile(PathBuf);

fn new_profile() -> Profile {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("stream-{}", Uuid::new_v4()));
    fs::create_dir_all(&path).unwrap();
    Profile(path)
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn history(db: &Store, topic: &str) -> String {
    let mut parent = None;
    for n in 1..=DEPTH {
        let question = Message {
            id: format!("q{n}"),
            topic_id: topic.into(),
            parent_id: parent,
            segments: vec![Segment::Text {
                text: format!("第 {n} 个引理如何证明？"),
            }],
            ..Default::default()
        };
        let answer = |label: &str, text: String| Message {
            id: format!("{label}{n}"),
            parent_id: Some(question.id.clone()),
            role: Role::Assistant,
            topic_id: topic.into(),
            segments: vec![Segment::Text { text }],
            ..Default::default()
        };
        let selected = answer(
            "a",
            format!(
                "引理 {n}。{}",
                "将数列倒序，逐项相加可得 $2S_n=n(a_1+a_n)$。".repeat(8)
            ),
        );
        parent = Some(selected.id.clone());
        let other = answer("b", "旁支内容".repeat(512));
        db.begin(Some(&question), &[selected, other]).unwrap();
    }
    parent.unwrap()
}

fn proof() -> String {
    let mut result = String::from(
        "设首项为 $1$，公差为 $1$。一般等差数列也可将下式中的 $n+1$ 换为首末两项之和。\n\n",
    );
    for n in 1..=1024 {
        writeln!(result,
            "### 第 {n} 例\n\n设 $S_{{{n}}}=1+\\cdots+{n}$。把原数列倒序写在它的正下方，每一列恰好有两项，相加都等于 {}。即使项数为奇数，中间一项在两行中各出现一次，仍满足同样的关系。因此把两行的总和除以二就得到所求结果。\n\n$$S_{{{n}}}=\\frac{{{n}\\times {}}}{{2}}={}.$$\n",
            n+1, n+1, n*(n+1)/2
        ).unwrap();
    }
    result
}

fn delta(wire: &mut String, part: Value) {
    writeln!(
        wire,
        "data: {}\n",
        json!({"choices":[{"index":0,"delta":part}]})
    )
    .unwrap();
}

fn finish(wire: &mut String, reason: &str, input: u64, output: u64) {
    writeln!(
        wire,
        "data: {}\n",
        json!({"choices":[{"delta":{},"finish_reason":reason}]})
    )
    .unwrap();
    writeln!(
        wire,
        "data: {}\n\ndata: [DONE]\n",
        json!({
            "choices":[], "usage":{"prompt_tokens":input,"completion_tokens":output}
        })
    )
    .unwrap();
}

fn tool_round() -> String {
    let mut wire = String::new();
    delta(&mut wire, json!({"reasoning_content":THINKING}));
    delta(
        &mut wire,
        json!({"tool_calls":[{"index":0,"id":"sum","type":"function",
        "function":{"name":"python_execute","arguments":"{\"code\":\"print("}}]}),
    );
    for part in ["sum(range(1, ", "1025)))", "\"}"] {
        delta(
            &mut wire,
            json!({"tool_calls":[{"index":0,"function":{"arguments":part}}]}),
        );
    }
    finish(&mut wire, "tool_calls", 120, 37);
    wire
}

async fn read_request(listener: &TcpListener) -> (TcpStream, Value) {
    let mut reader = BufReader::new(listener.accept().await.unwrap().0);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    let headers = headers.to_ascii_lowercase();
    assert!(!headers.contains("authorization:") && !headers.contains("x-api-key:"));
    let size: usize = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await.unwrap();
    let input: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(input["model"], MODEL);
    assert_eq!(input["stream"], true);
    assert_eq!(input["stream_options"]["include_usage"], true);
    (reader.into_inner(), input)
}

async fn request(listener: &TcpListener, depth: usize, after_tool: bool) -> TcpStream {
    let (socket, input) = read_request(listener).await;
    let messages = input["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2 * depth + if after_tool { 3 } else { 1 });
    assert_eq!(messages[depth * 2]["content"], QUESTION);
    assert!(
        !messages
            .iter()
            .any(|m| m["content"].as_str().is_some_and(|s| s.starts_with("旁支")))
    );
    if after_tool {
        let tool = messages.last().unwrap();
        assert_eq!(tool["tool_call_id"], "sum");
        assert!(tool["content"].as_str().unwrap().contains("拒绝"));
    } else {
        assert_eq!(input["tools"][0]["function"]["name"], "python_execute");
    }
    socket
}

fn text_frames(text: &str) -> String {
    let mut wire = String::new();
    for chars in text.chars().collect::<Vec<_>>().chunks(5) {
        delta(
            &mut wire,
            json!({"content":chars.iter().collect::<String>()}),
        );
    }
    wire
}

struct Replay {
    question: String,
    body: String,
    expected: String,
}

impl Replay {
    fn new() -> Self {
        let expected = proof();
        let mut body = text_frames(&expected);
        finish(&mut body, "stop", 228, 131_072);
        Self {
            question: tool_round(),
            body,
            expected,
        }
    }

    async fn serve(
        &self,
        listener: &TcpListener,
        depth: usize,
        cancel: bool,
        pace_ms: u64,
    ) -> (Instant, Instant, Instant) {
        let mut first = request(listener, depth, false).await;
        first.write_all(HEAD).await.unwrap();
        let start = Instant::now();
        first.write_all(self.question.as_bytes()).await.unwrap();
        drop(first);
        let mut second = request(listener, depth, true).await;
        second.write_all(HEAD).await.unwrap();
        let body = Instant::now();
        // Race the writer against EOF so the sleep between bursts doesn't inflate disconnect times.
        let (mut reader, mut writer) = second.split();
        let send = async {
            for chunk in self.body.as_bytes().chunks(32_767) {
                writer.write_all(chunk).await?;
                if pace_ms > 0 {
                    sleep(Duration::from_millis(pace_ms)).await;
                }
            }
            Ok::<_, std::io::Error>(())
        };
        let mut probe = [0];
        let result = tokio::select! {
            write = send => write.map(|_| false),
            read = reader.read(&mut probe), if cancel => read.map(|n| n == 0),
        };
        match result {
            Ok(closed) => assert_eq!(closed, cancel),
            Err(e) => assert!(
                cancel && matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset)
            ),
        }
        (start, body, Instant::now())
    }
}

struct Event {
    at: Instant,
    status: Status,
    body: usize,
    bytes: usize,
    thinking: bool,
    sequence: u64,
    id: String,
}

impl From<&Message> for Event {
    fn from(m: &Message) -> Self {
        let at = Instant::now();
        let body = m
            .segments
            .iter()
            .map(|s| match s {
                Segment::Text { text } => text.len(),
                _ => 0,
            })
            .sum();
        Self {
            at,
            status: m.status,
            body,
            bytes: serde_json::to_vec(&m.segments).unwrap().len(),
            thinking: m
                .segments
                .iter()
                .any(|s| matches!(s, Segment::Thinking { .. })),
            sequence: m.sequence,
            id: m.id.clone(),
        }
    }
}

fn millis(from: Instant, to: Instant) -> f64 {
    to.duration_since(from).as_secs_f64() * 1000.
}

async fn send(
    dir: &Path,
    db: &Arc<Store>,
    topic: &str,
    window: u64,
) -> (
    TcpListener,
    Arc<Engine>,
    mpsc::UnboundedReceiver<Event>,
    Instant,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    settings::save(
        dir,
        &Settings {
            default_model: MODEL.into(),
            models: vec![ModelConfig {
                id: MODEL.into(),
                name: MODEL.into(),
                model: MODEL.into(),
                endpoint: format!("http://{}/v1", listener.local_addr().unwrap()),
                tools: true,
                context_window: Some(window),
                max_tool_rounds: 2,
                ..Default::default()
            }],
            proxy: Some(String::new()),
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let engine = Engine::new(db.clone(), dir.into(), Default::default(), move |m| {
        tx.send(Event::from(m)).unwrap();
    });

    let start = Instant::now();
    engine
        .send(Submission {
            topic_id: topic.into(),
            text: QUESTION.into(),
            attachments: vec![],
            models: vec![Choice {
                id: MODEL.into(),
                effort: None,
            }],
            pro: false,
            edit_id: None,
        })
        .unwrap();
    (listener, engine, rx, start)
}

async fn run(
    dir: &Path,
    db: &Arc<Store>,
    replay: &Replay,
    topic: &str,
    depth: usize,
    cancel: bool,
    pace_ms: u64,
) -> Message {
    let (listener, engine, mut rx, start) = send(dir, db, topic, 1_048_576).await;
    let mut stop = None;
    let mut events = Vec::new();
    let observe = async {
        while let Some(event) = rx.recv().await {
            if event.status == Status::Approval {
                engine.decide(&event.id, "sum", false).unwrap();
            }
            let active = event.status.is_active();
            if cancel && active && stop.is_none() && event.body >= replay.expected.len() / 2 {
                stop = Some(Instant::now());
                engine.stop(&event.id);
            }
            if !active {
                assert_eq!(
                    event.status,
                    if cancel {
                        Status::Stopped
                    } else {
                        Status::Complete
                    },
                    "{:?}",
                    db.message(&event.id).unwrap().error
                );
            }
            events.push(event);
            if !active {
                break;
            }
        }
    };
    let ((first_wire, body_wire, wire_end), _) = timeout(Duration::from_secs(30), async {
        tokio::join!(replay.serve(&listener, depth, cancel, pace_ms), observe)
    })
    .await
    .unwrap();
    let last = events.last().unwrap();
    let saved = db.message(&last.id).unwrap();
    let text = saved.text();
    assert_eq!(saved.status, last.status);
    assert_eq!(last.body, text.len());
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence && pair[0].body <= pair[1].body)
    );
    assert!(
        saved
            .segments
            .iter()
            .any(|s| matches!(s, Segment::Thinking { text } if text == THINKING))
    );
    assert!(saved.segments.iter().any(|s| matches!(s,
        Segment::Tool { call, status: ToolStatus::Rejected, approved: Some(false), .. }
        if call.id == "sum" && call.arguments["code"] == "print(sum(range(1, 1025)))"
    )));
    assert_eq!(saved.round_usage[0].output, 37);
    if cancel {
        assert!(replay.expected.starts_with(&text) && text.len() < replay.expected.len());
        assert!(text.len() >= replay.expected.len() / 2);
        assert_eq!(saved.usage.output, 37);
    } else {
        assert!(text == replay.expected);
        assert_eq!(saved.usage.input, 348);
        assert_eq!(saved.usage.output, 131_109);
        assert_eq!(saved.round_usage[1].output, 131_072);
    }

    let first = events.iter().find(|e| e.thinking).unwrap().at;
    let body = events.iter().find(|e| e.body > 0).unwrap().at;
    let bytes: usize = events.iter().map(|e| e.bytes).sum();
    println!(
        "{}",
        json!({
            "history_messages":depth * 2, "cancel":cancel, "burst_pause_ms":pace_ms,
            "send_to_thinking_ms":millis(start, first), "wire_to_thinking_ms":millis(first_wire, first),
            "send_to_body_ms":millis(start, body), "wire_to_body_ms":millis(body_wire, body),
            "send_to_terminal_ms":millis(start, last.at), "stop_to_terminal_ms":stop.map(|s| millis(s,last.at)),
            "stop_to_peer_close_ms":stop.map(|s| millis(s,wire_end)),
            "visible_body_bytes":text.len(), "engine_callbacks":events.len(),
            "segment_json_bytes":bytes, "answer_inserts_and_updates":1+saved.revision,
        })
    );
    saved
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "loopback performance measurement with a disposable project-local profile"]
async fn long_proof_and_midstream_stop() {
    let dir = new_profile();
    let path = dir.0.join("neutron.sqlite3");
    let db = Arc::new(Store::open(&path).unwrap());
    let replay = Replay::new();
    let cold = run(&dir.0, &db, &replay, "default", 0, false, 0).await;
    let tokens = count_tokens(&replay.expected);
    assert!(tokens > 65_536);
    println!(
        "{}",
        json!({
            "o200k_tokens":tokens, "body_chars":replay.expected.chars().count(),
            "sse_frames":replay.question.matches("data: ").count()+replay.body.matches("data: ").count(),
            "sse_bytes":replay.question.len()+replay.body.len(),
        })
    );
    let topic = db.create_topic("default", "长分支").unwrap();
    let leaf = history(&db, &topic.id);
    for (cancel, pace) in [
        (false, 0),
        (false, 3),
        (true, 3),
        (false, 3),
        (true, 3),
        (false, 3),
        (false, 50),
    ] {
        let saved = run(&dir.0, &db, &replay, &topic.id, DEPTH, cancel, pace).await;
        db.delete_message(saved.parent_id.as_deref().unwrap())
            .unwrap();
        db.select_branch(&topic.id, &leaf).unwrap();
    }
    let stopped = run(&dir.0, &db, &replay, &topic.id, DEPTH, true, 3).await;
    drop(db);
    let reopened = Store::open(&path).unwrap();
    for previous in [cold, stopped] {
        assert!(reopened.message(&previous.id).unwrap() == previous);
        assert_eq!(
            reopened.topic(&previous.topic_id).unwrap().active_leaf_id,
            Some(previous.id)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "loopback measurement with a disposable project-local profile"]
async fn burst_before_a_quiet_gap_is_visible_and_durable_without_a_terminal_frame() {
    let dir = new_profile();
    let db = Arc::new(Store::open(&dir.0.join("neutron.sqlite3")).unwrap());
    let (listener, engine, mut rx, _) = send(&dir.0, &db, "default", 1_048_576).await;
    let mut socket = timeout(Duration::from_secs(10), request(&listener, 0, false))
        .await
        .unwrap();
    let expected = proof().chars().take(250).collect::<String>();
    let wire = text_frames(&expected);
    socket.write_all(HEAD).await.unwrap();
    socket.write_all(wire.as_bytes()).await.unwrap();
    let mut latest = timeout(Duration::from_secs(5), async {
        loop {
            let event = rx.recv().await.unwrap();
            assert!(event.status.is_active());
            if event.body > 0 {
                break event;
            }
        }
    })
    .await
    .unwrap();
    // Keep the connection open, well past both presentation and persistence intervals.
    sleep(Duration::from_millis(800)).await;
    while let Ok(event) = rx.try_recv() {
        latest = event;
    }
    let snapshot = db.message(&latest.id).unwrap();
    sleep(Duration::from_millis(250)).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(db.message(&latest.id).unwrap().revision, snapshot.revision);
    println!(
        "quiet_gap_ms=800 sent_bytes={} callback_bytes={} committed_bytes={}",
        expected.len(),
        latest.body,
        snapshot.text().len()
    );
    let stopped = stop_and_read(&engine, &mut rx, &db, &latest.id).await;
    assert_eq!(stopped.text(), expected);
    assert_eq!(snapshot.status, Status::Streaming);
    assert_eq!(latest.body, expected.len());
    assert_eq!(snapshot.text(), expected);
}

async fn stop_and_read(
    engine: &Engine,
    rx: &mut mpsc::UnboundedReceiver<Event>,
    db: &Store,
    id: &str,
) -> Message {
    engine.stop(id);
    timeout(Duration::from_secs(5), async {
        while rx.recv().await.unwrap().status.is_active() {}
    })
    .await
    .unwrap();
    let stopped = db.message(id).unwrap();
    assert_eq!(stopped.status, Status::Stopped);
    stopped
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "loopback measurement with a disposable project-local profile"]
async fn resuming_the_same_compacted_branch_does_not_duplicate_its_notice() {
    let dir = new_profile();
    let db = Arc::new(Store::open(&dir.0.join("neutron.sqlite3")).unwrap());
    history(&db, "default");
    let (listener, engine, mut rx, _) = send(&dir.0, &db, "default", 4096).await;
    let id = rx.recv().await.unwrap().id;
    for attempt in 0..3 {
        if attempt > 0 {
            engine.resume(&id).unwrap();
        }
        let (_socket, input) = timeout(Duration::from_secs(10), read_request(&listener))
            .await
            .unwrap();
        let messages = input["messages"].as_array().unwrap();
        assert!(messages.len() < DEPTH * 2);
        assert_eq!(messages.last().unwrap()["content"], QUESTION);
        let answer = stop_and_read(&engine, &mut rx, &db, &id).await;
        let notices: Vec<_> = answer
            .segments
            .iter()
            .filter(|s| matches!(s, Segment::Notice { text } if text.contains("压缩")))
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
    }
}
