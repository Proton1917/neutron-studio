//! Single, tool-free requests for translation and explicit text actions. No chat turns are saved.
use neutron_core::{
    invoke_with_auth,
    model::{Completion, Delta, ModelConfig, Request, Role, Turn, Usage},
    settings,
    store::Store,
    transport,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, State, ipc::Channel};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct UtilityRequests(Arc<Mutex<HashMap<String, CancellationToken>>>);

impl UtilityRequests {
    pub(crate) fn begin(&self, id: &str) -> Result<CancellationToken, String> {
        let mut jobs = self.0.lock().unwrap();
        if id.is_empty() || jobs.contains_key(id) {
            return Err("请求标识为空或已有同名请求正在执行".into());
        }
        let token = CancellationToken::new();
        jobs.insert(id.to_owned(), token.clone());
        Ok(token)
    }

    pub(crate) fn abort(&self, id: &str) {
        if let Some(token) = self.0.lock().unwrap().get(id) {
            token.cancel();
        }
    }

    pub(crate) fn finish(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }
}

#[derive(Deserialize)]
struct TextTurn {
    role: Role,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtilityInput {
    request_id: String,
    model: ModelConfig,
    system: String,
    turns: Vec<TextTurn>,
    stream: bool,
    timeout_ms: Option<u64>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UtilityEvent {
    Delta { text: String },
    Done { text: String, usage: Usage },
    Error { message: String },
}

fn validate_model(model: &ModelConfig, saved: &settings::Settings) -> Result<(), String> {
    let original = saved
        .models
        .iter()
        .find(|item| item.id == model.id)
        .ok_or("所选模型已删除，请重新选择")?;
    if original.endpoint.trim_end_matches('/') != model.endpoint.trim_end_matches('/')
        || original.model != model.model
        || original.protocol != model.protocol
    {
        return Err("所选模型或供应商地址已改变，请重新选择".into());
    }
    settings::Settings {
        models: vec![model.clone()],
        default_model: model.id.clone(),
        proxy: None,
    }
    .validate()
}

async fn generate(
    app: AppHandle,
    store: Arc<Store>,
    input: UtilityInput,
    cancel: CancellationToken,
    events: &Channel<UtilityEvent>,
) -> Result<Completion, String> {
    let dir = crate::data_dir(&app)?;
    let mut model = input.model;
    model.tools = false;
    let (client, auth, model) =
        crate::settings::read_provider(Duration::from_secs(30), move || {
            let saved = settings::load(&dir)?;
            validate_model(&model, &saved)?;
            let rules = store.record("preferences", "app.proxy.bypass_rules")?;
            let (client, _) = transport::client_for(
                saved.proxy.as_deref(),
                rules.as_ref().and_then(|v| v.as_str()).unwrap_or_default(),
                &model.endpoint,
            )
            .map_err(|error| error.to_string())?;
            let auth = settings::provider_auth(&dir, &model, None)?;
            Ok::<_, String>((client, auth, model))
        })
        .await?;
    let request = Request {
        model,
        system: input.system,
        turns: input
            .turns
            .into_iter()
            .map(|turn| Turn {
                role: turn.role,
                text: turn.text,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let response = invoke_with_auth(&client, &auth, &request, cancel, |delta| {
        if let Delta::Text(text) = delta
            && input.stream
        {
            events
                .send(UtilityEvent::Delta { text })
                .map_err(|_| "接收窗口已关闭")?;
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?;
    if response.truncated {
        return Err("输出已达上限，未得到完整结果".into());
    }
    if response.text.trim().is_empty() {
        return Err("模型没有返回正文".into());
    }
    Ok(response)
}

// Register synchronously so an immediate abort cannot miss a task waiting on the keychain.
#[tauri::command]
pub fn utility_text(
    app: AppHandle,
    db: State<'_, Arc<Store>>,
    requests: State<'_, UtilityRequests>,
    input: UtilityInput,
    events: Channel<UtilityEvent>,
) -> Result<(), String> {
    if input.turns.is_empty() || input.turns.iter().all(|turn| turn.text.trim().is_empty()) {
        return Err("请输入需要处理的文字".into());
    }
    let jobs = requests.inner().clone();
    let store = db.inner().clone();
    let id = input.request_id.clone();
    let token = jobs.begin(&id)?;
    let limit = input.timeout_ms;
    tauri::async_runtime::spawn(async move {
        let _activity = neutron_core::power::Activity::begin();
        let task = generate(app, store, input, token.clone(), &events);
        let result = tokio::select! {
            biased;
            _ = token.cancelled() => Err("已停止生成".into()),
            result = async {
                if let Some(ms) = limit {
                    tokio::time::timeout(Duration::from_millis(ms), task).await
                        .map_err(|_| "生成超时".to_owned())?
                } else {
                    task.await
                }
            } => result
        };
        jobs.finish(&id);
        let terminal = match result {
            Ok(reply) => UtilityEvent::Done {
                text: reply.text,
                usage: reply.usage,
            },
            Err(message) => UtilityEvent::Error { message },
        };
        let _ = events.send(terminal);
    });
    Ok(())
}

#[tauri::command]
pub fn utility_abort(requests: State<'_, UtilityRequests>, request_id: String) {
    requests.abort(&request_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abort_is_scoped_to_the_request_and_duplicate_ids_do_not_replace_tokens() {
        let jobs = UtilityRequests::default();
        let first = jobs.begin("translate:1").unwrap();
        let other = jobs.begin("polish").unwrap();
        assert!(jobs.begin("translate:1").is_err());
        jobs.abort("translate:1");
        assert!(first.is_cancelled());
        assert!(!other.is_cancelled());
    }

    #[test]
    fn utility_parameters_cannot_redirect_a_stored_model() {
        let saved = settings::Settings::default();
        let mut model = saved.models[0].clone();
        model.max_tokens = Some(42);
        validate_model(&model, &saved).unwrap();
        model.endpoint = "https://other.invalid".into();
        assert!(validate_model(&model, &saved).is_err());
    }
}
