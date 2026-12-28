use super::{CHAT, Profile, Provider, input};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use neutron_core::model::{Attachment, Message, ModelConfig, Role, Segment, Status};
use serde_json::json;
use std::time::Duration;
use tokio::time::timeout;

fn native(service: &Provider) -> ModelConfig {
    ModelConfig {
        vision: true,
        pdf: true,
        ..service.model("originals")
    }
}

fn save_media(profile: &Profile, model: &ModelConfig) {
    let studio = profile.open();
    let question = Message {
        id: "question".into(),
        topic_id: "default".into(),
        segments: vec![Segment::Text {
            text: "核对附件".into(),
        }],
        attachments: vec![
            Attachment {
                layout: None,
                name: "01.txt".into(),
                mime: "text/plain".into(),
                data: "甲行\n乙行\n".into(),
            },
            Attachment {
                layout: None,
                name: "02.png".into(),
                mime: "image/png".into(),
                data: STANDARD.encode(include_bytes!("../../../../build/icons/128x128.png")),
            },
            Attachment {
                layout: None,
                name: "03.pdf".into(),
                mime: "application/pdf".into(),
                data: STANDARD.encode(include_bytes!("../../../tests/compare/fixtures/03.pdf")),
            },
        ],
        ..Default::default()
    };
    let reply = Message {
        id: "reply".into(),
        topic_id: "default".into(),
        role: Role::Assistant,
        parent_id: Some(question.id.clone()),
        model: Some(model.clone()),
        segments: vec![Segment::Text {
            text: "三份附件".into(),
        }],
        ..Default::default()
    };
    studio.store.begin(Some(&question), &[reply]).unwrap();
}

#[tokio::test]
async fn history_conflict_rejects_the_whole_group_before_reserving_any_turn() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let both = native(&service);
    let text = service.model("text");
    let images = ModelConfig {
        vision: true,
        ..service.model("images")
    };
    profile.configure(vec![both.clone(), text.clone(), images.clone()]);
    save_media(&profile, &both);
    let mut app = profile.open();
    for (limited, file, max) in [(&text, "02.png", None), (&images, "03.pdf", Some(2))] {
        let mut follow_up = input(&both, "核对上一轮");
        follow_up.max_messages = max;
        follow_up.models.push(limited.clone());
        let reason = app.engine.chat_send(follow_up).unwrap_err();
        assert!(
            reason.contains(file) && reason.contains(&limited.name),
            "{reason}"
        );
        assert_eq!(app.store.messages("default").unwrap().len(), 2);
        assert_eq!(
            app.store
                .topic("default")
                .unwrap()
                .active_leaf_id
                .as_deref(),
            Some("reply")
        );
    }
    assert!(
        timeout(Duration::from_millis(100), service.request(CHAT))
            .await
            .is_err()
    );

    // With a one-message window the preceding exchange is outside the request.
    let mut current = input(&text, "只保留本条");
    current.max_messages = Some(1);
    app.engine.chat_send(current).unwrap();
    let req = service.request(CHAT).await;
    assert_eq!(
        req.body["messages"],
        json!([{"role":"system","content":"请验证。"},{"role":"user","content":"只保留本条"}])
    );
    req.answer("收到", 11, 0.0).await;
    app.complete().await;
}

