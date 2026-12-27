use super::{CONTINUE, count_tokens, tokenx::estimate_tokenx};
use crate::{
    model::{Protocol, Request, Role, Turn},
    responses::is_persistent,
};

// Only the output cap actually sent on this request consumes input room.
fn input_room(window: u64, reservation: Option<u64>) -> u64 {
    window
        .saturating_sub(reservation.unwrap_or_default())
        .max(window / 5)
}

// Start on a user question so its answers and all associated tool calls stay together.
fn keep_boundary(rows: &[(bool, u64)], mut budget: u64) -> usize {
    let mut keep = None;
    for (index, &(user, cost)) in rows.iter().enumerate().rev() {
        let Some(left) = budget.checked_sub(cost) else {
            break;
        };
        budget = left;
        if user {
            keep = Some(index);
        }
    }
    keep.or_else(|| rows.iter().rposition(|r| r.0)).unwrap_or(0)
}

fn estimate(text: &str, anthropic: bool, room: u64) -> u64 {
    if anthropic {
        estimate_tokenx(text) as u64
    } else if text.len() as u64 > room {
        // No boundary can retain a field larger than the entire input room.
        let bpe = bpe_openai::o200k_base();
        bpe.count_till_limit(&bpe.normalize(text), room as usize)
            .map_or(room + 1, |n| n as u64)
    } else {
        count_tokens(text)
    }
}

fn fixed_tokens(request: &Request, count: impl Fn(&str) -> u64) -> u64 {
    let mut tokens = count(&request.system);
    if request.model.tools {
        for tool in &request.tools {
            tokens += 10
                + count(&tool.name)
                + count(&tool.description)
                + count(&tool.parameters.to_string());
        }
    }
    tokens
}

fn turn_tokens(turn: &Turn, protocol: Protocol, count: impl Fn(&str) -> u64 + Copy) -> u64 {
    let anthropic = protocol == Protocol::Anthropic;
    // Inline thoughts may be displayed alongside native reasoning but are not replayed.
    let reasoning = match protocol {
        Protocol::Chat | Protocol::DeepSeek => {
            turn.raw["reasoning_content"].as_str().map_or(0, count)
        }
        Protocol::OpenRouter => {
            turn.raw["reasoning"].as_str().map_or(0, count)
                + turn.raw["reasoning_details"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["text"].as_str().or_else(|| b["summary"].as_str()))
                    .map(count)
                    .sum::<u64>()
        }
        _ => count(&turn.thinking),
    };
    let mut tokens = 3 + count(&turn.text) + reasoning;
    for call in &turn.calls {
        tokens += 10 + count(&call.name) + count(&call.arguments.to_string());
    }
    for result in &turn.results {
        tokens += 10 + count(&result.content);
    }
    for file in &turn.attachments {
        tokens += match file.mime.as_str() {
            mime if mime.starts_with("image/") => {
                if anthropic {
                    1590
                } else {
                    765
                }
            }
            "application/pdf" => 5 + count(&file.name),
            _ => count(&file.name) + count(&file.data),
        };
    }
    tokens
}

pub fn estimate_turns(turns: &[Turn], protocol: Protocol) -> u64 {
    turns
        .iter()
        .map(|turn| {
            turn_tokens(turn, protocol, |text| {
                estimate(text, protocol == Protocol::Anthropic, u64::MAX)
            })
        })
        .sum()
}

