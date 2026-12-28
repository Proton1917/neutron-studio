use super::{Part, files, project_message, text};
use crate::model::{
    Message, MessageTimings, ModelConfig, Protocol, Role, Segment, Status, ThoughtTiming, ToolCall,
    ToolStatus, Usage,
};
use crate::settings::Settings;
use rusqlite::{Connection, Row};
use serde_json::{Value, json};
use std::path::Path;
use uuid::Uuid;

/// Keep provider-scoped IDs in sync with bridge/providers/identity.ts.
fn identity(m: &ModelConfig) -> String {
    let id =
        m.id.strip_prefix("rs-provider/")
            .and_then(|s| s.split_once('/'))
            .map_or(m.id.as_str(), |(_, k)| k);
    if id.contains("::") {
        return id.to_owned();
    }
    if m.protocol == Protocol::Chat || Uuid::parse_str(id).is_ok() {
        return format!("rs-{id}::{}", m.model);
    }
    let provider = match m.protocol {
        Protocol::OpenRouter => "openrouter",
        Protocol::Responses => "openai",
        Protocol::DeepSeek => "deepseek",
        Protocol::Xai => "grok",
        Protocol::Anthropic => "anthropic",
        Protocol::Chat => unreachable!(),
    };
    format!("{provider}::{}", m.model)
}

pub(crate) struct Catalog<'a> {
    models: Vec<(String, &'a ModelConfig)>,
    default: Option<String>,
}

impl<'a> Catalog<'a> {
    pub(crate) fn new(settings: &'a Settings) -> Self {
        Self {
            models: settings.models.iter().map(|m| (identity(m), m)).collect(),
            default: settings
                .models
                .iter()
                .find(|m| m.id == settings.default_model)
                .map(identity),
        }
    }
    fn configured(&self, id: &str) -> Option<&(String, &ModelConfig)> {
        self.models.iter().find(|(key, m)| key == id || m.id == id)
    }
    pub(crate) fn selected(&self, id: Option<&str>) -> Option<String> {
        id.and_then(|id| self.configured(id))
            .map(|(key, _)| key.clone())
            .or_else(|| self.default.clone())
    }
    fn historical(&self, id: Option<&str>, label: Option<&str>) -> Option<ModelConfig> {
        if let Some((_, m)) = id.and_then(|s| self.configured(s)) {
            let mut m = (*m).clone();
            if let Some(name) = label.filter(|s| Some(*s) != id) {
                m.name = name.to_owned();
            }
            return Some(m);
        }
        let old = id.or(label)?;
        let (provider, model) = old.split_once("::").unwrap_or(("legacy", old));
        Some(ModelConfig {
            id: format!("{provider}::{model}"),
            model: model.to_owned(),
            name: label.unwrap_or(old).to_owned(),
            ..Default::default()
        })
    }
}