#[tokio::test]
async fn edited_follow_up_checks_history_before_grouping_and_keeps_the_original_parent() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let both = native(&service);
    let text = service.model("text");
    profile.configure(vec![both.clone(), text.clone()]);
    save_media(&profile, &both);
    let mut app = profile.open();
    let old = app.engine.chat_send(input(&both, "原追问")).unwrap();
    service.request(CHAT).await.answer("原答", 11, 0.0).await;
    app.complete().await;
    let edited = |model: &ModelConfig| {
        let mut req = input(model, "改后追问");
        req.parent_anchor_id = Some("reply".into());
        req.fork_source_id = Some(old.question_id.clone());
        req
    };
    assert!(
        app.engine
            .chat_send(edited(&text))
            .unwrap_err()
            .contains("02.png")
    );
    let mut wrong = edited(&both);
    wrong.parent_anchor_id = None;
    assert!(app.engine.chat_send(wrong).is_err());
    assert_eq!(app.store.messages("default").unwrap().len(), 4);
    assert!(
        app.store
            .message(&old.question_id)
            .unwrap()
            .group_id
            .is_none()
    );
    assert_eq!(
        app.store.topic("default").unwrap().active_leaf_id.as_ref(),
        old.answer_ids.last()
    );
    let next = app.engine.chat_send(edited(&both)).unwrap();
    let wire = service.request(CHAT).await;
    let turns = wire.body["messages"].as_array().unwrap();
    assert_eq!(turns.len(), 4);
    assert_eq!(turns[1]["content"][3]["file"]["filename"], "03.pdf");
    assert_eq!(turns[3]["content"], "改后追问");
    wire.answer("新答", 15, 0.0).await;
    app.complete().await;
    let original = app.store.message(&old.question_id).unwrap();
    let updated = app.store.message(&next.question_id).unwrap();
    assert_eq!(updated.parent_id.as_deref(), Some("reply"));
    assert!(original.group_id.is_some());
    assert_eq!(updated.group_id, original.group_id);
    assert_eq!(app.store.messages("default").unwrap().len(), 6);
}

#[tokio::test]
async fn only_media_on_the_selected_branch_after_the_last_context_boundary_counts() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let text = service.model("text");
    profile.configure(vec![text.clone()]);
    save_media(&profile, &native(&service));
    let mut app = profile.open();
    for change in [
        json!({"role":"user","useRoot":true,"parts":[{"kind":"text","text":"另一分支"}]}),
        json!({"role":"user","parentId":"reply","parts":[],"contextBoundary":true}),
    ] {
        app.store
            .message_data(json!({"kind":"create","topicId":"default","input":change}))
            .unwrap();
        app.engine.chat_send(input(&text, "本次问题")).unwrap();
        let req = service.request(CHAT).await;
        let messages = req.body["messages"].as_array().unwrap();
        assert_eq!(
            messages.len(),
            if change["useRoot"] == true { 3 } else { 2 }
        );
        assert_eq!(messages.last().unwrap()["content"], "本次问题");
        assert!(!req.body.to_string().contains("data:image/"));
        req.answer("收到", 11, 0.0).await;
        app.complete().await;
    }
}

#[tokio::test]
async fn compaction_is_per_destination_and_does_not_hide_an_independent_provider_error() {
    let profile = Profile::new();
    let service = Provider::new().await;
    let both = native(&service);
    let narrow = ModelConfig {
        context_window: Some(1024),
        ..service.model("compact")
    };
    profile.configure(vec![both.clone(), narrow.clone()]);
    save_media(&profile, &both);
    let mut app = profile.open();
    let mut follow_up = input(&both, "下一轮");
    follow_up.models.push(narrow);
    app.engine.chat_send(follow_up).unwrap();
    let a = service.request(CHAT).await;
    let b = service.request(CHAT).await;
    let (media, text) = if a.body["model"] == "originals" {
        (a, b)
    } else {
        (b, a)
    };
    let parts = &media.body["messages"][1]["content"];
    assert_eq!(parts[1]["text"], "01.txt\n甲行\n乙行\n");
    assert_eq!(parts[2]["type"], "image_url");
    assert_eq!(parts[3]["file"]["filename"], "03.pdf");
    assert!(!text.body.to_string().contains("base64,"));
    assert_eq!(
        text.body["messages"].as_array().unwrap().last().unwrap()["content"],
        "下一轮"
    );
    text.answer("已压缩", 23, 0.0).await;
    let complete = app.complete().await;
    assert!(
        complete
            .segments
            .iter()
            .any(|s| matches!(s,Segment::Notice{text} if text.contains("已压缩")))
    );
    media.chat(json!({}), Some("content_filter"), 11, 0.0).await;
    assert_eq!(app.terminal().await.status, Status::Error);
    assert_eq!(
        app.store.message(&complete.id).unwrap().status,
        Status::Complete
    );
    assert_eq!(app.store.message("question").unwrap().attachments.len(), 3);
}