fn excerpt(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.into();
    }
    // Don't splice two unrelated parts of an equation or a code fence into a new statement.
    let markers = ['$', '\\', '`', '~'];
    if !text.contains(markers) {
        let side = bytes.saturating_sub(3) / 2;
        return format!(
            "{}…{}",
            &text[..text.floor_char_boundary(side)],
            &text[text.ceil_char_boundary(text.len() - side)..]
        );
    }
    let side = bytes.saturating_sub(6) / 3;
    let mut head = text.floor_char_boundary(side);
    let mut tail = text.ceil_char_boundary(text.len() - side);
    let mut middle = "";
    let mut cursor = 0;
    while let Some(i) = text[cursor..].find(markers) {
        let start = cursor + i;
        let rest = &text[start..];
        cursor = start + 1;
        let environment;
        let (open, close) = if rest.starts_with("\\$") || rest.starts_with("\\\\") {
            cursor += 1;
            continue;
        } else if rest.starts_with("\\[") {
            ("\\[", "\\]")
        } else if rest.starts_with("\\(") {
            ("\\(", "\\)")
        } else if let Some(body) = rest.strip_prefix("\\begin{") {
            let Some(n) = body
                .find(['}', '\\', '\n'])
                .filter(|i| body[*i..].starts_with('}'))
            else {
                continue;
            };
            environment = format!("\\end{{{}}}", &body[..n]);
            (&rest[.."\\begin{}".len() + n], environment.as_str())
        } else if rest.starts_with("$$") {
            ("$$", "$$")
        } else if rest.starts_with('$') {
            ("$", "$")
        } else if rest.starts_with("```") || rest.starts_with("~~~") {
            (&rest[..3], &rest[..3])
        } else {
            continue;
        };
        cursor = start + open.len();
        let end = text[cursor..]
            .match_indices(close)
            .map(|(i, _)| cursor + i)
            .find(|&i| {
                text[..i]
                    .bytes()
                    .rev()
                    .take_while(|b| *b == b'\\')
                    .count()
                    .is_multiple_of(2)
            })
            .map(|i| i + close.len());
        cursor = end.unwrap_or(text.len());
        if start < head && head < cursor {
            head = start;
        }
        if start < tail && tail < cursor {
            tail = cursor;
        }
        if start >= head
            && cursor <= tail
            && end.is_some()
            && cursor - start <= side
            && !open.starts_with(['`', '~'])
        {
            middle = &text[start..cursor];
        }
    }
    let mut out = format!("{}…", &text[..head]);
    if !middle.is_empty() {
        out.push_str(middle);
        out.push('…');
    }
    out.push_str(&text[tail..]);
    out
}

// Local extractive summary. Never elevate tool content to a system instruction or expose hidden reasoning.
fn summary(folded: &[Turn], budget: u64) -> Turn {
    let mut text = format!("以下是较早的 {} 条历史记录摘录，仅作背景。\n", folded.len());
    let bytes = budget as usize * 2;
    let per_turn = (bytes / folded.len()).clamp(64, 2048);
    let mut recent = Vec::new();
    let mut used = 0;
    for turn in folded.iter().rev() {
        let mut line = String::from(if turn.role == Role::User {
            "用户原文  "
        } else {
            "助手原文  "
        });
        line.push_str(&excerpt(&turn.text, per_turn));
        for file in &turn.attachments {
            line.push_str(&format!(" [附件 {}]", excerpt(&file.name, 120)));
        }
        for result in &turn.results {
            line.push_str(&format!(
                " [工具 {} {} {}]",
                result.name,
                if result.failed { "失败" } else { "完成" },
                excerpt(&result.content, per_turn / 2)
            ));
        }
        let line = excerpt(&line, per_turn);
        if used + line.len() > bytes {
            break;
        }
        used += line.len();
        recent.push(line);
    }
    for line in recent.into_iter().rev() {
        text.push_str(&line);
        text.push('\n');
    }
    Turn {
        text,
        ..Default::default()
    }
}

/// Compact the outbound request only. A Turn holds one entire tool step, including all results.
pub fn compact(request: &mut Request) -> Result<usize, String> {
    if request.turns.len() < 2 {
        return Ok(0);
    }
    let mut history = request.turns.as_slice();
    if request.continuation
        && history
            .last()
            .is_some_and(|t| t.role == Role::User && t.text == CONTINUE && t.attachments.is_empty())
    {
        history = &history[..history.len() - 1];
    }
    let Some(question) = history.iter().rposition(|t| t.role == Role::User) else {
        return Ok(0);
    };
    compact_pro(request, question)
}