fn usage(stats: &Value) -> Usage {
    let mut result = Usage {
        input: stats["inputTokens"].as_u64().unwrap_or_default(),
        output: stats["outputTokens"].as_u64().unwrap_or_default(),
        cached: stats["inputTokenDetails"]["cacheReadTokens"]
            .as_u64()
            .unwrap_or_default(),
        reasoning: stats["outputTokenDetails"]["reasoningTokens"]
            .as_u64()
            .unwrap_or_default(),
        ..Default::default()
    };
    for cost in stats["costs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["currency"] == "USD")
    {
        if let Some(amount) = cost["amount"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.)
        {
            *result.cost.get_or_insert(0.) += amount;
        }
    }
    result
}

/// A historical tool card is display data, never a fresh tool request or a resumable permission.
pub(crate) fn decode(
    db: &Connection,
    path: &Path,
    row: &Row<'_>,
    catalog: &Catalog<'_>,
) -> rusqlite::Result<(Message, usize)> {
    let data: Value =
        serde_json::from_slice(row.get_ref(7)?.as_bytes().map_err(rusqlite::Error::from)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let stats = super::statistics(row)?;
    let old = project_message(row, Some(&data), &stats)?;
    let mut files = files::collect(db, path, &old.id, &data)?;
    let mut m = Message {
        role: if old.role == "user" {
            Role::User
        } else {
            Role::Assistant
        },
        created_at: old.created_at,
        status: match old.status.as_str() {
            "success" => Status::Complete,
            "paused" => Status::Stopped,
            "error" => Status::Error,
            _ => Status::Interrupted,
        },
        group_id: (old.group > 0).then(|| format!("{:x}", old.group)),
        attempt_id: Uuid::new_v4().to_string(),
        attachments: files.attachments,
        model: catalog.historical(old.model_id.as_deref(), old.model.as_deref()),
        usage: usage(&stats),
        ..Default::default()
    };
    if old.pro_mode == Some(true) {
        m.pro = Some(json!({"thinkingTokens":old.thinking_tokens}));
    }
    let mut timing = MessageTimings::default();
    for part in old.parts {
        m.segments.push(match part {
            Part::Text { text } => Segment::Text { text },
            Part::Thinking {
                text, thinking_ms, ..
            } => {
                timing.thinking.push(ThoughtTiming {
                    started_at: None,
                    duration_ms: thinking_ms.map(|x| x.round() as u64),
                });
                Segment::Thinking { text }
            }
            Part::Tool {
                name,
                wire,
                id,
                state,
                input,
                output,
                error,
                reason,
                ..
            } => {
                let status = match state.as_str() {
                    "output-available" => ToolStatus::Success,
                    "output-denied" => ToolStatus::Rejected,
                    "output-error" => ToolStatus::Failed,
                    "input-available" | "approval-requested" | "input-streaming" => {
                        ToolStatus::Cancelled
                    }
                    _ => ToolStatus::Uncertain,
                };
                let restored = files
                    .tool_outputs
                    .remove(&id)
                    .as_ref()
                    .map(super::formatted);
                let image = files.tool_images.remove(&id);
                let arguments = input
                    .map(|s| serde_json::from_str(&s).unwrap_or(Value::String(s)))
                    .unwrap_or_else(|| json!({}));
                Segment::Tool {
                    call: ToolCall {
                        id: if id.is_empty() {
                            Uuid::new_v4().to_string()
                        } else {
                            id
                        },
                        name: wire.unwrap_or(name),
                        arguments,
                    },
                    status,
                    approved: (status == ToolStatus::Rejected).then_some(false),
                    result: restored.or(error).or(reason).or(output),
                    image,
                    progress: None,
                }
            }
            Part::Attachment { .. } => continue,
            Part::Note { label, text } => match label.as_str() {
                "翻译" => continue,
                "上下文已清空" => {
                    m.context_boundary = true;
                    continue;
                }
                "错误" => {
                    m.error = Some(text);
                    continue;
                }
                "代码" => Segment::Text {
                    text: format!("\n```\n{text}\n```\n"),
                },
                "上下文摘要" => Segment::Notice { text },
                _ => Segment::Notice {
                    text: format!("{label}：{text}"),
                },
            },
        });
    }
    for p in data["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["type"] == "data-translation")
    {
        let mut fields = json!({});
        for key in [
            "targetLanguage",
            "sourceLanguage",
            "content",
            "sourceBlockId",
        ] {
            if let Some(v) = text(&p["data"][key]) {
                fields[key] = Value::String(v);
            }
        }
        if fields["content"].is_string() {
            m.translations
                .push(json!({"type":"data-translation","data":fields}));
        }
    }
    if !timing.thinking.is_empty() {
        m.timings = Some(timing);
    }
    let missing = files.missing.len();
    for name in files.missing {
        m.segments.push(Segment::Notice {
            text: format!("未能导入旧版附件：{name}"),
        });
    }
    m.awaiting_input = m.role == Role::User
        && m.status == Status::Complete
        && m.segments.is_empty()
        && m.attachments.is_empty()
        && !m.context_boundary;
    Ok((m, missing))
}
