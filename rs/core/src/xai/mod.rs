//! Grok's native Responses API reuses the Responses event grammar.
use crate::model::{Completion, Delta, Request, Usage, WireRequest};
use crate::{responses, transport::SseFrame};
use serde_json::{Value, json};

pub struct Decoder(responses::Decoder);

impl Decoder {
    pub fn new(req: &Request) -> Self {
        Self(responses::Decoder::new(req).with_usage(usage))
    }

    pub fn push(&mut self, frame: SseFrame) -> Result<Vec<Delta>, String> {
        self.0.push(frame)
    }

    pub(crate) fn load_message(&mut self, body: Value) -> Result<Vec<Delta>, String> {
        self.0.load_message(body)
    }

    pub(crate) fn take_error_usage(&mut self) -> Option<Usage> {
        self.0.take_error_usage()
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.0.is_terminal()
    }

    pub fn finish(self) -> Result<Completion, String> {
        self.0.finish()
    }
}

fn usage(v: &Value) -> Usage {
    // xAI's REST reference also documents the legacy prompt/completion spelling.
    let input = v["input_tokens"]
        .as_u64()
        .or_else(|| v["prompt_tokens"].as_u64())
        .unwrap_or_default();
    let output = v["output_tokens"]
        .as_u64()
        .or_else(|| v["completion_tokens"].as_u64())
        .unwrap_or_default();
    let reasoning = v["output_tokens_details"]["reasoning_tokens"]
        .as_u64()
        .or_else(|| v["completion_tokens_details"]["reasoning_tokens"].as_u64())
        .unwrap_or_default();
    // xAI's streaming and REST examples differ on whether output already includes reasoning.
    let inclusive = v["total_tokens"]
        .as_u64()
        .is_some_and(|total| total.checked_sub(input) == Some(output) && output >= reasoning);
    Usage {
        input,
        output: if inclusive {
            output
        } else {
            output.saturating_add(reasoning)
        },
        reasoning,
        cached: v["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| v["prompt_tokens_details"]["cached_tokens"].as_u64())
            .unwrap_or_default(),
        cache_written: None,
        cost: v["cost_in_usd_ticks"]
            .as_f64()
            .map(|ticks| ticks / 10_000_000_000.0)
            .or_else(|| v["cost_in_nano_usd"].as_f64().map(|n| n / 1_000_000_000.0)),
    }
}

pub fn build(req: &Request, key: &str) -> Result<WireRequest, String> {
    for turn in &req.turns {
        crate::attachments::validate_model(&req.model, &turn.attachments)?;
    }
    let mut wire = responses::build(req, key)?;
    // Keep the encrypted items for stateless replay, without requesting a server-side session.
    wire.body["include"] = json!(["reasoning.encrypted_content"]);
    if let Some(reasoning) = wire
        .body
        .get_mut("reasoning")
        .and_then(Value::as_object_mut)
    {
        reasoning.remove("summary");
        if reasoning.get("effort").is_some_and(|e| e == "auto") {
            reasoning.insert("effort".into(), json!("medium"));
        }
    }
    Ok(wire)
}

#[cfg(test)]
mod tests;
