//! Types shared by the durable conversation tree and protocol adapters.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protocol {
    #[default]
    Chat,
    OpenRouter,
    DeepSeek,
    Responses,
    Anthropic,
    Xai,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelConfig {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub endpoint: String,
    pub model: String,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub effort: Option<String>,
    pub provider: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    pub vision: bool,
    pub pdf: bool,
    pub tools: bool,
    pub retries: u32,
    pub max_tool_rounds: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    /// UTF-8 for text, raw base64 for binary documents.
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<DocumentLayout>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentLayout {
    pub format: LayoutFormat,
    pub pages: usize,
    pub content: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutFormat {
    Pdf,
    Images,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub id: String,
    pub name: String,
    pub content: String,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cached: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_written: Option<u64>,
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageModel {
    pub id: String,
    pub model: String,
    pub name: String,
    pub protocol: Protocol,
    #[serde(
        default,
        rename = "usagePricing",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_pricing: Option<Value>,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.cached += other.cached;
        if let Some(written) = other.cache_written {
            *self.cache_written.get_or_insert(0) += written;
        }
        if let Some(cost) = other.cost {
            *self.cost.get_or_insert(0.0) += cost;
        }
    }
}

/// A receipt's durations are measured on the provider call, not on the entire conversation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundTiming {
    pub completed_at: i64,
    pub time_completion_ms: u64,
    pub time_first_token_ms: Option<u64>,
    pub time_thinking_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThoughtTiming {
    pub started_at: Option<i64>,
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpanKind {
    ApprovalWait,
    ToolExecution,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolTiming {
    pub kind: SpanKind,
    pub tool_call_id: String,
    pub tool_name: String,
    pub started_at: i64,
    pub completed_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MessageTimings {
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    /// Indexed by round_usage, including holes when an older answer is resumed.
    pub rounds: Vec<Option<RoundTiming>>,
    /// Indexed by reasoning ordinal so a continuation can move the text part.
    pub thinking: Vec<ThoughtTiming>,
    pub spans: Vec<ToolTiming>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Delta {
    Text(String),
    Thinking(String),
    Tool {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    Usage(Usage),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Completion {
    pub text: String,
    pub thinking: String,
    pub calls: Vec<ToolCall>,
    pub usage: Usage,
    /// A missing reasoning count and an explicit zero require different display estimates.
    pub reasoning_reported: bool,
    pub finish_reason: String,
    pub truncated: bool,
    pub raw: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    #[default]
    User,
    Assistant,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Turn {
    pub role: Role,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub thinking: String,
    pub calls: Vec<ToolCall>,
    pub results: Vec<ToolResult>,
    /// The engine strips this when crossing routes.
    pub raw: Value,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub model: ModelConfig,
    pub system: String,
    pub turns: Vec<Turn>,
    pub tools: Vec<Tool>,
    pub continuation: bool,
    pub non_streaming: bool,
}

pub struct WireRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Assistant {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Topic {
    pub id: String,
    pub assistant_id: String,
    pub title: String,
    pub archived: bool,
    pub active_leaf_id: Option<String>,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    #[default]
    Complete,
    Streaming,
    Approval,
    Running,
    Stopped,
    Interrupted,
    Error,
    Length,
}
impl Status {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Streaming | Self::Approval | Self::Running)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    #[default]
    Pending,
    Running,
    Success,
    Rejected,
    Failed,
    Cancelled,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Segment {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    Tool {
        call: ToolCall,
        status: ToolStatus,
        approved: Option<bool>,
        result: Option<String>,
        image: Option<String>,
        progress: Option<String>,
    },
    Notice {
        text: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub topic_id: String,
    pub parent_id: Option<String>,
    pub role: Role,
    pub created_at: i64,
    pub revision: u64,
    pub attempt_id: String,
    pub sequence: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_input: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub context_boundary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_messages: Option<usize>,
    pub group_id: Option<String>,
    pub model: Option<ModelConfig>,
    pub system: String,
    pub segments: Vec<Segment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub translations: Vec<Value>,
    pub attachments: Vec<Attachment>,
    pub status: Status,
    pub error: Option<String>,
    pub finish_reason: Option<String>,
    pub usage: Usage,
    pub round_usage: Vec<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_pricing: Option<Value>,
    /// Keyed by receipt index, since summaries can finish between two route calls.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub summary_models: BTreeMap<usize, UsageModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timings: Option<MessageTimings>,
    pub remaining_rounds: u32,
    pub pro: Option<Value>,
    pub rounds: Vec<Turn>,
}
impl Message {
    pub fn text(&self) -> String {
        self.segments
            .iter()
            .filter_map(|s| match s {
                Segment::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}
