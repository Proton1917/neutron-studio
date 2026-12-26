use serde_json::Value;

// Keep opaque fields even when no reasoning text is displayable.
pub(super) fn merge(blocks: &mut Vec<Value>, part: &Value) {
    if part["id"].is_null() && part["index"].is_null() {
        blocks.push(part.clone());
        return;
    }
    let matching = blocks.iter_mut().rev().find(|old| {
        old["type"] == part["type"]
            && (old["id"].is_null() || part["id"].is_null() || old["id"] == part["id"])
            && if !part["index"].is_null() && !old["index"].is_null() {
                old["index"] == part["index"]
            } else {
                !part["id"].is_null() && old["id"] == part["id"]
            }
    });
    if let (Some(block), Some(fields)) = (matching, part.as_object()) {
        for (key, field) in fields {
            if field.is_null() {
                continue;
            }
            if matches!(key.as_str(), "text" | "summary" | "signature" | "data")
                && let Value::String(previous) = &mut block[key]
                && let Some(next) = field.as_str()
            {
                previous.push_str(next);
            } else {
                block[key] = field.clone();
            }
        }
    } else {
        blocks.push(part.clone());
    }
}

// Both closing tags and redaction markers can straddle two SSE deltas.
pub(super) fn trailing_prefix(text: &str, marker: &str) -> usize {
    (1..marker.len())
        .rev()
        .find(|&i| text.ends_with(&marker[..i]))
        .unwrap_or(0)
}

enum Phase {
    Leading,
    Inside,
    Body,
}

pub(super) struct Inline {
    phase: Phase,
    open: String,
    close: String,
    pending: String,
    space: String,
}

impl Inline {
    pub fn new(model: &str) -> Self {
        let model = model.to_ascii_lowercase();
        let tag = if model.contains("gpt-oss") {
            "reasoning"
        } else if model.contains("gemini") {
            "thought"
        } else if model.contains("seed-oss-36b") {
            "seed:think"
        } else {
            "think"
        };
        Self {
            phase: Phase::Leading,
            open: format!("<{tag}>"),
            close: format!("</{tag}>"),
            pending: String::new(),
            space: String::new(),
        }
    }

    pub fn feed(&mut self, text: &str, structured: bool, end: bool) -> (String, String) {
        if matches!(self.phase, Phase::Body) {
            return (String::new(), text.into());
        }
        let text = if matches!(self.phase, Phase::Leading) && self.pending.is_empty() {
            let rest = text.trim_start();
            self.space.push_str(&text[..text.len() - rest.len()]);
            rest
        } else {
            text
        };
        self.pending.push_str(text);
        if matches!(self.phase, Phase::Leading) {
            if !structured && self.pending.starts_with(&self.open) {
                self.phase = Phase::Inside;
                self.pending.drain(..self.open.len());
            } else if !structured && !end && self.open.starts_with(&self.pending) {
                return Default::default();
            } else {
                self.phase = Phase::Body;
                self.pending.insert_str(0, &self.space);
                return (String::new(), std::mem::take(&mut self.pending));
            }
        }
        if let Some((before, after)) = self.pending.split_once(&self.close) {
            self.phase = Phase::Body;
            self.space.push_str(after);
            return (before.into(), std::mem::take(&mut self.space));
        }
        // Only retain a suffix that could begin a split closing tag.
        let keep = if end {
            0
        } else {
            trailing_prefix(&self.pending, &self.close)
        };
        (
            self.pending.drain(..self.pending.len() - keep).collect(),
            String::new(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_leading_split_tags_count_as_reasoning() {
        let mut split = Inline::new("deepseek");
        let mut output = (String::new(), String::new());
        for part in ["  <thi", "nk>先算", " 5!</th", "ink>正文", "<think>字面量"] {
            let (thinking, text) = split.feed(part, false, false);
            output.0.push_str(&thinking);
            output.1.push_str(&text);
        }
        assert_eq!(output, ("先算 5!".into(), "  正文<think>字面量".into()));
        assert_eq!(
            Inline::new("a").feed("<think>x", true, false),
            ("".into(), "<think>x".into())
        );
    }

    #[test]
    fn signatures_follow_their_own_blocks() {
        let mut details = Vec::new();
        for part in [
            json!({"type":"reasoning.text","index":0,"text":"甲","signature":"s"}),
            json!({"type":"reasoning.encrypted","index":1,"data":"x"}),
            json!({"type":"reasoning.text","index":0,"text":"乙","signature":"ig"}),
            json!({"type":"reasoning.encrypted","index":1,"data":"y"}),
        ] {
            merge(&mut details, &part);
        }
        assert_eq!(
            details,
            vec![
                json!({"type":"reasoning.text","index":0,"text":"甲乙","signature":"sig"}),
                json!({"type":"reasoning.encrypted","index":1,"data":"xy"}),
            ]
        );
    }

    #[test]
    fn leading_whitespace_survives_split_tag_probes_and_failures() {
        let spaces = "\t \u{3000}".repeat(512);
        for (tail, expected_thinking, expected_text) in [
            ("ink>思考</think>公式", "思考", "公式"),
            ("read>示例", "", "<thread>示例"),
        ] {
            let mut parser = Inline::new("deepseek");
            for part in spaces.chars() {
                assert_eq!(
                    parser.feed(&part.to_string(), false, false),
                    Default::default()
                );
            }
            assert_eq!(parser.feed("<th", false, false), Default::default());
            let (thinking, text) = parser.feed(tail, false, false);
            assert_eq!(thinking, expected_thinking);
            assert_eq!(text, format!("{spaces}{expected_text}"));
        }
    }

    #[test]
    fn later_index_binds_to_an_existing_encrypted_id() {
        let mut blocks = vec![];
        for part in [
            json!({"type":"reasoning.encrypted","id":"r1","data":"abc"}),
            json!({"type":"reasoning.encrypted","id":"r1","index":0,"data":"def"}),
            json!({"type":"reasoning.encrypted","id":"r2","index":1,"data":"ghi"}),
            json!({"type":"reasoning.encrypted","index":0,"data":"jkl"}),
        ] {
            merge(&mut blocks, &part);
        }
        assert_eq!(
            blocks,
            vec![
                json!({"type":"reasoning.encrypted","id":"r1","index":0,"data":"abcdefjkl"}),
                json!({"type":"reasoning.encrypted","id":"r2","index":1,"data":"ghi"})
            ]
        );
    }
}
