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