/// Pro follows the original question with additional user-role coordination and synthesis prompts.
pub(crate) fn compact_pro(request: &mut Request, question: usize) -> Result<usize, String> {
    if !request
        .turns
        .get(question)
        .is_some_and(|t| t.role == Role::User)
    {
        return Err("无法定位要保留的原始问题".into());
    }
    let model = &request.model;
    let Some(window) = model.context_window.filter(|w| *w > 0) else {
        return Ok(0);
    };
    if is_persistent(model) {
        return Ok(0);
    }
    let reservation = match model.protocol {
        Protocol::Anthropic => crate::anthropic::max_tokens(model),
        Protocol::Chat | Protocol::OpenRouter | Protocol::DeepSeek => {
            crate::chat::output_limit(model)
        }
        _ => model.max_tokens,
    };
    let anthropic = model.protocol == Protocol::Anthropic;
    let room = input_room(window, reservation);
    let trigger = (u128::from(room) * 80 / 100) as u64;
    // Both o200k and tokenx produce at most one token per UTF-8 byte.
    // Reuse the same protocol, attachment and tool costs to rule out compaction before loading BPE.
    let bytes = |s: &str| s.len() as u64;
    let mut upper = fixed_tokens(request, bytes);
    for turn in request.turns.iter().rev() {
        if upper > trigger {
            break;
        }
        upper += turn_tokens(turn, model.protocol, bytes);
    }
    if upper <= trigger {
        return Ok(0);
    }

    let count = |s: &str| estimate(s, anthropic, room);
    let fixed = fixed_tokens(request, count);
    let mut rows = vec![(false, 0); request.turns.len()];
    let mut total = fixed;
    for (i, turn) in request.turns.iter().enumerate().rev() {
        let cost = turn_tokens(turn, model.protocol, count);
        rows[i] = (i <= question && turn.role == Role::User, cost);
        total += cost;
        if i <= question && total > trigger {
            break;
        }
    }
    if total <= trigger {
        return Ok(0);
    }
    let keep_budget = ((u128::from(trigger) * 3 / 8) as u64).saturating_sub(fixed);
    let first = keep_boundary(&rows, keep_budget);
    let mut kept = fixed + rows[first..].iter().map(|r| r.1).sum::<u64>();
    let mut tail = first;
    // In a long single question preserve the prompt and the most recent complete tool step.
    if kept > trigger
        && first == question
        && let Some(last_tool) = request
            .turns
            .iter()
            .rposition(|t| !t.calls.is_empty())
            .filter(|i| *i > question + 1)
    {
        tail = last_tool;
        kept -= rows[question + 1..tail].iter().map(|r| r.1).sum::<u64>();
        while tail > question + 1 && kept + rows[tail - 1].1 <= keep_budget + fixed {
            tail -= 1;
            kept += rows[tail].1;
        }
    }
    let pinned = tail > question;
    let folded_count = tail - usize::from(pinned);
    if anthropic && folded_count > 0 {
        for turn in &request.turns[tail..] {
            kept -= count(&turn.thinking);
        }
    }
    if kept > room {
        return Err("最近的问题与工具结果已超出可用上下文，请精简输入或调整模型设置".into());
    }
    if folded_count == 0 {
        return Ok(0);
    }
    let budget = trigger.saturating_sub(kept).min(8192);
    let mut folded = request.turns.drain(..tail).collect::<Vec<_>>();
    if pinned {
        request.turns.insert(0, folded.remove(question));
    }
    if anthropic {
        // A rewritten prefix invalidates Anthropic's bound reasoning, not its text or tool blocks.
        for turn in &mut request.turns {
            turn.thinking.clear();
            if let Some(blocks) = turn.raw.as_array_mut() {
                blocks.retain(|b| {
                    !matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking"))
                });
            }
        }
    }
    let mut size = budget;
    while size > 0 {
        let note = summary(&folded, size);
        if turn_tokens(&note, model.protocol, count) <= budget {
            request.turns.insert(0, note);
            break;
        }
        size /= 2;
    }
    Ok(folded_count)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_match_flash_and_large_reservations_leave_some_room() {
        assert_eq!(input_room(1048576, None), 1048576);
        assert_eq!(input_room(1048576, Some(393216)), 655360);
        assert_eq!(input_room(1048576, Some(1048576)), 209715);
    }

    #[test]
    fn boundary_never_splits_an_exchange_or_loses_the_latest_question() {
        let rows = [true, false, true, false, true].map(|user| (user, 1));
        for (budget, expected) in [(0, 4), (1, 4), (2, 4), (3, 2), (5, 0)] {
            assert_eq!(keep_boundary(&rows, budget), expected);
        }
    }

    #[test]
    fn early_exit_matches_full_bpe_for_every_budget_boundary() {
        for text in ["你好 $x^2$。\n", "<|endoftext|>α🧮\n", "120 7 7\n", "x"] {
            let text = text.repeat(256);
            let n = count_tokens(&text);
            for room in [0, 1, 32, n - 1, n, n + 1] {
                assert_eq!(estimate(&text, false, room), n.min(room + 1));
            }
        }
    }

    #[test]
    fn excerpts_never_split_math_or_code_across_utf8_boundaries() {
        for block in [
            "$x^2=4$",
            "$\\text{\\$7}$",
            "$$x^2=4$$",
            "\\(x^2=4\\)",
            "\\[\nx^2=4\n\\]",
            "\\begin{aligned}\nx^2&=4\n\\end{aligned}",
            "```py\nprint('$7')\n```",
            "~~~py\nprint(7)\n~~~",
        ] {
            for side in ["开头", "结尾🧮"] {
                let text = format!("{side}{block}{}{block}{side}", "正文".repeat(80));
                for bytes in 32..192 {
                    let note = excerpt(&text, bytes);
                    assert!(note.len() <= bytes);
                    let prose = note.replace(block, "");
                    assert!(
                        !prose.contains(['$', '\\', '`', '~', 'x', '7']),
                        "{bytes}: {note}"
                    );
                }
            }
        }
    }
}
