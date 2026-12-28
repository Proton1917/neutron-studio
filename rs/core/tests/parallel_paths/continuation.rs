use super::{CHAT, FLASH, Profile, Provider, service};
use neutron_core::{
    mcp,
    model::{Segment, Status, ToolStatus},
};
use serde_json::{Value, json};
use tokio::{
    io::AsyncWriteExt,
    time::{Duration, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

async fn calls(server: &mcp::Server) -> Value {
    let stats = mcp::read(server, "math://stats".into(), CancellationToken::new())
        .await
        .unwrap();
    serde_json::from_str(&stats).unwrap()
}

#[tokio::test]
async fn compaction_keeps_approved_tool_across_disconnect_and_strips_metadata_on_route_change() {
    let profile = Profile::new();
    let provider = Provider::new().await;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/mcp/math_service.py");
    let (mut child, url) = service(&[path, "--http"], &profile.0).await;
    assert_eq!(
        reqwest::Url::parse(&url).unwrap().host_str(),
        Some("127.0.0.1")
    );
    let server = mcp::discover(
        mcp::Config {
            name: "math".into(),
            endpoint: mcp::Endpoint::Http { url },
            timeout_secs: 5,
            long_running: false,
            fields: None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    mcp::save(&profile.0, std::slice::from_ref(&server)).unwrap();
    let tool = &server.tools.iter().find(|t| t.name == "gcd").unwrap().alias;

    let mut config = provider.model(FLASH);
    config.provider = Some(json!({"only":["DeepSeek"]}));
    profile.configure(vec![config.clone()]);
    let mut app = profile.open();
    let old = "对任意 $a,b$，有 $a+b=b+a$。".repeat(1024);
    app.submit(&old, &[FLASH], false, None).unwrap();
    let first = provider.request(CHAT).await;
    assert_eq!(first.body["messages"][0]["content"], old);
    first.answer("这是加法交换律。", 12000, 0.25).await;
    app.complete().await;

    config.context_window = Some(4096);
    profile.configure(vec![config.clone()]);
    let question = "求 108 和 72 的最大公约数。";
    app.submit(question, &[FLASH], false, None).unwrap();
    let req = provider.request(CHAT).await;
    assert!(
        req.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == *tool)
    );
    assert_eq!(req.body["max_tokens"], 512);
    assert_eq!(req.body["messages"][1]["content"], question);
    let details = json!([{"type":"reasoning.encrypted","index":0,"data":"only-on-original-route"}]);
    let function = json!({"name":tool,"arguments":"{\"b\":72,\"a\":108}"});
    req.chat(json!({"reasoning_details":details,"tool_calls":[{"index":0,"id":"gcd-1","type":"function","function":function}]}),
        Some("tool_calls"),80,0.5).await;
    let approval = app.until(|m| m.status == Status::Approval).await;
    assert_eq!(calls(&server).await["calls"], 0);
    app.engine.decide(&approval.id, "gcd-1", true).unwrap();

    let validate = |body: &Value| {
        assert_eq!(body["provider"], json!({"only":["DeepSeek"]}));
        assert!(body.get("tools").is_none());
        let messages = &body["messages"];
        let note = messages[0]["content"].as_str().unwrap();
        assert!(note.contains("历史记录摘录") && note.len() < old.len() / 4);
        assert_eq!(messages[1]["content"], question);
        assert_eq!(messages[2]["reasoning_details"], details);
        assert_eq!(messages[2]["tool_calls"][0]["id"], "gcd-1");
        assert_eq!(messages[2]["tool_calls"][0]["function"], function);
        assert_eq!(
            messages[3],
            json!({"role":"tool","tool_call_id":"gcd-1","content":"36"})
        );
    };
    let next = provider.request(CHAT).await;
    validate(&next.body);
    let prefix = "最大公约数为 $3";
    next.chat(json!({"content":prefix}), None, 90, 0.125).await;
    let partial = app.terminal().await;
    assert_eq!(partial.status, Status::Interrupted);
    assert_eq!(partial.remaining_rounds, 0);
    assert_eq!(partial.text(), prefix);
    assert!(partial.segments.iter().any(|s| matches!(s,Segment::Tool {status:ToolStatus::Success, approved:Some(true),result:Some(text),..} if text=="36")));
    drop(app);

    config.provider = Some(json!({"only":["Other"]}));
    profile.configure(vec![config]);
    let mut app = profile.open();
    app.engine.resume(&partial.id).unwrap();
    let resumed = provider.request(CHAT).await;
    validate(&resumed.body);
    assert_eq!(
        resumed.body["messages"][4],
        json!({"role":"assistant","content":prefix})
    );
    assert_eq!(resumed.body["messages"][5]["role"], "user");
    resumed.answer("6$。", 100, 0.25).await;
    let complete = app.complete().await;
    assert_eq!(complete.id, partial.id);
    assert_eq!(complete.usage.input, 270);
    assert_eq!(complete.usage.cost, Some(0.875));
    assert_eq!(complete.round_usage.len(), 3);
    assert_eq!(complete.text(), "最大公约数为 $36$。");
    assert_eq!(
        complete
            .segments
            .iter()
            .filter(|s| matches!(s, Segment::Text { .. }))
            .count(),
        1
    );

    app.submit("写出辗转相除法。", &[FLASH], false, None)
        .unwrap();
    let follow = provider.request(CHAT).await;
    assert_eq!(follow.body["provider"], json!({"only":["Other"]}));
    let turns = &follow.body["messages"];
    assert!(!turns.to_string().contains("only-on-original-route"));
    assert!(turns[2].get("reasoning_details").is_none());
    assert_eq!(turns[2]["tool_calls"][0]["id"], "gcd-1");
    assert_eq!(
        turns[3],
        json!({"role":"tool","tool_call_id":"gcd-1","content":"36"})
    );
    assert_eq!(turns[4]["content"], complete.text());
    follow.answer("108=72+36，72=2×36。", 120, 0.5).await;
    let follow = app.complete().await;
    drop(app);
    let path = profile.open().store.path(&follow.id).unwrap();
    assert_eq!(path[0].text(), old);
    assert_eq!(path[3], complete);
    assert_eq!(
        calls(&server).await,
        json!({"calls":1,"cancelled":0,"completed":1})
    );
    child.kill().await.unwrap();
}

#[tokio::test]
async fn shutdown_mid_stream_recovers_the_checkpoint_and_retries_on_the_same_branch() {
    let profile = Profile::new();
    let provider = Provider::new().await;
    let mut cfg = provider.model(FLASH);
    cfg.retries = 1;
    profile.configure(vec![cfg]);

    // Keep the HTTP peer open. Tear down the runtime without a stop, EOF or terminal event.
    let session = tokio::task::spawn_blocking(move || {
        let mut app = profile.open();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let checkpoint = runtime.block_on(async {
            app.submit("若 x = 2，求它的平方。", &[FLASH], false, None)
                .unwrap();
            let event = app.until(|m| m.text() == "$x^").await;
            timeout(Duration::from_secs(3), async {
                loop {
                    let saved = app.store.message(&event.id).unwrap();
                    if saved.sequence >= event.sequence {
                        return saved;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the last streamed text was not checkpointed")
        });
        assert_eq!(checkpoint.status, Status::Streaming);
        assert_eq!(checkpoint.text(), "$x^");
        drop(runtime);
        (profile, checkpoint)
    });
    let mut socket = provider
        .request(CHAT)
        .await
        .chat(json!({"content":"$x"}), None, 8, 0.0625)
        .await;
    let update =
        json!({"choices":[],"usage":{"prompt_tokens":13,"completion_tokens":8,"cost":0.125}});
    socket
        .write_all(format!("data: {update}\n\n").as_bytes())
        .await
        .unwrap();
    socket
        .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"^\"}}]}\n\n")
        .await
        .unwrap();
    let (profile, checkpoint) = session.await.unwrap();
    drop(socket);

    let mut app = profile.open();
    let interrupted = app.store.message(&checkpoint.id).unwrap();
    assert_eq!(interrupted.status, Status::Interrupted);
    assert_eq!(interrupted.segments, checkpoint.segments);
    assert_eq!(interrupted.usage, checkpoint.usage);
    assert_eq!(interrupted.round_usage, [interrupted.usage]);
    assert_eq!(interrupted.usage.input, 13);
    assert_eq!(interrupted.usage.output, 8);
    assert_eq!(interrupted.usage.cost, Some(0.125));
    app.engine.resume(&checkpoint.id).unwrap();
    let manual = provider.request(CHAT).await;
    assert_eq!(manual.body["messages"][1]["content"], "$x^");
    manual.chat(json!({"content":"2="}), None, 35, 0.25).await;
    let automatic = provider.request(CHAT).await;
    assert_eq!(automatic.body["messages"][1]["content"], "$x^2=");
    assert_eq!(automatic.body["messages"].as_array().unwrap().len(), 3);
    automatic.answer("4$。", 42, 0.125).await;
    let done = app.complete().await;
    assert_eq!(done.id, checkpoint.id);
    assert_eq!(done.parent_id, checkpoint.parent_id);
    assert_eq!(done.text(), "$x^2=4$。");
    assert_eq!(done.round_usage.len(), 3);
    assert_eq!(done.usage.input, 90);
    assert_eq!(done.usage.output, 22);
    assert_eq!(done.usage.cost, Some(0.5));
    assert_eq!(app.store.messages("default").unwrap().len(), 2);
}
