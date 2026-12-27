use super::*;
use crate::{python::PythonScheduler, store::Store};
use serde_json::json;
use std::{path::PathBuf, sync::Arc};

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("timing-{}", id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn open(&self) -> Arc<Engine> {
        let store = Store::open(&self.0.join("timing.sqlite")).unwrap();
        Engine::new(
            Arc::new(store),
            self.0.clone(),
            PythonScheduler::default(),
            |_| {},
        )
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn seed(engine: &Engine) -> Message {
    let question = Message {
        id: id(),
        topic_id: "default".into(),
        segments: vec![Segment::Text {
            text: "5 × 5".into(),
        }],
        ..Default::default()
    };
    let answer = super::super::answer_for(
        &question,
        ModelConfig {
            tools: true,
            ..Default::default()
        },
        String::new(),
        false,
        None,
        None,
    );
    engine
        .store
        .begin(Some(&question), std::slice::from_ref(&answer))
        .unwrap();
    answer
}

#[tokio::test]
async fn measured_receipts_and_thinking_survive_stop_reopen_and_continuation() {
    let profile = Profile::new();
    let engine = profile.open();
    let mut answer = seed(&engine);
    assert!(
        engine.store.view("default").unwrap()[1]
            .get("timings")
            .is_none()
    );
    timing::begin(&mut answer, false);
    let mut first = Attempt::default();
    sleep(Duration::from_millis(8)).await;
    first
        .receive(&engine, &mut answer, Delta::Thinking("枚举".into()))
        .unwrap();
    sleep(Duration::from_millis(12)).await;
    let usage = Usage {
        input: 10,
        output: 4,
        reasoning: 3,
        ..Default::default()
    };
    first
        .receive(&engine, &mut answer, Delta::Usage(usage))
        .unwrap();
    first.finish(&mut answer, None).unwrap();
    timing::complete(&mut answer);
    answer.status = Status::Stopped;
    engine.store.save(&mut answer).unwrap();
    let prior = answer.timings.as_ref().unwrap();
    let measured = prior.rounds[0].as_ref().unwrap();
    assert!(measured.time_first_token_ms.unwrap() >= 8);
    assert!(measured.time_thinking_ms.unwrap() >= 12);
    let frozen = prior.thinking[0].duration_ms.unwrap();
    assert!(frozen >= 12);
    drop(engine);

    sleep(Duration::from_millis(65)).await;
    let engine = profile.open();
    let mut restored = engine.store.message(&answer.id).unwrap();
    assert_eq!(restored.timings.as_ref(), Some(prior));
    let resumed = Instant::now();
    timing::begin(&mut restored, true);
    restored.status = Status::Streaming;
    restored.attempt_id = id();
    let mut second = Attempt::default();
    let done = Completion {
        thinking: "全部".into(),
        text: "120".into(),
        usage,
        finish_reason: "stop".into(),
        ..Default::default()
    };
    second
        .receive(
            &engine,
            &mut restored,
            Delta::Thinking(done.thinking.clone()),
        )
        .unwrap();
    sleep(Duration::from_millis(8)).await;
    second
        .receive(&engine, &mut restored, Delta::Text(done.text.clone()))
        .unwrap();
    let after_text = restored.timings.as_ref().unwrap().thinking[0]
        .duration_ms
        .unwrap();
    assert!(after_text >= frozen + 8);
    assert!(u128::from(after_text - frozen) <= resumed.elapsed().as_millis() + 1);
    second
        .receive(&engine, &mut restored, Delta::Usage(usage))
        .unwrap();
    second.finish(&mut restored, Some(&done)).unwrap();
    restored.status = Status::Complete;
    timing::complete(&mut restored);
    engine.store.save(&mut restored).unwrap();
    let timings = restored.timings.as_ref().unwrap();
    eprintln!("timings={}", json!(timings));
    assert_eq!(timings.rounds.len(), 2);
    assert_eq!(&timings.rounds[0], &prior.rounds[0]);
    assert_eq!(timings.thinking[0].duration_ms, Some(after_text));
    assert_eq!(
        engine.store.view("default").unwrap()[1]["timings"],
        json!(timings)
    );
    let end = timings.rounds[1].as_ref().unwrap().completed_at;
    assert!(end <= timings.completed_at.unwrap());
    let rows = engine
        .store
        .usage_records(Some(end), Some(end), Some(&answer.id))
        .unwrap();
    assert_eq!(rows[0]["roundTimings"], json!(timings.rounds));
}

#[tokio::test]
async fn retry_does_not_attribute_backoff_or_an_unmetered_attempt_to_the_next_receipt() {
    let profile = Profile::new();
    let engine = profile.open();
    let mut answer = seed(&engine);
    timing::begin(&mut answer, false);
    let mut first = Attempt::default();
    first
        .receive(&engine, &mut answer, Delta::Thinking("先求界".into()))
        .unwrap();
    first.finish(&mut answer, None).unwrap();
    answer.segments.push(Segment::Notice {
        text: "重试".into(),
    });
    sleep(Duration::from_millis(50)).await;
    let restarted = Instant::now();
    let mut retry = Attempt::default();
    retry
        .receive(&engine, &mut answer, Delta::Thinking("再验证".into()))
        .unwrap();
    sleep(Duration::from_millis(8)).await;
    retry
        .receive(
            &engine,
            &mut answer,
            Delta::Usage(Usage {
                output: 3,
                ..Default::default()
            }),
        )
        .unwrap();
    retry.finish(&mut answer, None).unwrap();
    let times = answer.timings.as_ref().unwrap();
    assert_eq!(times.rounds.len(), 1);
    assert_eq!(times.thinking.len(), 2);
    let measured = times.rounds[0].as_ref().unwrap();
    assert!(measured.time_thinking_ms.unwrap() >= 8);
    assert!(u128::from(measured.time_completion_ms) <= restarted.elapsed().as_millis() + 1);
    assert!(
        u128::from(times.thinking[1].duration_ms.unwrap()) <= restarted.elapsed().as_millis() + 1
    );
}

#[tokio::test]
async fn approval_and_execution_intervals_are_not_provider_generation() {
    let profile = Profile::new();
    let engine = profile.open();
    let mut answer = seed(&engine);
    timing::begin(&mut answer, false);
    answer.rounds.push(Turn {
        calls: ["refused", "offline"]
            .map(|key| ToolCall {
                id: key.into(),
                name: "python_execute".into(),
                arguments: json!({"code":"print(120)"}),
            })
            .into(),
        ..Default::default()
    });
    let control = Arc::new(Control::default());
    let id = answer.id.clone();
    engine
        .active
        .lock()
        .unwrap()
        .insert(id.clone(), control.clone());
    let decide = async {
        for (call, allow) in [("refused", false), ("offline", true)] {
            while control.pending.lock().unwrap().is_none() {
                tokio::task::yield_now().await;
            }
            sleep(Duration::from_millis(8)).await;
            engine.decide(&id, call, allow).unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        let (result, ()) = tokio::join!(engine.finish_tools(&mut answer, &control), decide);
        result.unwrap();
    })
    .await
    .unwrap();
    let timings = answer.timings.as_ref().unwrap();
    assert_eq!(timings.spans.len(), 3);
    assert!(timings.rounds.is_empty() && timings.thinking.is_empty());
    for span in &timings.spans[..2] {
        assert_eq!(span.kind, SpanKind::ApprovalWait);
        assert!(span.completed_at.unwrap() - span.started_at >= 8);
    }
    let run = &timings.spans[2];
    assert_eq!(run.kind, SpanKind::ToolExecution);
    assert_eq!(run.tool_call_id, "offline");
    assert!(run.completed_at.is_some());
    // No worker is attached: the attempted execution must be recorded as a failure.
    assert!(matches!(
        answer.segments.last(),
        Some(Segment::Tool {
            status: ToolStatus::Failed,
            ..
        })
    ));
}

#[test]
fn resumed_legacy_reply_only_records_new_observations() {
    let mut answer: Message =
        serde_json::from_value(json!({"roundUsage":[{"output":12}]})).unwrap();
    assert!(
        serde_json::to_value(&answer)
            .unwrap()
            .get("timings")
            .is_none()
    );
    timing::begin(&mut answer, true);
    let mut clock = timing::Invocation::default();
    clock.observe(&Delta::Usage(Usage::default()), Instant::now());
    clock.record(&mut answer, 1, Instant::now());
    let timings = answer.timings.unwrap();
    assert!(timings.started_at.is_none() && timings.rounds[0].is_none());
    let round = timings.rounds[1].as_ref().unwrap();
    assert!(round.time_first_token_ms.is_none() && round.time_thinking_ms.is_none());
}
