//! Rebuild the provider view of a committed branch without editing its stored messages.

mod tokenx;
pub(crate) use tokenx::estimate_tokenx;

/// OpenAI-compatible BPE. Other dialects use the legacy tokenx estimator locally.
/// Provider-reported usage stays authoritative for billing.
pub fn count_tokens(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        bpe_openai::o200k_base().count(text) as u64
    }
}

mod context;
use crate::{
    model::{
        Completion, Message, ModelConfig, Role, Segment, Status, ToolCall, ToolResult, ToolStatus,
        Turn,
    },
    provider::route,
    responses::is_persistent,
};
pub(crate) use context::compact_pro;
pub use context::{compact, estimate_turns};
use std::{collections::HashMap, time::Duration};

const CONTINUE: &str = "Continue the interrupted answer exactly where it ended. Output only the remaining text. Keep the same language and formatting. Use the existing tool results.";

/// For retryable transport failures only. The caller also monitors cancellation during backoff.
pub fn retry_delay(model: &ModelConfig, retries: u32, cancelled: bool) -> Option<Duration> {
    if cancelled || is_persistent(model) || retries >= model.retries {
        return None;
    }
    Some(Duration::from_secs((1u64 << retries.min(6)).min(60)))
}

/// Validate the next unpaired call before starting a new attempt or offering it in the UI.
pub fn check_tool_resume(answer: &Message) -> Result<(), String> {
    if answer.segments.iter().any(|s| {
        matches!(
            s,
            Segment::Tool {
                status: ToolStatus::Running | ToolStatus::Uncertain,
                ..
            }
        )
    }) {
        return Err("上次工具执行结果未知，请先核实，避免重复执行。".into());
    }
    if let Some(turn) = answer.rounds.last()
        && let Some(call) = turn.calls.get(turn.results.len())
    {
        reusable(answer, call)?;
    }
    Ok(())
}

/// Search the committed answer only, never other branches or regenerated answers.
pub fn reusable(answer: &Message, call: &ToolCall) -> Result<Option<ToolResult>, String> {
    let mut saved = None;
    for segment in &answer.segments {
        let Segment::Tool {
            call: old,
            status,
            result,
            ..
        } = segment
        else {
            continue;
        };
        if old.id != call.id {
            continue;
        }
        if old != call {
            return Err("同一调用 ID 的工具名或参数发生变化，已阻止重复执行".into());
        }
        match status {
            ToolStatus::Success => {
                let content = result
                    .as_ref()
                    .ok_or("已完成的工具缺少保存结果，请核实执行状态")?;
                saved = Some(ToolResult {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    content: content.clone(),
                    failed: false,
                });
            }
            ToolStatus::Pending => {}
            ToolStatus::Uncertain | ToolStatus::Running => {
                return Err("上一次工具调用的结果尚未确认，请先核实执行状态".into());
            }
            _ => return Err("上一次工具调用未成功，无法复用或自动重做".into()),
        }
    }
    Ok(saved)
}

/// Keep Markdown continuous across retries, even when a new attempt emits reasoning first.
pub fn append_text(answer: &mut Message, text: &str) {
    if text.is_empty() {
        return;
    }
    let parts = &mut answer.segments;
    if let Some(index) = parts
        .iter()
        .rposition(|part| matches!(part, Segment::Text { .. } | Segment::Tool { .. }))
        && let Segment::Text { text: current } = &mut parts[index]
    {
        current.push_str(text);
        parts[index..].rotate_left(1);
    } else {
        parts.push(Segment::Text { text: text.into() });
    }
}

fn text_after(answer: &Message, retained: usize) -> Result<String, String> {
    let mut text = answer.text();
    let mut offset = 0;
    let mut prefix = 0;
    for (i, turn) in answer.rounds.iter().enumerate() {
        if !text[offset..].starts_with(&turn.text) {
            return Err("保存的回复正文与轮次不一致，请重新生成".into());
        }
        offset += turn.text.len();
        if i < retained {
            prefix = offset;
        }
    }
    text.drain(..prefix);
    Ok(text)
}

