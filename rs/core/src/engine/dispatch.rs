use super::{Engine, answer_for, id, now, stream::PreparedHistory};
use crate::{attachments, model::*, recovery, settings};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatSubmission {
    pub topic_id: String,
    pub parent_anchor_id: Option<String>,
    pub question_id: Option<String>,
    pub fork_source_id: Option<String>,
    pub append_to_live_group_message_id: Option<String>,
    pub text: String,
    pub initial_title: Option<String>,
    pub attachments: Vec<Attachment>,
    pub models: Vec<ModelConfig>,
    pub pro: bool,
    pub pro_summary_model: Option<ModelConfig>,
    pub system: Option<String>,
    pub max_messages: Option<usize>,
    pub tool_names: Option<Vec<String>>,
    pub reserved: bool,
    pub steer: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Reservation {
    pub question_id: String,
    pub answer_ids: Vec<String>,
}

#[derive(Default)]
pub(super) struct Waiting {
    next: VecDeque<Message>,
    failed: bool,
}

fn check_model(model: &ModelConfig, saved: &settings::Settings) -> Result<(), String> {
    let original = saved
        .models
        .iter()
        .find(|m| m.id == model.id)
        .ok_or("当前模型已被移除，请重新选择")?;
    if original.endpoint.trim_end_matches('/') != model.endpoint.trim_end_matches('/')
        || original.protocol != model.protocol
        || original.model != model.model
    {
        return Err("供应商地址、协议或模型已变更，请重新选择".into());
    }
    settings::Settings {
        models: vec![model.clone()],
        default_model: model.id.clone(),
        proxy: None,
    }
    .validate()
}

impl Engine {
    fn topic_live(&self, id: &str) -> bool {
        self.active
            .lock()
            .unwrap()
            .values()
            .any(|c| c.topic_id == id)
    }

    pub fn chat_send(self: &Arc<Self>, mut input: ChatSubmission) -> Result<Reservation, String> {
        let saved = self.settings.load(&self.dir)?;
        if input.models.is_empty() {
            return Err("请选择回答模型".into());
        }
        if input.pro && input.models.len() != 1 {
            return Err("协同推理一次使用一个模型".into());
        }
        let mut seen = HashSet::new();
        for model in &input.models {
            if !seen.insert(&model.id) {
                return Err("同一模型不能重复选择".into());
            }
            check_model(model, &saved)?;
            if input.pro && model.effort.as_deref() == Some("pro") {
                return Err("模型原生 Pro 不能与协同推理同时启用".into());
            }
        }
        let summary = input
            .pro_summary_model
            .as_ref()
            .filter(|model| input.pro && check_model(model, &saved).is_ok());
        let mut waiting = self.waiting.lock().unwrap();
        let topic = self.store.topic(&input.topic_id)?;
        if topic.archived {
            return Err("请先恢复归档话题".into());
        }
        let live = self.topic_live(&topic.id);
        let append = input.append_to_live_group_message_id.as_deref();
        let reuse = input.question_id.is_some();
        let steer = live && input.steer;
        let fork = input.fork_source_id.as_deref();
        if fork.is_some() && (reuse || input.reserved || input.steer || append.is_some()) {
            return Err("编辑重发不能同时复用问题或加入其他分支".into());
        }
        if live && append.is_none() && !steer {
            return Err("当前话题仍在生成，请等本轮结束".into());
        }
        if steer && (reuse || input.reserved || append.is_some()) {
            return Err("当前回答结束前不能切换分支".into());
        }
        if !live {
            waiting.remove(&topic.id);
        }
        let mut question = if let Some(q) = input.question_id {
            let old = self.store.message(&q)?;
            if old.topic_id != topic.id
                || old.role != Role::User
                || old.awaiting_input
                || old.context_boundary
            {
                return Err("找不到对应的原问题".into());
            }
            old
        } else {
            if input.text.trim().is_empty() && input.attachments.is_empty() {
                return Err("请输入问题或添加附件".into());
            }
            let mut q = Message {
                id: id(),
                topic_id: topic.id.clone(),
                role: Role::User,
                created_at: now(),
                parent_id: if fork.is_some() {
                    input.parent_anchor_id
                } else {
                    input
                        .parent_anchor_id
                        .or_else(|| topic.active_leaf_id.clone())
                },
                segments: vec![Segment::Text { text: input.text }],
                attachments: input.attachments,
                ..Default::default()
            };
            if fork.is_none() && (input.reserved || q.parent_id == topic.active_leaf_id) {
                self.store.prepare_question(&mut q)?;
            }
            if q.awaiting_input != input.reserved {
                return Err("待填写分支已变更，请重新选择".into());
            }
            q
        };
        if append.is_some() && (!reuse || !live || input.models.len() != 1) {
            return Err("请选择一个正在生成的回答".into());
        }
        let group = (input.models.len() > 1).then(id);
        let system = match input.system {
            Some(prompt) => prompt,
            None => self.store.assistant(&topic.assistant_id)?.prompt,
        };
        let mut answers = Vec::with_capacity(input.models.len());
        if steer {
            input.models.truncate(1);
        }
        let files = attachments::model_files(&question.attachments)?;
        for model in input.models {
            attachments::validate_model(&model, &files)?;
            let mut answer = answer_for(
                &question,
                model,
                system.clone(),
                input.pro,
                summary,
                group.clone(),
            );
            answer.tool_names = input.tool_names.clone();
            answer.max_messages = input.max_messages.filter(|v| *v > 0);
            answers.push(answer);
        }
        if steer {
            let answer = answers.remove(0);
            question.model = answer.model.clone();
            self.store.enqueue_question(&question)?;
            waiting.entry(topic.id).or_default().next.push_back(answer);
            return Ok(Reservation {
                question_id: question.id,
                answer_ids: Vec::new(),
            });
        }
        // A follow-up can include files that are absent from the current composer. Project the
        // selected path once for the group, then pass this same history to the provider workers.
        let mut histories = Vec::new();
        if let Some(parent) = question.parent_id.as_deref()
            && answers[0].max_messages != Some(1)
            && answers.iter().filter_map(|a| a.model.as_ref()).any(|m| {
                !m.vision || !m.pdf || matches!(m.protocol, Protocol::DeepSeek | Protocol::Xai)
            })
        {
            let models: Vec<_> = answers.iter().filter_map(|a| a.model.as_ref()).collect();
            let limit = answers[0].max_messages.map(|n| n - 1);
            let paths = self.store.history_windows(parent, &models, limit, false)?;
            let mut conflicts = Vec::new();
            for (index, (model, mut turns)) in models.iter().zip(paths).enumerate() {
                if turns
                    .iter()
                    .any(|t| attachments::validate_model(model, &t.attachments).is_err())
                {
                    conflicts.push(index);
                }
                recovery::append_history(&mut turns, &question, model, false)?;
                histories.push(PreparedHistory { turns, first: None });
            }
            if !conflicts.is_empty() {
                // Tool definitions affect the compression budget. Resolve them outside the queue lock.
                drop(waiting);
                for index in conflicts {
                    self.check_history(&answers[index], &mut histories[index])?;
                }
                waiting = self.waiting.lock().unwrap();
                if self.topic_live(&topic.id) != live
                    || self.store.topic(&topic.id)?.active_leaf_id != topic.active_leaf_id
                {
                    return Err("话题已变化，请重新发送".into());
                }
            }
        }
        if let Some(anchor) = append {
            self.store.append_parallel(anchor, &mut answers[0])?;
        } else if let Some(source) = fork {
            self.store.begin_fork(source, &mut question, &answers)?;
        } else {
            self.store.begin_chat(
                (!reuse).then_some(&question),
                &mut answers,
                input.initial_title.as_deref(),
            )?;
        }
        let result = Reservation {
            question_id: question.id,
            answer_ids: answers.iter().map(|a| a.id.clone()).collect(),
        };
        let mut contexts = histories.into_iter();
        for answer in answers {
            self.launch(answer, false, contexts.next())?;
        }
        drop(waiting);
        Ok(result)
    }

    pub(super) fn has_steer(&self, topic_id: &str) -> bool {
        self.waiting
            .lock()
            .unwrap()
            .get(topic_id)
            .is_some_and(|q| !q.failed && !q.next.is_empty())
    }

    pub(super) fn settled(self: &Arc<Self>, answer: &Message) {
        let mut queues = self.waiting.lock().unwrap();
        let topic = &answer.topic_id;
        let live = {
            let mut active = self.active.lock().unwrap();
            active.remove(&answer.id);
            active.values().any(|c| c.topic_id == *topic)
        };
        (self.emit)(answer);
        let Some(queue) = queues.get_mut(topic) else {
            return;
        };
        queue.failed |= answer.status != Status::Complete;
        if live {
            return;
        }
        if queue.failed {
            queues.remove(topic);
            return;
        }
        let Some(next) = queue.next.pop_front() else {
            queues.remove(topic);
            return;
        };
        let later = queue.next.front().and_then(|q| q.parent_id.as_deref());
        if let Err(error) = self
            .store
            .start_queued(&next, later)
            .and_then(|_| self.launch(next.clone(), false, None))
        {
            queues.remove(topic);
            let mut failed = next;
            failed.status = Status::Error;
            failed.error = Some(error);
            (self.emit)(&failed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_id_cannot_redirect_key_to_another_origin() {
        let s = settings::Settings::default();
        let mut m = s.models[0].clone();
        m.max_tokens = Some(96);
        check_model(&m, &s).unwrap();
        m.endpoint = "https://example.invalid/v1".into();
        assert!(check_model(&m, &s).is_err());
    }
}
