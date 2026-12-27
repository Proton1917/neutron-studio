use super::{CHAT, Profile, Provider};
use neutron_core::{
    engine::ChatSubmission,
    model::{ModelConfig, Status},
};

fn input(model: &ModelConfig, text: &str) -> ChatSubmission {
    ChatSubmission {
        topic_id: "default".into(),
        text: text.into(),
        models: vec![model.clone()],
        system: Some("请验证。".into()),
        tool_names: Some(Vec::new()),
        ..Default::default()
    }
}

#[tokio::test]
async fn renderer_reservations_group_steers_and_reopen_with_the_same_ids() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let model = service.model("one");
    let second = service.model("two");
    profile.configure(vec![model.clone(), second.clone()]);
    let mut app = profile.open();
    let mut first = input(&model, "第一题");
    first.models.push(second);
    let batch = app.engine.chat_send(first).unwrap();
    assert_eq!(batch.answer_ids.len(), 2);
    assert_eq!(
        app.store.topic("default").unwrap().active_leaf_id.as_ref(),
        batch.answer_ids.last()
    );
    let a = service.request(CHAT).await;
    let b = service.request(CHAT).await;
    assert!(a.body.get("tools").is_none());
    let mut inserted = Vec::new();
    for text in ["插队一", "插队二"] {
        let mut request = input(&model, text);
        request.steer = true;
        let ack = app.engine.chat_send(request).unwrap();
        assert!(ack.answer_ids.is_empty());
        assert_eq!(app.store.message(&ack.question_id).unwrap().text(), text);
        inserted.push(ack.question_id);
    }
    a.answer("第一个模型", 40, 0.0).await;
    app.complete().await;
    b.answer("第二个模型", 40, 0.0).await;
    app.complete().await;
    for (i, text) in ["插队一", "插队二"].iter().enumerate() {
        let req = service.request(CHAT).await;
        let messages = req.body["messages"].as_array().unwrap();
        assert_eq!(messages.last().unwrap()["content"], *text);
        if i == 1 {
            assert_eq!(messages[messages.len() - 2]["content"], "答一");
        }
        req.answer(["答一", "答二"][i], 40, 0.0).await;
        let done = app.complete().await;
        assert_eq!(done.parent_id.as_ref(), Some(&inserted[i]));
    }
    drop(app);
    let db = profile.open().store;
    let leaf = db.topic("default").unwrap().active_leaf_id.unwrap();
    let path = db.path(&leaf).unwrap();
    assert_eq!(path.len(), 6);
    assert_eq!(path[2].id, inserted[0]);
    assert_eq!(path[4].id, inserted[1]);
    assert_eq!(path[5].text(), "答二");
}

#[tokio::test]
async fn stop_keeps_the_injected_user_message_without_running_an_implicit_request() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let model = service.model("one");
    profile.configure(vec![model.clone()]);
    let mut app = profile.open();
    let active = app.engine.chat_send(input(&model, "第一题")).unwrap();
    let _request = service.request(CHAT).await;
    let injected = app
        .engine
        .chat_send(ChatSubmission {
            steer: true,
            ..input(&model, "稍后再试")
        })
        .unwrap();
    app.engine.stop(&active.answer_ids[0]);
    let answer = app.terminal().await;
    assert_eq!(answer.status, Status::Stopped);
    assert_eq!(app.store.messages("default").unwrap().len(), 3);
    assert_eq!(
        app.store.message(&injected.question_id).unwrap().text(),
        "稍后再试"
    );
    let mut retry = input(&model, "");
    retry.question_id = Some(injected.question_id.clone());
    let resent = app.engine.chat_send(retry).unwrap();
    assert_eq!(resent.question_id, injected.question_id);
    let req = service.request(CHAT).await;
    req.answer("重试成功", 20, 0.0).await;
    assert_eq!(app.complete().await.id, resent.answer_ids[0]);
    assert_eq!(app.store.messages("default").unwrap().len(), 4);
}

#[path = "attachments.rs"]
mod attachments;

