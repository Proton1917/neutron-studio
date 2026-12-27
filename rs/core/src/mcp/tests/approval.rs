use super::*;
use crate::{
    engine::{Choice, Engine, Submission},
    model::{Message, ModelConfig, Segment, Status, ToolStatus},
    settings::{self, Settings},
    store::Store,
};
use std::{fs, path::PathBuf, sync::Arc};

const MODEL_SERVICE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/loopback/server.py");

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn chat_approval_controls_execution_and_durable_results() {
    let profile = Profile(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context")
            .join(format!("mcp-{}", Uuid::new_v4())),
    );
    let dir = &profile.0;
    fs::create_dir(dir).unwrap();
    let (mut provider, info) = loopback_service(&[MODEL_SERVICE, "serve", "--port", "0"]).await;
    let info: Value = serde_json::from_str(&info).unwrap();
    let endpoint = info["endpoint"].as_str().unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    let base = endpoint.strip_suffix("/v1").unwrap();
    let direct = crate::transport::client(Some("")).unwrap();
    let (mut mcp, server) = http_server().await;
    let model = ModelConfig {
        id: "fixture".into(),
        name: "回环测试".into(),
        model: "rs-fast".into(),
        endpoint: endpoint.into(),
        tools: true,
        max_tool_rounds: 4,
        ..Default::default()
    };
    settings::save(
        dir,
        &Settings {
            default_model: model.id.clone(),
            models: vec![model],
            proxy: Some(String::new()),
        },
    )
    .unwrap();

    let path = dir.join("isolated.sqlite");
    let store = Arc::new(Store::open(&path).unwrap());
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let engine = Engine::new(store.clone(), dir.clone(), Default::default(), move |m| {
        tx.send(m.clone()).unwrap();
    });
    let mut finished = Vec::new();
    for (scenario, decision, expected, tool_status, count) in [
        ("mcp", None, Status::Stopped, ToolStatus::Pending, 0),
        (
            "mcp-refuse",
            Some(false),
            Status::Complete,
            ToolStatus::Rejected,
            0,
        ),
        ("mcp", Some(true), Status::Complete, ToolStatus::Success, 1),
        (
            "mcp-slow",
            Some(true),
            Status::Error,
            ToolStatus::Uncertain,
            2,
        ),
        (
            "mcp-slow",
            Some(true),
            Status::Stopped,
            ToolStatus::Uncertain,
            3,
        ),
    ] {
        // Only the intentional timeout uses a one-second deadline. Keep the independent counter reads on the normal server.
        let mut configured = server.clone();
        if expected == Status::Error {
            configured.config.timeout_secs = 1;
        }
        save(dir, &[configured]).unwrap();
        direct
            .post(format!("{base}/control"))
            .json(&json!({"scenario":scenario}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let topic = store.create_assistant_with_topic("数学家", "").unwrap();
        engine
            .send(Submission {
                topic_id: topic.id,
                text: "求 108 和 72 的最大公约数。".into(),
                attachments: vec![],
                models: vec![Choice {
                    id: "fixture".into(),
                    effort: None,
                }],
                pro: false,
                edit_id: None,
            })
            .unwrap();
        let answer = timeout(Duration::from_secs(8), async {
            loop {
                let message = events.recv().await.unwrap();
                if message.status == Status::Approval {
                    let call = &message.rounds.last().unwrap().calls[0];
                    assert_eq!(call.name, server.tools[0].alias);
                    assert_eq!(call.arguments["a"], 108);
                    assert_eq!(call.arguments["b"], 72);
                    assert!(engine.decide(&message.id, "stale", true).is_err());
                    if let Some(approved) = decision {
                        engine.decide(&message.id, &call.id, approved).unwrap();
                    } else {
                        engine.stop(&message.id);
                    }
                }
                if expected == Status::Stopped
                    && message.status == Status::Running
                    && message.segments.iter().any(|s| {
                        matches!(
                            s,
                            Segment::Tool {
                                progress: Some(_),
                                ..
                            }
                        )
                    })
                {
                    engine.stop(&message.id);
                }
                if !message.status.is_active() {
                    break message;
                }
            }
        })
        .await
        .unwrap();
        let status: Value = direct
            .get(format!("{base}/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            answer.status,
            expected,
            "scenario={scenario} decision={decision:?} error={:?} checks={} results={:?}",
            answer.error,
            status["failures"],
            answer.rounds.first().map(|turn| &turn.results)
        );
        let original = &answer.rounds[0].calls[0];
        assert!(engine.decide(&answer.id, &original.id, true).is_err());
        assert!(
            answer.segments.iter().any(|s| matches!(s, Segment::Tool {
            status, approved, call, ..
        } if *status == tool_status && *approved == decision && call == original)),
            "scenario={scenario} expected={tool_status:?} actual={:?} decision={decision:?} error={:?}",
            answer.segments,
            answer.error
        );
        if expected == Status::Complete {
            let result = &answer.rounds[0].results[0];
            assert_eq!(result.id, original.id);
            assert_eq!(result.name, original.name);
            assert!(!answer.text().is_empty());
            if tool_status == ToolStatus::Success {
                assert_eq!(result.content, "36");
            }
        }
        if tool_status == ToolStatus::Uncertain {
            assert!(engine.resume(&answer.id).is_err());
            assert_eq!(counters(&server).await["cancelled"], count - 1);
        }
        assert_eq!(counters(&server).await["calls"], count);
        assert_eq!(status["failures"], json!([]));
        assert_eq!(
            status["requests"],
            if expected == Status::Complete { 2 } else { 1 }
        );
        finished.push(answer);
    }
    provider.kill().await.unwrap();
    mcp.kill().await.unwrap();
    drop(engine);
    drop(store);
    let reopened = Store::open(&path).unwrap();
    for answer in finished {
        let stored = reopened.message(&answer.id).unwrap();
        assert_eq!(stored.segments, answer.segments);
        assert_eq!(stored.rounds, answer.rounds);
    }
}
