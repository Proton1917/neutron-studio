//! Runs belong to answers. The window can change topics without moving their cancellation or approval handles.
mod dispatch;
pub use dispatch::{ChatSubmission, Reservation};
mod stream;
pub(crate) mod timing;
mod tools;

use crate::{model::*, python::PythonScheduler, settings, store::Store};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub id: String,
    pub effort: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Submission {
    pub topic_id: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub models: Vec<Choice>,
    pub pro: bool,
    pub edit_id: Option<String>,
}

struct Decision {
    allow: bool,
    reason: Option<String>,
    updated_input: Option<serde_json::Value>,
}

struct Approval {
    call_id: String,
    decision: oneshot::Sender<Decision>,
}

#[derive(Default)]
struct Control {
    topic_id: String,
    cancel: CancellationToken,
    pending: Mutex<Option<Approval>>,
}

pub struct Engine {
    settings: Arc<settings::SettingsCache>,
    waiting: Mutex<HashMap<String, dispatch::Waiting>>,
    preferences: Arc<Store>,
    store: Arc<Store>,
    dir: PathBuf,
    python: PythonScheduler,
    active: Mutex<HashMap<String, Arc<Control>>>,
    emit: Box<dyn Fn(&Message) + Send + Sync>,
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn answer_for(
    question: &Message,
    mut model: ModelConfig,
    system: String,
    pro: bool,
    summary_model: Option<&ModelConfig>,
    group_id: Option<String>,
) -> Message {
    let usage_pricing = if let Some(serde_json::Value::Object(options)) = &mut model.options {
        let snapshot = options.remove("usagePricing");
        if options.is_empty() {
            model.options = None;
        }
        snapshot
    } else {
        None
    };
    Message {
        usage_pricing,
        id: id(),
        parent_id: Some(question.id.clone()),
        topic_id: question.topic_id.clone(),
        attempt_id: id(),
        role: Role::Assistant,
        created_at: now(),
        status: Status::Streaming,
        remaining_rounds: model.max_tool_rounds,
        model: Some(model),
        system,
        group_id,
        pro: pro.then(|| serde_json::json!({"summaryModel":summary_model})),
        ..Default::default()
    }
}

impl Engine {
    pub fn new(
        store: Arc<Store>,
        dir: PathBuf,
        python: PythonScheduler,
        emit: impl Fn(&Message) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::with_preferences(store.clone(), store, dir, python, emit)
    }

