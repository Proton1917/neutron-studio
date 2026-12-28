//! From public Engine submissions to outbound requests, events and a reopened SQLite profile.
//! The loopback provider controls timing and receipts. No live model or Pyodide is involved.
#[path = "parallel_paths/astra.rs"]
mod astra;
#[path = "parallel_paths/continuation.rs"]
mod continuation;
#[path = "parallel_paths/fixture.rs"]
mod fixture;
use fixture::{Profile, Provider, model, service};
use neutron_core::{
    model::{Segment, Status, Usage},
    transport,
};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::{io::AsyncReadExt, time::timeout};

const CHAT: &str = "chat/completions";
const FLASH: &str = "deepseek/deepseek-v4.1-flash-1214";

#[tokio::test]
async fn stopping_one_stream_preserves_live_peers_and_per_model_receipts() {
    let profile = Profile::new();
    let provider = Provider::new().await;
    let mut slow = provider.model("rs-slow");
    slow.retries = 2;
    profile.configure(vec![
        slow,
        provider.model("rs-fast"),
        provider.model("rs-error"),
    ]);
    let mut app = profile.open();
    let ids = ["rs-slow", "rs-fast", "rs-error"];
    let question = "求 1 + 2 + 3。";
    assert!(app.submit(question, &ids, true, None).is_err());
    assert!(app.store.messages("default").unwrap().is_empty());
    app.submit(question, &ids, false, None).unwrap();

    // Accept all three POSTs before allowing any model to finish.
    let mut streams = HashMap::new();
    for _ in &ids {
        let req = provider.request(CHAT).await;
        assert_eq!(
            req.body["messages"],
            json!([{"role":"user","content":question}])
        );
        let name = req.body["model"].as_str().unwrap().to_owned();
        assert!(streams.insert(name, req).is_none());
    }
    let mut socket = streams
        .remove("rs-slow")
        .unwrap()
        .chat(json!({"content":"求和得 $"}), None, 11, 0.125)
        .await;
    let active = app.until(|m| m.text() == "求和得 $").await;
    assert!(active.status.is_active());
    app.engine.stop(&active.id);
    let stopped = app.terminal().await;
    assert_eq!(stopped.id, active.id);
    assert_eq!(stopped.status, Status::Stopped);
    assert_eq!(stopped.text(), "求和得 $");
    assert_eq!(
        timeout(Duration::from_secs(3), socket.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );

    streams
        .remove("rs-error")
        .unwrap()
        .chat(json!({}), Some("content_filter"), 22, 0.25)
        .await;
    let failed = app.terminal().await;
    assert_eq!(failed.status, Status::Error);
    assert!(failed.error.as_deref().unwrap().contains("过滤"));
    streams
        .remove("rs-fast")
        .unwrap()
        .answer("总数为 6。", 33, 0.5)
        .await;
    let complete = app.complete().await;
    assert_eq!(complete.text(), "总数为 6。");
    assert!(complete.group_id.is_some());
    app.store.select_branch("default", &complete.id).unwrap();
    drop(app);

    let mut app = profile.open();
    let view = app.store.view("default").unwrap();
    assert_eq!(view.len(), 4);
    for (answer, id, input, cost) in [
        (&stopped, "rs-slow", 11, 0.125),
        (&failed, "rs-error", 22, 0.25),
        (&complete, "rs-fast", 33, 0.5),
    ] {
        assert_eq!(answer.parent_id, complete.parent_id);
        assert_eq!(answer.group_id, complete.group_id);
        assert_eq!(answer.model.as_ref().unwrap().id, id);
        let usage = Usage {
            input,
            output: 7,
            cached: 3,
            reasoning: 2,
            cache_written: None,
            cost: Some(cost),
        };
        assert_eq!(answer.usage, usage);
        assert_eq!(answer.round_usage, [usage]);
        assert_eq!(&app.store.message(&answer.id).unwrap(), answer);
        let visible = view.iter().find(|item| item["id"] == answer.id).unwrap();
        assert_eq!(visible["usage"], json!(usage));
        assert_eq!(visible["roundUsage"], json!([usage]));
        assert_eq!(visible["error"], json!(answer.error));
        assert_eq!(visible["segments"], json!(answer.segments));
    }
    assert!(app.engine.resume(&complete.id).is_err());
    app.engine.resume(&stopped.id).unwrap();
    let resume = provider.request(CHAT).await;
    assert_eq!(resume.body["model"], "rs-slow");
    assert_eq!(resume.body["messages"][1]["content"], stopped.text());
    assert!(!resume.body.to_string().contains(&complete.text()));
    resume.answer("6$。", 44, 0.0625).await;
    let continued = app.complete().await;
    assert_eq!(continued.id, stopped.id);
    assert_ne!(continued.attempt_id, stopped.attempt_id);
    assert_eq!(continued.text(), "求和得 $6$。");
    assert_eq!(continued.usage.input, 55);
    assert_eq!(continued.usage.cost, Some(0.1875));
    assert_eq!(continued.round_usage.len(), 2);
    assert_eq!(
        app.store.topic("default").unwrap().active_leaf_id.as_ref(),
        Some(&complete.id)
    );

    app.engine.regenerate(&continued.id).unwrap();
    let fresh = provider.request(CHAT).await;
    assert_eq!(
        fresh.body["messages"],
        json!([{"role":"user","content":question}])
    );
    fresh.answer("另一种算法也得 6。", 8, 0.25).await;
    let branch = app.complete().await;
    assert_ne!(branch.id, continued.id);
    assert_eq!(branch.parent_id, continued.parent_id);
    assert_eq!(branch.usage.input, 8);
    drop(app);
    let reopened = profile.open();
    assert_eq!(
        reopened
            .store
            .topic("default")
            .unwrap()
            .active_leaf_id
            .as_ref(),
        Some(&branch.id)
    );
    reopened
        .store
        .select_branch("default", &continued.id)
        .unwrap();
    let visible = reopened.store.view("default").unwrap();
    for peer in [&failed, &complete, &continued] {
        let row = visible.iter().find(|row| row["id"] == peer.id).unwrap();
        assert_eq!(row["segments"], json!(peer.segments));
    }
    for answer in [failed, complete, continued, branch] {
        assert_eq!(reopened.store.message(&answer.id).unwrap(), answer);
    }
}

#[tokio::test]
async fn pro_drop_resumes_synthesis_without_rebilling_routes_or_summary() {
    let profile = Profile::new();
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/loopback/server.py");
    let (mut child, info) = service(
        &[server, "serve", "pro-drop", "--port", "0", "--limit", "512"],
        &profile.0,
    )
    .await;
    let info: Value = serde_json::from_str(&info).unwrap();
    let endpoint = info["endpoint"].as_str().unwrap();
    profile.configure(vec![model(endpoint, FLASH)]);
    let mut app = profile.open();
    app.submit("每个素数都是奇数吗？", &[FLASH], true, None)
        .unwrap();
    let partial = app.terminal().await;
    assert_eq!(partial.status, Status::Interrupted);
    assert!(partial.error.is_some());
    assert!(partial.text().ends_with("并非所有素数都是奇数，"));
    let checkpoint = partial.pro.as_ref().unwrap();
    assert!(checkpoint["state"].is_object());
    let routes = checkpoint["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 4);
    assert_eq!(routes.iter().filter(|v| v["status"] == "done").count(), 3);
    assert!(
        routes
            .iter()
            .any(|v| v["status"] == "failed" && v["error"].is_string())
    );
    assert!(
        partial
            .segments
            .iter()
            .any(|s| matches!(s, Segment::Thinking{text} if text.contains("核实 2 是否为反例")))
    );
    assert_eq!(partial.round_usage.len(), 4);
    assert!(checkpoint["summaryUsage"]["input"].as_u64().unwrap() > 0);
    assert_eq!(checkpoint["synthesisUsage"]["input"], 0);
    drop(app);

    let mut app = profile.open();
    let view = app.store.view("default").unwrap();
    assert_eq!(view[1]["pro"]["routes"], checkpoint["routes"]);
    assert!(view[1]["pro"].get("state").is_none());
    app.engine.resume(&partial.id).unwrap();
    let result = app.complete().await;
    assert_eq!(result.id, partial.id);
    assert_eq!(
        result.text(),
        format!("{}因为 2 是偶素数。", partial.text())
    );
    let pro = result.pro.as_ref().unwrap();
    assert_eq!(pro["routes"], checkpoint["routes"]);
    assert_eq!(pro["summaryUsage"], checkpoint["summaryUsage"]);
    assert!(pro.get("state").is_none());
    assert_eq!(result.round_usage[..4], partial.round_usage);
    assert_eq!(result.round_usage.len(), 5);
    assert_eq!(pro["synthesisUsage"], json!(result.round_usage[4]));
    let base = endpoint.strip_suffix("/v1").unwrap();
    let status: Value = transport::client(Some(""))
        .unwrap()
        .get(format!("{base}/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["failures"], json!([]));
    assert_eq!(status["requests"], 7);
    assert_eq!(
        status["counts"],
        json!({"path":3,"path_failed":1,"summary":1,"drop":1,"synthesis":1})
    );
    for key in ["input", "output", "cached", "reasoning"] {
        assert_eq!(json!(result.usage)[key], status["usage"][key]);
    }
    child.kill().await.unwrap();
    drop(app);
    assert_eq!(profile.open().store.message(&result.id).unwrap(), result);
}

#[path = "parallel_paths/renderer.rs"]
mod renderer;
