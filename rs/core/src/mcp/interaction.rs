//! Server-initiated requests are scoped to one live connection and one user decision.
use super::Server;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, OnceLock},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Notify = Box<dyn Fn(&str, Value) -> bool + Send + Sync>;
static NOTIFY: OnceLock<Notify> = OnceLock::new();
type Pending = HashMap<String, oneshot::Sender<(String, Value)>>;
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn attach(notify: impl Fn(&str, Value) -> bool + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(notify));
}

pub fn respond(id: &str, decision: String, value: Value) -> bool {
    if !matches!(decision.as_str(), "accept" | "decline" | "cancel") {
        return false;
    }
    let sender = PENDING.lock().unwrap().remove(id);
    sender.is_some_and(|send| send.send((decision, value)).is_ok())
}

struct Interaction(String);
impl Drop for Interaction {
    fn drop(&mut self) {
        PENDING.lock().unwrap().remove(&self.0);
        if let Some(notify) = NOTIFY.get() {
            notify("mcp-interaction-ended", json!({"requestId": self.0}));
        }
    }
}

pub async fn answer(server: &Server, request: &Value, cancel: CancellationToken) -> Value {
    let id = &request["id"];
    let reject = |code| json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":"MCP interaction unavailable or declined"}});
    let (Some(server_id), Some(notify)) = (&server.id, NOTIFY.get()) else {
        return reject(-32601);
    };
    if !server.enabled || cancel.is_cancelled() {
        return reject(-32800);
    }
    let kind = match request["method"].as_str() {
        Some("elicitation/create") => "elicitation",
        Some("roots/list") => "roots",
        Some("sampling/createMessage") => "sampling",
        _ => return reject(-32601),
    };
    let (tx, rx) = oneshot::channel();
    let token = Uuid::new_v4().to_string();
    {
        let mut pending = PENDING.lock().unwrap();
        if pending.len() >= 16 {
            return reject(-32000);
        }
        pending.insert(token.clone(), tx);
    }
    let _registration = Interaction(token.clone());
    if !notify(
        "mcp-interaction-requested",
        json!({
            "requestId": token,"serverId":server_id,"serverName":server.config.name,
            "kind":kind,"topicId":"","payload":request
        }),
    ) {
        return reject(-32800);
    }
    let (decision, value) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return reject(-32800),
        _ = tokio::time::sleep(server.config.limit()) => return reject(-32800),
        value = rx => match value { Ok(v)=>v, Err(_)=>return reject(-32800) }
    };
    let result = match kind {
        "elicitation" if decision == "accept" && request["params"]["mode"] != "url" => {
            json!({"action":decision,"content":value})
        }
        "elicitation" => json!({"action":decision}),
        "roots" if decision == "accept" => json!({"roots":[]}),
        "sampling"
            if decision == "accept"
                && value["role"] == "assistant"
                && value["content"]["type"] == "text"
                && value["content"]["text"].is_string()
                && value["model"].is_string() =>
        {
            value
        }
        _ => return reject(-32800),
    };
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