/// Called after streaming the body, before saving the new round and requesting tool approval.
pub fn commit_round(answer: &mut Message, completion: &Completion) -> Result<(), String> {
    let mut text = text_after(answer, answer.rounds.len())?;
    let prefix = text
        .strip_suffix(&completion.text)
        .ok_or("本轮正文尚未完整保存")?;
    let tool_round = !completion.calls.is_empty();
    if tool_round {
        answer.remaining_rounds = answer
            .remaining_rounds
            .checked_sub(1)
            .ok_or("工具调用轮数已用完")?;
    }
    // A raw provider item describes only the new response. Keep any interrupted prefix separate.
    if !prefix.is_empty() && !completion.raw.is_null() {
        answer.rounds.push(Turn {
            role: Role::Assistant,
            text: prefix.into(),
            ..Default::default()
        });
        text = completion.text.clone();
    }
    answer.rounds.push(Turn {
        role: Role::Assistant,
        text,
        thinking: completion.thinking.clone(),
        calls: completion.calls.clone(),
        raw: completion.raw.clone(),
        ..Default::default()
    });
    Ok(())
}

fn same_route(a: &ModelConfig, b: &ModelConfig) -> bool {
    a.id == b.id
        && a.protocol == b.protocol
        && a.endpoint == b.endpoint
        && a.model == b.model
        && a.provider == b.provider
        && a.effort == b.effort
        && matches!((route(a), route(b)), (Ok(previous), Ok(next)) if previous == next)
}

fn paired(turn: &Turn) -> bool {
    if turn.calls.len() != turn.results.len() {
        return false;
    }
    let mut results: HashMap<_, _> = turn.results.iter().map(|r| (&r.id, &r.name)).collect();
    turn.calls
        .iter()
        .all(|c| results.remove(&c.id) == Some(&c.name))
}

/// The caller selects a single branch ending at the question or the answer being resumed.
pub fn history(path: &[Message], model: &ModelConfig) -> Result<Vec<Turn>, String> {
    let mut turns = Vec::new();
    for (index, message) in path.iter().enumerate() {
        append_history(&mut turns, message, model, index + 1 == path.len())?;
    }
    Ok(turns)
}

/// Project one saved message. Only the answer being resumed is current.
pub fn append_history(
    turns: &mut Vec<Turn>,
    message: &Message,
    model: &ModelConfig,
    current: bool,
) -> Result<(), String> {
    let persistent = is_persistent(model);
    if message.role == Role::User || message.pro.is_some() {
        let text = message.text();
        if message.pro.is_some() && (current || text.trim().is_empty()) {
            return Ok(());
        }
        turns.push(Turn {
            role: message.role,
            text,
            attachments: crate::attachments::model_files(&message.attachments)?.into_owned(),
            ..Default::default()
        });
        return Ok(());
    }
    let matched = message
        .model
        .as_ref()
        .is_some_and(|previous| same_route(previous, model));
    if current && !matched {
        return Err("续写所用的模型或路由与原回答不一致".into());
    }
    let start = turns.len();
    // As in chatCheckpoint, a partial Markdown body is one continuous text after the last tool.
    let mut rounds = message.rounds.as_slice();
    if !matched || (persistent && !current) || (!persistent && message.status != Status::Complete) {
        let end = rounds
            .iter()
            .rposition(|t| !t.calls.is_empty() || !t.results.is_empty());
        rounds = &rounds[..end.map_or(0, |i| i + 1)];
    }
    for saved in rounds {
        if !paired(saved) {
            if current {
                return Err("工具调用尚未全部完成，请先确认执行状态".into());
            }
            // A follow-up can use visible prose, but must not replay an unfinished tool call.
            if !saved.text.trim().is_empty() {
                turns.push(Turn {
                    role: Role::Assistant,
                    text: saved.text.clone(),
                    ..Default::default()
                });
            }
            continue;
        }
        let mut turn = saved.clone();
        if !matched || (persistent && !current) {
            turn.raw = serde_json::Value::Null;
            turn.thinking.clear();
        }
        if !turn.calls.is_empty() || !turn.text.is_empty() || (persistent && !turn.raw.is_null()) {
            turns.push(turn);
        }
    }
    let text = text_after(message, rounds.len())?;
    if !text.trim().is_empty() {
        turns.push(Turn {
            role: Role::Assistant,
            text,
            ..Default::default()
        });
    }
    if current
        && !persistent
        && message.status != Status::Complete
        && turns[start..]
            .last()
            .is_some_and(|t| t.calls.is_empty() && !t.text.trim().is_empty())
    {
        turns.push(Turn {
            text: CONTINUE.into(),
            ..Default::default()
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
