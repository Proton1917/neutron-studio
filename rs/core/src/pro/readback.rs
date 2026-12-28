//! Request-scoped text pages from the selected, already retained conversation.
//! A path is an opaque key. It is never resolved against the host filesystem.
use crate::model::{Request, Role, Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const CAP: usize = 50_000;
const MIB: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Readback(HashMap<String, String>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    path: String,
    offset: Option<std::num::NonZeroUsize>,
    limit: Option<std::num::NonZeroUsize>,
}

impl Readback {
    pub fn prepare(req: &mut Request) -> Self {
        let mut outputs = HashMap::new();
        if req.model.tools && req.model.max_tool_rounds > 0 {
            for turn in req.turns.iter_mut().filter(|t| t.role == Role::Assistant) {
                for result in &mut turn.results {
                    if result.failed
                        || result.name == "fs_read"
                        || result.content.len() <= CAP
                        || result.content.len() > 50 * MIB
                        || result.content.encode_utf16().count() <= CAP
                        || result.content.contains('\0')
                        || !turn
                            .calls
                            .iter()
                            .any(|c| !c.id.is_empty() && c.id == result.id && c.name == result.name)
                    {
                        continue;
                    }
                    let path = format!("/tool-output/{}.txt", uuid::Uuid::new_v4());
                    let head: String = result.content.chars().take(500).collect();
                    let tail: String = result
                        .content
                        .chars()
                        .rev()
                        .take(1000)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let marker = format!(
                        "<persisted-output>\nFull output saved to: {path}\n{head}\n…\n{tail}\n</persisted-output>"
                    );
                    outputs.insert(path, std::mem::replace(&mut result.content, marker));
                }
            }
        }
        Self(outputs)
    }

    pub fn available(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn tool() -> Tool {
        Tool {
            name: "fs_read".into(),
            description: "Read a retained tool result using its exact <persisted-output> path. No other files are available. Read successive pages from endLine + 1 until totalLines. Report actual coverage if incomplete.".into(),
            parameters: json!({"type":"object","required":["path"],"additionalProperties":false,"properties":{
                "path":{"type":"string","minLength":1},
                "offset":{"type":"integer","minimum":1,"description":"First line (1-based). Defaults to 1."},
                "limit":{"type":"integer","minimum":1,"description":"Maximum lines, default 2000. Pages are capped at 50000 characters."}
            }}),
        }
    }

    pub fn read(&self, args: &Value) -> Value {
        let error = |code, message| json!({"kind":"error","code":code,"message":message});
        let Ok(Page {
            path,
            offset,
            limit,
        }) = Page::deserialize(args)
        else {
            return error(
                "parse-error",
                "Expected an exact path and positive integer page arguments.",
            );
        };
        let Some(content) = self.0.get(&path) else {
            return error(
                "access-denied",
                "Only the exact tool-result paths in this request are readable.",
            );
        };
        if offset.is_none() && limit.is_none() && content.len() > 5 * MIB {
            return error(
                "too-large",
                "Use offset and limit to page through this output.",
            );
        }
        let first = offset.map_or(1, usize::from);
        let limit = limit.map_or(2000, usize::from);
        let lines = content.split_terminator('\n');
        let total = lines.clone().count();
        if first > total {
            return error(
                "offset-out-of-range",
                "The requested offset is past the last line.",
            );
        }
        let mut text = String::new();
        let mut size = 0;
        let mut last = first;
        for (i, line) in lines.enumerate().skip(first - 1).take(limit) {
            let prefix = format!("{:6}\t", i + 1);
            size += prefix.len() + line.encode_utf16().count() + usize::from(!text.is_empty());
            if size > CAP {
                return error(
                    "output-too-large",
                    if limit == 1 {
                        "A single line exceeds the page limit. Use the excerpt."
                    } else {
                        "Reduce limit and request whole lines in smaller pages."
                    },
                );
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&prefix);
            text.push_str(line);
            last = i + 1;
        }
        json!({"kind":"text","text":text,"startLine":first,"endLine":last,"totalLines":total})
    }
}
