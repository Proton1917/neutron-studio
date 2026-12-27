use neutron_core::{
    engine::{ChatSubmission, Engine, Reservation},
    model::{Message, MessageTimings, ModelConfig, Role, Segment, Status, Usage},
    recovery,
    store::Store,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::{Manager, State};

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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    tool_resume_blocked: bool,
    error: &'a Option<String>,
    finish_reason: &'a Option<String>,
    usage: Usage,
    round_usage: &'a [Usage],
    #[serde(skip_serializing_if = "Option::is_none")]
    timings: Option<&'a MessageTimings>,
    remaining_rounds: u32,
    pro: Option<ProView<'a>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProView<'a> {
    routes: &'a Value,
    summary_usage: &'a Value,
    synthesis_usage: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_tokens: Option<&'a Value>,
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
            tool_resume_blocked: !m.status.is_active()
                && m.status != Status::Complete
                && recovery::check_tool_resume(m).is_err(),
            error: &m.error,
            finish_reason: &m.finish_reason,
            usage: m.usage,
            round_usage: &m.round_usage,
            timings: m.timings.as_ref(),
            remaining_rounds: m.remaining_rounds,
            pro: m.pro.as_ref().map(|p| ProView {
                routes: &p["routes"],
                summary_usage: &p["summaryUsage"],
                synthesis_usage: &p["synthesisUsage"],
                thinking_tokens: p.get("thinkingTokens"),
            }),
        }
    }
}

#[tauri::command]
pub async fn messages(
    temp: State<'_, crate::Temporary>,
    store: State<'_, Arc<Store>>,
    topic_id: String,
    active_only: Option<bool>,
) -> Result<Vec<Value>, String> {
    let store = crate::store_for(&store, &temp, &topic_id).clone();
    tokio::task::spawn_blocking(move || {
        if active_only == Some(true) {
            store.live_answers(&topic_id)
        } else {
            store.view(&topic_id)
        }
    })
    .await
    .map_err(|_| "读取话题中断")?
}

fn for_answer<'a>(
    engine: &'a Arc<Engine>,
    temp: &'a crate::Temporary,
    id: &str,
) -> &'a Arc<Engine> {
    if temp.store.contains_message(id) {
        &temp.engine
    } else {
        engine
    }
}

#[derive(Serialize)]
pub struct Opened {
    #[serde(flatten)]
    reservation: Reservation,
    rows: Vec<Value>,
}

#[tauri::command]
pub async fn chat_send(
    store: State<'_, Arc<Store>>,
    engine: State<'_, Arc<Engine>>,
    temp: State<'_, crate::Temporary>,
    input: ChatSubmission,
) -> Result<Opened, String> {
    let (engine, store) = if temp.owns(&input.topic_id) {
        (&temp.engine, &temp.store)
    } else {
        (engine.inner(), store.inner())
    };
    let reservation = engine.chat_send(input)?;
    let rows = store.reservation_view(&reservation.question_id, &reservation.answer_ids)?;
    Ok(Opened { reservation, rows })
}

#[tauri::command]
pub async fn estimate_context(
    topic_id: String,
    anchor_id: String,
    fills_anchor: bool,
    max_messages: Option<usize>,
    model_id: Option<String>,
    app: tauri::AppHandle,
) -> Result<Option<u64>, String> {
    let store = app.state::<Arc<Store>>();
    let temp = app.state::<crate::Temporary>();
    let db = crate::store_for(&store, &temp, &topic_id).clone();
    let dir = crate::data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        let topic = db.topic(&topic_id)?;
        if !db.message_in_topic(&anchor_id, &topic_id)? {
            return Ok(None);
        }
        let settings = neutron_core::settings::load(&dir)?;
        let selected = model_id.as_deref().unwrap_or(&settings.default_model);
        let suffix = format!("/{selected}");
        let model = settings
            .models
            .iter()
            .find(|m| m.id == selected || m.id.ends_with(&suffix))
            .or_else(|| {
                settings
                    .models
                    .iter()
                    .find(|m| m.id == settings.default_model)
            })
            .ok_or("没有可用的模型")?;
        let limit = max_messages
            .filter(|&n| n > 0)
            .map(|n| if fills_anchor { n } else { n - 1 });
        let turns = db.history_window(&anchor_id, model, limit, false)?;
        let prompt = db.assistant(&topic.assistant_id)?.prompt;
        Ok(Some(
            recovery::estimate_turns(&turns, model.protocol) + recovery::count_tokens(&prompt),
        ))
    })
    .await
    .map_err(|_| "估算上下文中断")?
}

#[tauri::command]
pub async fn resume(
    temp: State<'_, crate::Temporary>,
    engine: State<'_, Arc<Engine>>,
    message_id: String,
) -> Result<(), String> {
    for_answer(&engine, &temp, &message_id).resume(&message_id)
}

#[tauri::command]
pub fn stop(temp: State<'_, crate::Temporary>, engine: State<'_, Arc<Engine>>, message_id: String) {
    for_answer(&engine, &temp, &message_id).stop(&message_id)
}

#[tauri::command]
pub fn approve(
    temp: State<'_, crate::Temporary>,
    engine: State<'_, Arc<Engine>>,
    message_id: String,
    call_id: String,
    allow: bool,
    reason: Option<String>,
    updated_input: Option<Value>,
) -> Result<(), String> {
    for_answer(&engine, &temp, &message_id).respond(
        &message_id,
        &call_id,
        allow,
        reason,
        updated_input,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_history_is_not_part_of_frontend_events() {
        let mut message = Message {
            system: "private system".into(),
            pro: Some(serde_json::json!({
                "state":{"secret":"private pro"}, "routes":[{"id":"A"}],
                "summaryModel":{"endpoint":"private route"},
                "thinkingTokens":{"count":123,"estimated":true}
            })),
            ..Default::default()
        };
        message.rounds.push(neutron_core::model::Turn {
            raw: Value::String("opaque".into()),
            ..Default::default()
        });
        let projection = serde_json::to_value(Update::from(&message)).unwrap();
        assert!(projection.get("rounds").is_none() && projection.get("system").is_none());
        assert!(projection.get("timings").is_none());
        assert!(projection["pro"].get("state").is_none());
        assert!(projection["pro"].get("summaryModel").is_none());
        assert_eq!(projection["pro"]["thinkingTokens"]["count"], 123);
        assert_eq!(projection["pro"]["routes"][0]["id"], "A");
    }
}