    pub fn with_preferences(
        store: Arc<Store>,
        preferences: Arc<Store>,
        dir: PathBuf,
        python: PythonScheduler,
        emit: impl Fn(&Message) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            settings: Arc::default(),
            waiting: Mutex::default(),
            preferences,
            store,
            dir,
            python,
            active: Mutex::default(),
            emit: Box::new(emit),
        })
    }

    pub fn send(self: &Arc<Self>, input: Submission) -> Result<(), String> {
        let topic = self.store.topic(&input.topic_id)?;
        if topic.archived {
            return Err("请先恢复归档话题".into());
        }
        let mut question = Message {
            id: id(),
            topic_id: topic.id.clone(),
            parent_id: topic.active_leaf_id,
            role: Role::User,
            created_at: now(),
            segments: vec![Segment::Text { text: input.text }],
            attachments: input.attachments,
            ..Default::default()
        };
        if let Some(edit) = input.edit_id {
            let old = self.store.message(&edit)?;
            if old.status.is_active() || old.topic_id != topic.id {
                return Err("请先停止生成后在原话题编辑".into());
            }
            if old.role == Role::Assistant {
                if question.text().trim().is_empty() {
                    return Err("回答不能为空".into());
                }
                // An edit is a new authored branch. Provider signatures describe the original answer only.
                question.parent_id = old.parent_id;
                question.role = Role::Assistant;
                question.model = old.model;
                question.system = old.system;
                question.attachments.clear();
                return self.store.begin(None, &[question]);
            }
            question.parent_id = old.parent_id;
            question.attachments = old.attachments;
        } else {
            self.store.prepare_question(&mut question)?;
        }
        if question.text().trim().is_empty() && question.attachments.is_empty() {
            return Err("请输入问题或添加附件".into());
        }
        if input.models.is_empty() {
            return Err("请选择回答模型".into());
        }
        if input.pro && input.models.len() != 1 {
            return Err("协同推理一次使用一个模型".into());
        }

        let settings = settings::load(&self.dir)?;
        let prompt = self.store.assistant(&topic.assistant_id)?.prompt;
        let group = (input.models.len() > 1).then(id);
        let mut seen = HashSet::new();
        let mut answers = Vec::new();
        let files = crate::attachments::model_files(&question.attachments)?;
        for selected in input.models {
            if !seen.insert(selected.id.clone()) {
                return Err("同一个模型配置不能重复选择".into());
            }
            let mut model = settings
                .models
                .iter()
                .find(|m| m.id == selected.id)
                .ok_or("模型配置已变更，请重新选择")?
                .clone();
            model.effort = selected.effort;
            if input.pro && model.effort.as_deref() == Some("pro") {
                return Err("模型原生 Pro 不能与协同推理同时启用".into());
            }
            crate::attachments::validate_model(&model, &files)?;
            answers.push(answer_for(
                &question,
                model,
                prompt.clone(),
                input.pro,
                settings
                    .models
                    .iter()
                    .find(|m| m.id == settings.default_model),
                group.clone(),
            ));
        }
        self.store.begin(Some(&question), &answers)?;
        for answer in answers {
            self.launch(answer, false, None)?;
        }
        Ok(())
    }

    pub fn regenerate(self: &Arc<Self>, message_id: &str) -> Result<(), String> {
        let old = self.finished_answer(message_id)?;
        let question = self
            .store
            .message(old.parent_id.as_deref().ok_or("找不到原始问题")?)?;
        let settings = old
            .pro
            .is_some()
            .then(|| settings::load(&self.dir))
            .transpose()?;
        let mut answer = answer_for(
            &question,
            old.model.ok_or("原回答缺少模型信息")?,
            old.system,
            old.pro.is_some(),
            settings
                .as_ref()
                .and_then(|s| s.models.iter().find(|m| m.id == s.default_model)),
            None,
        );
        answer.usage_pricing = old.usage_pricing;
        self.store.begin(None, std::slice::from_ref(&answer))?;
        self.launch(answer, false, None)
    }

    fn finished_answer(&self, message_id: &str) -> Result<Message, String> {
        let old = self.store.message(message_id)?;
        if old.role != Role::Assistant || old.status.is_active() {
            return Err("请选择已停止生成的回答".into());
        }
        if self.store.topic(&old.topic_id)?.archived {
            return Err("请先恢复归档话题".into());
        }
        Ok(old)
    }

    pub fn resume(self: &Arc<Self>, message_id: &str) -> Result<(), String> {
        let mut answer = self.finished_answer(message_id)?;
        if answer.status == Status::Complete {
            return Err("回答已经完成".into());
        }
        crate::recovery::check_tool_resume(&answer)?;
        answer.status = Status::Streaming;
        answer.attempt_id = id();
        answer.error = None;
        timing::begin(&mut answer, true);
        self.store.save(&mut answer)?;
        self.launch(answer, true, None)
    }

    fn launch(
        self: &Arc<Self>,
        mut answer: Message,
        continuation: bool,
        history: Option<stream::PreparedHistory>,
    ) -> Result<(), String> {
        let control = Arc::new(Control {
            topic_id: answer.topic_id.clone(),
            ..Default::default()
        });
        let engine = self.clone();
        {
            let mut jobs = self.active.lock().unwrap();
            if jobs.contains_key(&answer.id) {
                return Err("该回答正在生成".into());
            }
            jobs.insert(answer.id.clone(), control.clone());
        }
        if !continuation {
            timing::begin(&mut answer, false);
        }
        (self.emit)(&answer);
        tokio::spawn(async move {
            let _activity = crate::power::Activity::begin();
            let result = engine
                .run(&mut answer, &control, continuation, history)
                .await;
            timing::complete(&mut answer);
            if control.cancel.is_cancelled() {
                answer.status = Status::Stopped;
                answer.error = None;
            } else if let Err(reason) = result {
                if answer.status.is_active() {
                    answer.status = Status::Error;
                }
                answer.error = Some(reason);
            } else {
                answer.status = Status::Complete;
                answer.error = None;
            }
            answer.sequence += 1;
            if let Err(error) = engine.store.save(&mut answer) {
                answer.status = Status::Error;
                answer.error = Some(format!("进度未能保存。{error}"));
            }
            engine.settled(&answer);
        });
        Ok(())
    }

    /// Dispose of the temporary topic in the same critical section as new admissions.
    pub fn discard_temporary(&self, topic_id: &str) -> Result<(), String> {
        let mut waiting = self.waiting.lock().unwrap();
        self.store.discard_temporary_topic(topic_id)?;
        waiting.remove(topic_id);
        for job in self
            .active
            .lock()
            .unwrap()
            .values()
            .filter(|job| job.topic_id == topic_id)
        {
            job.cancel.cancel();
        }
        Ok(())
    }

    pub fn stop(&self, message_id: &str) {
        if let Some(job) = self.active.lock().unwrap().get(message_id) {
            job.cancel.cancel();
        }
    }

    pub fn decide(&self, message_id: &str, call_id: &str, allow: bool) -> Result<(), String> {
        self.respond(message_id, call_id, allow, None, None)
    }

    pub fn respond(
        &self,
        message_id: &str,
        call_id: &str,
        allow: bool,
        reason: Option<String>,
        updated_input: Option<serde_json::Value>,
    ) -> Result<(), String> {
        if updated_input
            .as_ref()
            .is_some_and(|v| !allow || !v.is_object())
        {
            return Err("审批参数必须是有效的对象".into());
        }
        let job = self
            .active
            .lock()
            .unwrap()
            .get(message_id)
            .cloned()
            .ok_or("该回答已停止")?;
        let approval = job
            .pending
            .lock()
            .unwrap()
            .take_if(|a| a.call_id == call_id)
            .ok_or("这次审批已失效")?;
        approval
            .decision
            .send(Decision {
                allow,
                reason,
                updated_input,
            })
            .map_err(|_| "工具请求已取消".to_owned())
    }

    fn checkpoint(&self, answer: &mut Message) -> Result<(), String> {
        answer.sequence += 1;
        self.store.save(answer)?;
        (self.emit)(answer);
        Ok(())
    }
}

#[test]
fn pricing_is_saved_on_the_answer_without_changing_the_model_or_wire_parameters() {
    use serde_json::json;
    let price = json!({"snapshot":null,"reportedCurrency":"USD"});
    for options in [None, Some(json!({"serviceTier":"default"}))] {
        let mut model = ModelConfig {
            options: options.clone(),
            ..Default::default()
        };
        model.options.get_or_insert_with(|| json!({}))["usagePricing"] = price.clone();
        let answer = answer_for(&Message::default(), model, String::new(), false, None, None);
        assert_eq!(answer.model.unwrap().options, options);
        assert_eq!(answer.usage_pricing.as_ref(), Some(&price));
    }
}
