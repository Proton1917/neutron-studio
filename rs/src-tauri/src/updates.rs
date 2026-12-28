//! Append-only text updates between two checkpoints. A route, tool or status change starts a full frame.
use crate::commands::Update;
use neutron_core::model::{Message, Segment, Status, Usage};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
pub struct Feed(Mutex<HashMap<String, Cursor>>);

struct Cursor {
    attempt: String,
    sequence: u64,
    parts: usize,
    bytes: usize,
    thinking: bool,
    thought_started_at: Option<i64>,
    usage: Usage,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Append<'a> {
    id: &'a str,
    topic_id: &'a str,
    attempt_id: &'a str,
    previous: u64,
    sequence: u64,
    revision: u64,
    delta: &'a str,
}

impl Feed {
    fn append<'a>(&self, m: &'a Message) -> Option<Append<'a>> {
        let mut seen = self.0.lock().unwrap();
        let last = seen.remove(&m.id);
        if m.status != Status::Streaming || m.pro.is_some() {
            return None;
        }
        let (text, thinking) = match m.segments.last()? {
            Segment::Text { text } => (text, false),
            Segment::Thinking { text } => (text, true),
            _ => return None,
        };
        let thought_started_at = m
            .timings
            .as_ref()
            .and_then(|t| t.thinking.last()?.started_at);
        let can_append = last.as_ref().is_some_and(|prev| {
            prev.attempt == m.attempt_id
                && prev.parts == m.segments.len()
                && prev.thinking == thinking
                && prev.thought_started_at == thought_started_at
                && prev.usage == m.usage
                && prev.bytes < text.len()
                && prev.sequence < m.sequence
        });
        seen.insert(
            m.id.clone(),
            Cursor {
                attempt: m.attempt_id.clone(),
                sequence: m.sequence,
                parts: m.segments.len(),
                bytes: text.len(),
                thinking,
                thought_started_at,
                usage: m.usage,
            },
        );
        if !can_append {
            return None;
        }
        let prev = last?;
        Some(Append {
            id: &m.id,
            topic_id: &m.topic_id,
            attempt_id: &m.attempt_id,
            previous: prev.sequence,
            sequence: m.sequence,
            revision: m.revision,
            delta: text.get(prev.bytes..)?,
        })
    }

    pub fn publish(&self, app: &AppHandle, message: &Message) {
        self.send(app, message, "main");
    }

    pub fn publish_temporary(&self, app: &AppHandle, message: &Message) {
        // Cancellation can finish after a discarded draft has lost its window.
        if let Some(owner) = app.state::<crate::quick::Quick>().owner(&message.topic_id) {
            self.send(app, message, owner);
        } else {
            self.0.lock().unwrap().remove(&message.id);
        }
    }

    fn send(&self, app: &AppHandle, message: &Message, target: &str) {
        let result = match self.append(message) {
            Some(tail) => app.emit_to(target, "answer", tail),
            None => app.emit_to(target, "answer", Update::from(message)),
        };
        if result.is_err() {
            self.0.lock().unwrap().remove(&message.id);
        }
    }
}

#[tauri::command]
pub fn resync_answer(feed: State<'_, Arc<Feed>>, message_id: String) {
    feed.0.lock().unwrap().remove(&message_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resumed_thinking_sends_the_new_start_even_when_text_is_appended() {
        let wire = Feed::default();
        let mut m = Message {
            id: "a".into(),
            status: Status::Streaming,
            segments: vec![Segment::Thinking {
                text: "第一段".into(),
            }],
            timings: Some(Default::default()),
            ..Default::default()
        };
        assert!(wire.append(&m).is_none());
        m.timings
            .as_mut()
            .unwrap()
            .thinking
            .push(neutron_core::model::ThoughtTiming {
                started_at: Some(1700000000100),
                duration_ms: Some(1250),
            });
        m.sequence += 1;
        m.segments[0] = Segment::Thinking {
            text: "第一段，继续".into(),
        };
        assert!(wire.append(&m).is_none());
        let frame = serde_json::to_value(Update::from(&m)).unwrap();
        assert_eq!(
            frame["timings"]["thinking"][0]["startedAt"],
            1700000000100i64
        );
    }

    #[test]
    fn text_is_incremental_and_never_crosses_tools_attempts_or_terminal_states() {
        let wire = Feed::default();
        let mut m = Message {
            id: "a".into(),
            attempt_id: "first".into(),
            status: Status::Streaming,
            segments: vec![Segment::Text { text: "新".into() }],
            ..Default::default()
        };
        assert!(wire.append(&m).is_none());
        let mut full = 0;
        let mut sent = 0;
        let mut reconstructed = String::from("新");
        for i in 1..=180 {
            let Segment::Text { text } = &mut m.segments[0] else {
                unreachable!()
            };
            text.push_str(&"公式 \\(x=7\\) 🌏".repeat(64));
            m.sequence += 3;
            let delta = wire.append(&m).unwrap();
            assert_eq!(delta.previous, (i - 1) * 3);
            reconstructed.push_str(delta.delta);
            sent += serde_json::to_vec(&delta).unwrap().len();
            full += serde_json::to_vec(&Update::from(&m)).unwrap().len();
        }
        assert_eq!(m.text(), reconstructed);
        eprintln!("180 updates, full {full} bytes, sent {sent} bytes");
        assert!(sent * 40 < full);
        m.segments.push(Segment::Notice {
            text: "切换".into(),
        });
        assert!(wire.append(&m).is_none());
        m.segments.push(Segment::Thinking {
            text: "推理".into(),
        });
        assert!(wire.append(&m).is_none());
        m.attempt_id = "second".into();
        m.sequence += 1;
        assert!(wire.append(&m).is_none());
        m.status = Status::Complete;
        assert!(wire.append(&m).is_none());
        assert!(wire.0.lock().unwrap().is_empty());
    }
}
