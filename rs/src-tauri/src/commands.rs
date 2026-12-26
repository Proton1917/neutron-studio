use neutron_core::{
    engine::{Engine, Submission},
    model::{Message, ModelConfig, Role, Segment, Status, Usage},
    recovery,
    store::Store,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::State;

// Stream updates never include private provider transcripts, raw tool history or the Pro coordinator.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update<'a> {
    id: &'a str,
    topic_id: &'a str,
    parent_id: &'a Option<String>,
    role: Role,
    created_at: i64,
    revision: u64,
    attempt_id: &'a str,
    sequence: u64,
    group_id: &'a Option<String>,
    model: &'a Option<ModelConfig>,
    segments: &'a [Segment],
    attachments: [(); 0],
    status: Status,
    error: &'a Option<String>,
    finish_reason: &'a Option<String>,
    usage: Usage,
    round_usage: &'a [Usage],
    remaining_rounds: u32,
    pro: Option<ProView<'a>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProView<'a> {
    routes: &'a Value,
    summary_usage: &'a Value,
    synthesis_usage: &'a Value,
}

impl<'a> From<&'a Message> for Update<'a> {
    fn from(m: &'a Message) -> Self {
        Self {
            id: &m.id,
            topic_id: &m.topic_id,
            parent_id: &m.parent_id,
            role: m.role,
            created_at: m.created_at,
            revision: m.revision,
            attempt_id: &m.attempt_id,
            sequence: m.sequence,
            group_id: &m.group_id,
            model: &m.model,
            segments: &m.segments,
            attachments: [],
            status: m.status,
            error: &m.error,
            finish_reason: &m.finish_reason,
            usage: m.usage,
            round_usage: &m.round_usage,
            remaining_rounds: m.remaining_rounds,
            pro: m.pro.as_ref().map(|p| ProView {
                routes: &p["routes"],
                summary_usage: &p["summaryUsage"],
                synthesis_usage: &p["synthesisUsage"],
            }),
        }
    }
}

#[tauri::command]
pub async fn messages(
    store: State<'_, Arc<Store>>,
    topic_id: String,
) -> Result<Vec<Value>, String> {
    let store = store.inner().clone();
    tokio::task::spawn_blocking(move || store.view(&topic_id))
        .await
        .map_err(|_| "读取话题中断")?
}

#[tauri::command]
pub async fn image(
    store: State<'_, Arc<Store>>,
    message_id: String,
    index: usize,
) -> Result<String, String> {
    let store = store.inner().clone();
    tokio::task::spawn_blocking(move || store.image(&message_id, index))
        .await
        .map_err(|_| "读取图片中断")?
}

#[tauri::command]
pub async fn send(engine: State<'_, Arc<Engine>>, input: Submission) -> Result<(), String> {
    engine.send(input)
}

#[tauri::command]
pub async fn regenerate(engine: State<'_, Arc<Engine>>, message_id: String) -> Result<(), String> {
    engine.regenerate(&message_id)
}

#[tauri::command]
pub async fn resume(engine: State<'_, Arc<Engine>>, message_id: String) -> Result<(), String> {
    engine.resume(&message_id)
}

#[tauri::command]
pub fn stop(engine: State<'_, Arc<Engine>>, message_id: String) {
    engine.stop(&message_id)
}

#[tauri::command]
pub fn approve(
    engine: State<'_, Arc<Engine>>,
    message_id: String,
    call_id: String,
    allow: bool,
) -> Result<(), String> {
    engine.decide(&message_id, &call_id, allow)
}

#[tauri::command]
pub async fn delete_message(
    store: State<'_, Arc<Store>>,
    message_id: String,
) -> Result<(), String> {
    store.delete_message(&message_id)
}

#[tauri::command]
pub async fn token_count(text: String) -> Result<u64, String> {
    tokio::task::spawn_blocking(move || recovery::count_tokens(&text))
        .await
        .map_err(|_| "无法统计 Token".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_history_is_not_part_of_frontend_events() {
        let mut message = Message {
            system: "private system".into(),
            pro: Some(serde_json::json!({"state":{"secret":"private pro"},"routes":[{"id":"A"}]})),
            ..Default::default()
        };
        message.rounds.push(neutron_core::model::Turn {
            raw: Value::String("opaque".into()),
            ..Default::default()
        });
        let projection = serde_json::to_value(Update::from(&message)).unwrap();
        assert!(projection.get("rounds").is_none() && projection.get("system").is_none());
        assert!(projection["pro"].get("state").is_none());
        assert_eq!(projection["pro"]["routes"][0]["id"], "A");
    }
}
