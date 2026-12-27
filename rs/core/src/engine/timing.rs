//! Wall timestamps position events in the UI. Provider durations use the monotonic clock.
use super::now;
use crate::model::{
    Delta, Message, MessageTimings, RoundTiming, Segment, SpanKind, ToolCall, ToolTiming,
};
use std::time::Duration;
use tokio::time::Instant;

fn millis(duration: Duration) -> u64 {
    (duration.as_secs_f64() * 1000.0).round() as u64
}

pub(super) fn begin(message: &mut Message, continuation: bool) {
    let timings = message.timings.get_or_insert_with(|| MessageTimings {
        // A resumed legacy reply has no measured start time.
        started_at: (!continuation).then(now),
        ..Default::default()
    });
    timings.completed_at = None;
    // Unfinished intervals cannot include time while the application was closed.
    timings.spans.retain(|span| span.completed_at.is_some());
    for thought in &mut timings.thinking {
        thought.started_at = None;
    }
}

pub(super) fn complete(message: &mut Message) {
    if let Some(timings) = &mut message.timings {
        timings.completed_at = Some(now());
    }
}

pub(crate) struct Invocation {
    started: Instant,
    first_token: Option<Instant>,
    reasoning: Option<Instant>,
    thought_duration: Option<Duration>,
}

impl Default for Invocation {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            first_token: None,
            reasoning: None,
            thought_duration: None,
        }
    }
}

impl Invocation {
    pub(crate) fn observe(&mut self, delta: &Delta, at: Instant) {
        match delta {
            Delta::Usage(_) => return,
            Delta::Text(text) | Delta::Thinking(text) if text.is_empty() => return,
            Delta::Thinking(_) => {
                self.reasoning.get_or_insert(at);
            }
            Delta::Tool { .. } | Delta::Text(_) => {
                if let Some(start) = self.reasoning.take() {
                    *self.thought_duration.get_or_insert(Duration::ZERO) += at - start;
                }
            }
        }
        self.first_token.get_or_insert(at);
    }

    pub(crate) fn record(&self, message: &mut Message, index: usize, end: Instant) {
        let Some(timings) = &mut message.timings else {
            return;
        };
        let completion = millis(end - self.started);
        let mut thinking = self.thought_duration;
        if let Some(start) = self.reasoning {
            *thinking.get_or_insert(Duration::ZERO) += end - start;
        }
        if timings.rounds.len() <= index {
            timings.rounds.resize(index + 1, None);
        }
        timings.rounds[index] = Some(RoundTiming {
            // A Pro result may have waited in the event queue before this receipt was assigned.
            completed_at: now() - end.elapsed().as_millis() as i64,
            time_completion_ms: completion,
            time_first_token_ms: self.first_token.map(|first| millis(first - self.started)),
            time_thinking_ms: thinking.map(millis),
        });
    }
}

// Public reasoning may span several invocations or contain a Pro summary instead of private reasoning.
#[derive(Default)]
pub(crate) struct Thought(Option<(usize, Instant)>);

impl Thought {
    pub(crate) fn start(&mut self, message: &mut Message) {
        if self.0.is_some() {
            return;
        }
        let Some(timings) = &mut message.timings else {
            return;
        };
        let count = message
            .segments
            .iter()
            .filter(|s| matches!(s, Segment::Thinking { .. }))
            .count();
        if count == 0 {
            return;
        }
        timings.thinking.resize_with(count, Default::default);
        timings.thinking[count - 1].started_at = Some(now());
        self.0 = Some((count - 1, Instant::now()));
    }

    pub(crate) fn stop(&mut self, message: &mut Message) {
        if let Some((index, start)) = self.0.take()
            && let Some(timings) = &mut message.timings
        {
            let thought = &mut timings.thinking[index];
            *thought.duration_ms.get_or_insert(0) += millis(start.elapsed());
            thought.started_at = None;
        }
    }
}

pub(super) fn start_tool(message: &mut Message, call: &ToolCall, kind: SpanKind) {
    if let Some(timings) = &mut message.timings {
        timings.spans.push(ToolTiming {
            kind,
            tool_call_id: call.id.clone(),
            tool_name: call.name.clone(),
            started_at: now(),
            completed_at: None,
        });
    }
}

pub(super) fn end_tool(message: &mut Message) {
    if let Some(span) = message
        .timings
        .as_mut()
        .and_then(|timings| timings.spans.last_mut())
    {
        span.completed_at = Some(now());
    }
}
