//! Types shared by the durable conversation tree and protocol adapters.
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub cost: Option<f64>,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.cached += other.cached;
        if let Some(cost) = other.cost {
            *self.cost.get_or_insert(0.0) += cost;
        }
    }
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
    pub group_id: Option<String>,
    pub model: Option<ModelConfig>,
    pub system: String,
    pub segments: Vec<Segment>,
    pub attachments: Vec<Attachment>,
    pub status: Status,
    pub error: Option<String>,
    pub finish_reason: Option<String>,
    pub usage: Usage,
    pub round_usage: Vec<Usage>,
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