#[tokio::test]
async fn pro_publishes_live_sections_from_the_quick_model_and_reopens_one_reasoning_part() {
    use neutron_core::model::Segment;
    use serde_json::json;
    use tokio::{
        io::AsyncWriteExt,
        time::{Duration, sleep},
    };

    let profile = Profile::new();
    let primary = Provider::new().await;
    let quick = Provider::new().await;
    let mut main = primary.model(super::FLASH);
    main.effort = Some("high".into());
    let mut summary = quick.model("quick");
    summary.effort = Some("none".into());
    profile.configure(vec![main.clone(), summary.clone()]);
    let mut app = profile.open();
    let mut turn = input(&main, "每个素数都是奇数吗？");
    turn.pro = true;
    turn.pro_summary_model = Some(summary);
    let id = app.engine.chat_send(turn).unwrap().answer_ids.remove(0);
    let mut routes = vec![];
    for _ in 0..4 {
        let request = primary.request(CHAT).await;
        assert_eq!(request.body["max_tokens"], 512);
        assert_eq!(request.body["reasoning"]["effort"], "high");
        assert!(
            request.body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "submit_candidate")
        );
        routes.push(request);
    }
    routes
        .pop()
        .unwrap()
        .chat(
            json!({"reasoning":"核对素数的定义。","content":"2 是素数。"}),
            Some("stop"),
            11,
            0.0,
        )
        .await;
    let first = quick.request(CHAT).await;
    assert_eq!(first.body["model"], "quick");
    assert_eq!(first.body["reasoning"]["effort"], "none");
    assert_eq!(first.body["max_tokens"], 480);
    assert!(first.body.get("tools").is_none());
    assert_eq!(first.body["messages"].as_array().unwrap().len(), 1);
    let pending = &app.store.view("default").unwrap()[1];
    assert_eq!(pending["timings"]["thinking"], json!([]));
    assert_eq!(pending["segments"], json!([]));
    assert_eq!(pending["pro"]["thinkingTokens"]["estimated"], true);
    assert!(pending["pro"]["thinkingTokens"]["count"].as_u64().unwrap() > 0);
    assert!(!pending.to_string().contains("核对素数的定义。"));
    assert!(pending["pro"].get("summaryModel").is_none());
    first
        .answer("**定义**：素数只有两个正因数。", 17, 0.0)
        .await;
    let live = app.until(|m| !m.segments.is_empty()).await;
    assert!(live.status.is_active());
    let started = live.timings.as_ref().unwrap().thinking[0]
        .started_at
        .unwrap();
    sleep(Duration::from_millis(30)).await;
    assert!(
        matches!(&live.segments[..], [Segment::Thinking { text }] if text == "**定义**\n\n素数只有两个正因数。")
    );
    for route in routes {
        route
            .chat(
                json!({"reasoning":"核对反例是否成立。","content":"2 是偶数。"}),
                Some("stop"),
                13,
                0.0,
            )
            .await;
    }
    let next = quick.request(CHAT).await;
    let prompt = next.body["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("- 定义") && prompt.contains("核对反例是否成立。"));
    next.answer("反例：2 是偶素数。", 19, 0.0).await;
    let synthesis = primary.request(CHAT).await;
    assert_eq!(synthesis.body["model"], super::FLASH);
    assert_eq!(synthesis.body["max_tokens"], 512);
    assert_eq!(synthesis.body["reasoning"]["effort"], "high");
    let sections = "**定义**\n\n素数只有两个正因数。\n\n**反例**\n\n2 是偶素数。";
    let visible = &app.store.view("default").unwrap()[1];
    assert_eq!(
        visible["segments"],
        json!([{"kind":"thinking","text":sections}])
    );
    assert_eq!(visible["timings"]["thinking"][0]["startedAt"], started);
    let mut stream = synthesis
        .chat(json!({"content":"并非如此。"}), None, 23, 0.0)
        .await;
    let writing = app.until(|m| !m.text().is_empty()).await;
    let closed = &writing.timings.as_ref().unwrap().thinking[0];
    assert!(closed.started_at.is_none());
    assert!((30..6000).contains(&closed.duration_ms.unwrap()));
    sleep(Duration::from_millis(30)).await;
    stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await.unwrap();
    drop(stream);
    let completed = app.complete().await;
    assert_eq!(completed.usage.reasoning, 14);
    drop(app);
    let reopened = profile.open();
    let saved = &reopened.store.view("default").unwrap()[1];
    assert_eq!(saved["id"], id);
    assert_eq!(
        saved["segments"],
        json!([{"kind":"thinking","text":sections},{"kind":"text","text":"并非如此。"}])
    );
    assert_eq!(saved["pro"]["summaryUsage"]["input"], 36);
    assert_eq!(
        saved["pro"]["thinkingTokens"],
        json!({"count":10,"estimated":false})
    );
    let timing = &saved["timings"]["thinking"][0];
    assert!(timing["startedAt"].is_null());
    assert_eq!(timing["durationMs"], closed.duration_ms.unwrap());
}

