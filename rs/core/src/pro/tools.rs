use super::{CommunicationMode, CoordinatorAction, ProCoordinator, PromptLocale};
use crate::model::{Tool, ToolCall};
use serde_json::{Value, json};

impl ProCoordinator {
    pub(super) fn tools(&self) -> Vec<Tool> {
        let mut defs = Vec::new();
        if self.cfg.communication_mode == CommunicationMode::Draft {
            return defs;
        }
        let zh = self.cfg.locale == PromptLocale::Zh;
        let string = json!({"type":"string","minLength":1});
        let mut add = |name: &str, cn: &str, en: &str, props: Value, required: &[&str]| {
            defs.push(Tool {
                name: name.into(),
                description: if zh { cn } else { en }.into(),
                parameters: json!({
                    "type":"object", "properties":props, "required":required,
                    "additionalProperties":false
                }),
            });
        };
        if self.communication_enabled() {
            add(
                "check_peers",
                "查看近况栏、共享验算结果和未读消息。",
                "Read the shared board, verification results and unread peer messages.",
                json!({"route":string}),
                &[],
            );
            if self.cfg.communication_mode == CommunicationMode::Tools {
                add(
                    "update_peer_status",
                    "更新本路当前方向和已验条件。",
                    "Post your approach and verified conditions.",
                    json!({"text":string}),
                    &["text"],
                );
                add(
                    "send_peer_message",
                    "向指定路线或 all 发送反例、问题或依据。",
                    "Send a counterexample, question or evidence to a route label or all.",
                    json!({"to":string,"kind":{"type":"string","enum":["counterexample","question","evidence"]},"body":string}),
                    &["to", "kind", "body"],
                );
            }
        }
        if self.claim_graph_enabled() {
            add(
                "propose_claim",
                "登记命题，阻塞引理可设 blocking=true 以增派路线。",
                "Register a lemma. Mark blocking lemmas with blocking=true to request another route.",
                json!({"statement":string,"depends_on":{"type":"array","items":string},"blocking":{"type":"boolean"},"evidence":{"type":"string"},"verifier_ref":{"type":"string"}}),
                &["statement"],
            );
            add(
                "refute_claim",
                "提供具体反例以证伪命题并通知受影响路线。",
                "Refute a claim with a concrete counterexample and notify affected routes.",
                json!({"claim_id":string,"counterexample":string,"verifier_ref":{"type":"string"}}),
                &["claim_id", "counterexample"],
            );
            add(
                "query_graph",
                "查看命题与证据图。",
                "Inspect the claim and evidence graph.",
                json!({"filter":{"type":"string","enum":["all","active","blocking","verified","refuted","stale"]}}),
                &[],
            );
        }
        add(
            "submit_candidate",
            "提交经过边界核查的候选结论、关键依据和置信度。",
            "Submit a checked candidate answer, key evidence and confidence.",
            json!({"answer":string,"evidence":{"type":"string"},"confidence":{"type":"string","enum":["high","medium","low"]}}),
            &["answer"],
        );
        defs
    }

    pub(super) fn internal_call(
        &mut self,
        label: &str,
        step: u32,
        call: &ToolCall,
        now: f64,
        actions: &mut Vec<CoordinatorAction>,
    ) -> Result<(String, bool), String> {
        let args = &call.arguments;
        let name = call.name.as_str();
        let optional = |key: &str| args[key].as_str().map(|s| s.trim().to_owned());
        let text = |key: &str| {
            optional(key)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("协同推理工具 {name} 缺少必填参数 {key}"))
        };
        let allowed = match name {
            "propose_claim" | "refute_claim" | "query_graph" => self.claim_graph_enabled(),
            "update_peer_status" | "send_peer_message" => {
                self.communication_enabled()
                    && self.cfg.communication_mode == CommunicationMode::Tools
            }
            "submit_candidate" => true,
            "check_peers" => self.communication_enabled(),
            _ => false,
        };
        if !allowed || self.cfg.communication_mode == CommunicationMode::Draft {
            return Err("协同推理请求了未开放的工具，已阻止执行".into());
        }
        let result = match name {
            "propose_claim" => {
                let dependencies = args
                    .get("depends_on")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|_| "命题依赖应为编号列表")?;
                self.propose_claim(
                    label.into(),
                    step,
                    text("statement")?,
                    dependencies,
                    args["blocking"].as_bool(),
                    optional("evidence"),
                    optional("verifier_ref"),
                    now,
                )
            }
            "refute_claim" => self.refute_claim(
                label.into(),
                step,
                text("claim_id")?,
                text("counterexample")?,
                optional("verifier_ref"),
                now,
            ),
            "update_peer_status" => {
                return Ok((
                    self.update_peer_status(label.into(), step, text("text")?),
                    false,
                ));
            }
            "send_peer_message" => self.send_peer_message(
                label.into(),
                step,
                text("to")?,
                text("kind")?,
                text("body")?,
                now,
            ),
            _ => {
                let resolved =
                    self.resolve_tool_call(label.into(), step, name.into(), args.to_string());
                return Ok((
                    resolved.output.unwrap_or_default(),
                    resolved.candidate_accepted.unwrap_or(false),
                ));
            }
        };
        actions.extend(result.actions);
        Ok((result.output, false))
    }
}
