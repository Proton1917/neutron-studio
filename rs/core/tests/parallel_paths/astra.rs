use super::{CHAT, Profile, Provider};
use neutron_core::model::{Protocol, Segment, Status, ToolStatus};
use serde_json::{Value, json};

const NATIVE: &str = "gpt-6.3-astra";
const ROUTED: &str = "openai/gpt-6.3-astra";

fn persistent(body: &Value, model: &str) {
    assert_eq!(body["model"], model);
    assert_eq!(body["store"], false);
    assert!(body.get("effort").is_none() && body.get("pro").is_none());
    assert_eq!(
        body["reasoning"],
        json!({"experimental":{"persistent":{"deadline":"24h"}},"summary":"auto"})
    );
    assert_eq!(body["max_output_tokens"], 512);
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "clock")
    );
}

#[tokio::test]
async fn astra_persists_each_clock_and_tool_decision_when_sibling_ids_collide() {
    let profile = Profile::new();
    let provider = Provider::new().await;
    let mut native = provider.model(NATIVE);
    native.protocol = Protocol::Responses;
    let mut routed = provider.model(ROUTED);
    routed.provider = Some(json!({"allow_fallbacks":false}));
    // A normal tool loop would compact or reject this request on its second turn.
    for config in [&mut native, &mut routed] {
        config.retries = 2;
        config.context_window = Some(1024);
    }
    profile.configure(vec![native, routed]);
    let mut app = profile.open();
    let question = "计算 2 + 2，说明推导过程。".repeat(64);
    assert!(app.submit(&question, &[NATIVE], true, Some("pro")).is_err());
    app.submit(&question, &[NATIVE, ROUTED], false, Some("pro"))
        .unwrap();

    let mut requests = [
        provider.request("responses").await,
        provider.request("responses").await,
    ];
    requests.sort_by(|a, b| a.body["model"].as_str().cmp(&b.body["model"].as_str()));
    let mut approvals = Vec::new();
    for (req, name) in requests.into_iter().zip([NATIVE, ROUTED]) {
        persistent(&req.body, name);
        assert_eq!(
            req.body["provider"]["allow_fallbacks"],
            if name == ROUTED {
                Value::Bool(false)
            } else {
                Value::Null
            }
        );
        assert_eq!(req.body["input"][0]["content"][0]["text"], question);
        let output = json!([
            {"type":"reasoning_deadline","deadline":"2099-01-01T00:00:00Z"},
            {"type":"clock_call","call_id":"clock-1"},
            {"type":"clock_call_output","call_id":"clock-1","output":"2098-12-31T00:00:00Z"},
            {"type":"reasoning","encrypted_content":format!("private-{name}")},
            {"type":"function_call","name":"python_execute","call_id":"same-id","arguments":"{\"code\":\"print(2+2)\"}"}
        ]);

        let first = req.body.clone();
        req.send(
            json!({"type":"response.completed","response":{"status":"completed","output":output,
            "usage":{"input_tokens":720,"output_tokens":20,"cost":0.125}}}),
            false,
        )
        .await;
        let pending = app.until(|m| m.status == Status::Approval).await;
        assert!(pending.pro.is_none());
        assert_eq!(pending.model.as_ref().unwrap().model, first["model"]);
        approvals.push((pending, first, output));
    }
    let (wait, _, _) = &approvals[1];
    app.engine.stop(&wait.id);
    let stopped = app.terminal().await;
    assert_eq!(stopped.id, wait.id);
    assert_eq!(stopped.status, Status::Stopped);
    assert!(app.engine.decide(&wait.id, "same-id", true).is_err());

    for (i, (pending, first, output)) in approvals.into_iter().enumerate() {
        if i == 1 {
            app.engine.resume(&pending.id).unwrap();
            let again = app.until(|m| m.status == Status::Approval).await;
            assert_eq!(again.id, pending.id);
            assert_ne!(again.attempt_id, pending.attempt_id);
        }
        app.engine.decide(&pending.id, "same-id", false).unwrap();
        let req = provider.request("responses").await;
        let name = first["model"].as_str().unwrap();
        persistent(&req.body, name);
        assert_eq!(req.body["tools"], first["tools"]);
        let input = req.body["input"].as_array().unwrap();
        assert_eq!(input[0], first["input"][0]);
        assert_eq!(&input[1..6], output.as_array().unwrap());
        assert_eq!(input[6]["call_id"], "same-id");
        assert!(input[6]["output"].as_str().unwrap().contains("拒绝"));
        let mut expected = req.body.clone();
        expected["input"].as_array_mut().unwrap().push(json!({
            "type":"configuration_update", "reasoning":{"experimental":{"persistent":{"deadline":"24h"}}}
        }));
        req.send(
            json!({"type":"response.failed","response":{"status":"failed",
            "error":{"code":"reasoning_deadline_exceeded"},
            "usage":{"input_tokens":760,"output_tokens":8,"cost":0.0625}}}),
            false,
        )
        .await;
        let expired = app.terminal().await;
        assert_eq!(expired.id, pending.id);
        assert_eq!(expired.status, Status::Interrupted);
        assert_eq!(
            expired.finish_reason.as_deref(),
            Some("reasoning_deadline_exceeded")
        );
        assert_eq!(expired.usage.input, 1480);
        assert_eq!(expired.remaining_rounds, 0);
        drop(app);

        // A saved continuation still belongs to the original provider after preferences change.
        profile.configure(vec![provider.model("rs-fast")]);
        app = profile.open();
        app.engine.resume(&pending.id).unwrap();
        let resume = provider.request("responses").await;
        assert_eq!(resume.body, expected);
        let answer = format!("第 {} 种算法得 $4$。", i + 1);
        resume
            .send(
                json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"reasoning_deadline","deadline":"2099-01-02T00:00:00Z"},
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":answer}]}
        ], "usage":{"input_tokens":780, "output_tokens":14,"cost":0.25}}}),
                false,
            )
            .await;
        let result = app.complete().await;
        assert_eq!(result.text(), answer);
        assert_eq!(result.id, pending.id);
        assert_eq!(result.usage.input, 2260);
        assert_eq!(result.usage.cost, Some(0.4375));
        assert_eq!(result.round_usage.len(), 3);
        assert!(result.segments.iter().any(|s| matches!(
            s,
            Segment::Tool {
                status: ToolStatus::Rejected,
                approved: Some(false),
                ..
            }
        )));
        app.store.select_branch("default", &result.id).unwrap();
    }
    drop(app);
    let mut app = profile.open();
    app.submit("复核。", &["rs-fast"], false, None).unwrap();
    let next = provider.request(CHAT).await;
    let visible = next.body["messages"].to_string();
    assert!(visible.contains("第 2 种算法") && !visible.contains("第 1 种算法"));
    assert!(visible.contains("same-id") && visible.contains("拒绝"));
    for field in [
        "private-",
        "clock-1",
        "reasoning_deadline",
        "configuration_update",
    ] {
        assert!(!visible.contains(field));
    }
    next.answer("结果正确。", 60, 0.125).await;
    app.complete().await;
}