#[tokio::test]
async fn unavailable_pro_summary_does_not_fall_back_or_treat_missing_receipts_as_zero() {
    use serde_json::json;

    for reported in [true, false] {
        let profile = Profile::new();
        let service = Provider::new().await;
        let main = service.model(super::FLASH);
        profile.configure(vec![main.clone()]);
        let mut app = profile.open();
        let mut turn = input(&main, "每个素数都是奇数吗？");
        turn.pro = true;
        if reported {
            turn.pro_summary_model = Some(service.model("removed"));
        }
        app.engine.chat_send(turn).unwrap();
        let mut usage = json!({"prompt_tokens":8,"completion_tokens":9});
        if reported {
            usage["completion_tokens_details"] = json!({"reasoning_tokens":0});
        }
        for _ in 0..4 {
            let req = service.request(CHAT).await;
            assert!(req.body["tools"].is_array());
            req.send(
                json!({"choices":[{"index":0,"finish_reason":"stop",
                "delta":{"reasoning":"核对素数定义。","content":"2 是偶素数。"}}],
                "usage":usage}),
                true,
            )
            .await;
        }
        let synthesis = service.request(CHAT).await;
        assert!(synthesis.body["messages"].as_array().unwrap().len() > 1);
        synthesis.answer("不成立。", 3, 0.0).await;
        let done = app.complete().await;
        assert_eq!(done.text(), "不成立。");
        assert_eq!(done.segments.len(), 1);
        assert!(done.timings.as_ref().unwrap().thinking.is_empty());
        assert_eq!(done.round_usage.len(), 5);
        assert_eq!(done.usage.reasoning, 2);
        let pro = done.pro.unwrap();
        assert_eq!(pro["summaryUsage"]["input"], 0);
        let tokens = &pro["thinkingTokens"];
        assert_eq!(tokens["estimated"], !reported);
        if reported {
            assert_eq!(tokens["count"], 2);
        } else {
            assert!(tokens["count"].as_u64().unwrap() > 2);
        }
    }
}

#[tokio::test]
async fn stopping_an_inflight_summary_keeps_its_route_and_hides_partial_content_on_resume() {
    use serde_json::json;
    use tokio::{
        io::AsyncReadExt,
        time::{Duration, timeout},
    };

    let profile = Profile::new();
    let primary = Provider::new().await;
    let quick = Provider::new().await;
    let main = primary.model(super::FLASH);
    let mut summary = quick.model("quick");
    summary.max_tokens = Some(128);
    profile.configure(vec![main.clone(), summary.clone()]);
    let mut app = profile.open();
    let mut turn = input(&main, "每个素数都是奇数吗？");
    turn.pro = true;
    turn.pro_summary_model = Some(summary);
    let id = app.engine.chat_send(turn).unwrap().answer_ids.remove(0);
    for _ in 0..4 {
        primary
            .request(CHAT)
            .await
            .chat(
                json!({"reasoning":"核对素数定义。","content":"2 是偶素数。"}),
                Some("stop"),
                8,
                0.0,
            )
            .await;
    }
    let first = quick.request(CHAT).await;
    assert_eq!(first.body["max_tokens"], 128);
    let mut pending = first
        .chat(json!({"content":"**未完成的摘要"}), None, 19, 0.0)
        .await;
    app.until(|m| m.pro.as_ref().unwrap()["summaryUsage"]["input"] == 19)
        .await;
    app.engine.stop(&id);
    let stopped = app.terminal().await;
    assert_eq!(stopped.status, Status::Stopped);
    assert!(stopped.segments.is_empty());
    assert!(stopped.timings.as_ref().unwrap().thinking.is_empty());
    assert_eq!(
        timeout(Duration::from_secs(3), pending.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    drop(app);
    let mut app = profile.open();
    app.engine.resume(&id).unwrap();
    let retry = quick.request(CHAT).await;
    assert_eq!(retry.body["model"], "quick");
    assert_eq!(retry.body["max_tokens"], 128);
    retry.answer("## 检验：2 是偶素数。", 23, 0.0).await;
    let final_answer = primary.request(CHAT).await;
    assert!(final_answer.body.get("tools").is_none());
    tokio::time::sleep(Duration::from_millis(20)).await;
    app.engine.stop(&id);
    let paused = app.terminal().await;
    let timing = &paused.timings.as_ref().unwrap().thinking[0];
    assert!(timing.started_at.is_none());
    let elapsed = timing.duration_ms.unwrap();
    assert!(elapsed >= 20);
    drop(final_answer);
    drop(app);
    let mut app = profile.open();
    app.engine.resume(&id).unwrap();
    let resumed = primary.request(CHAT).await;
    let active = app.store.message(&id).unwrap();
    let interval = &active.timings.as_ref().unwrap().thinking[0];
    assert_eq!(interval.duration_ms, Some(elapsed));
    assert!(interval.started_at.is_some());
    tokio::time::sleep(Duration::from_millis(20)).await;
    resumed.answer("不成立。", 11, 0.0).await;
    let done = app.complete().await;
    assert!(
        done.timings.as_ref().unwrap().thinking[0]
            .duration_ms
            .unwrap()
            >= elapsed + 20
    );
    assert_eq!(done.id, id);
    assert_eq!(done.round_usage.len(), 7);
    assert_eq!(done.pro.unwrap()["summaryUsage"]["input"], 42);
    assert_eq!(json!(done.segments)[0]["text"], "**检验**\n\n2 是偶素数。");
}
