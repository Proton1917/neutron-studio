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
            let mut parameters = json!({
                "type":"object", "properties":props, "additionalProperties":false
            });
            if !required.is_empty() {
                parameters["required"] = json!(required);
            }
            defs.push(Tool {
                name: name.into(),
                description: if zh { cn } else { en }.into(),
                parameters,
            });
        };
        if self.communication_enabled() {
            let routes = self.active_route_labels().join(", ");
            let inspect = if zh {
                format!("要查看的路线（可选，{routes}）")
            } else {
                format!("Optional route label ({routes})")
            };
            add(
                "check_peers",
                "查看各路公共近况栏、读取本路收件箱中的同伴消息，并查看共享工具验算结果。",
                "Inspect the shared status board across routes, read unread peer messages in your inbox, and view shared verification tool results.",
                json!({"route":{"type":"string","minLength":1,"description":inspect}}),
                &[],
            );
            if self.cfg.communication_mode == CommunicationMode::Tools {
                add(
                    "update_peer_status",
                    "更新当前路线的研究方向与已核查条件。",
                    "Post your current approach and verified conditions to the shared status board.",
                    json!({"text":string}),
                    &["text"],
                );
                let target = if zh {
                    format!("目标路线（{routes} 或 all）")
                } else {
                    format!("Target route ({routes} or all)")
                };
                add(
                    "send_peer_message",
                    "向其他推理路线发送具体的反例、核查问题或依据。",
                    "Send a concrete counterexample, verification question, or piece of evidence to other exploration routes.",
                    json!({
                        "to":{"type":"string","minLength":1,"description":target},
                        "kind":{"type":"string","enum":["counterexample","question","evidence"]},
                        "body":string
                    }),
                    &["to", "kind", "body"],
                );
            }
        }
        if self.claim_graph_enabled() {
            add(
                "propose_claim",
                "向全局命题图登记关键命题或引理（相近命题自动合并，卡点引理可设 blocking=true 供调度器评估动态增派路线）。",
                "Register a key claim or lemma in the global claim graph (near-duplicates merge; set blocking=true on hard lemmas so the scheduler may allocate an extra route).",
                json!({"statement":string,"depends_on":{"type":"array","items":string},"blocking":{"type":"boolean"},"evidence":{"type":"string"},"verifier_ref":{"type":"string"}}),
                &["statement"],
            );
            add(
                "refute_claim",
                "用具体反例或验算结果证伪指定命题，自动标脏下游依赖命题并通知受影响路线。",
                "Refute an existing claim with a concrete counterexample or verifier result; downstream dependent claims are marked stale automatically.",
                json!({"claim_id":string,"counterexample":string,"verifier_ref":{"type":"string"}}),
                &["claim_id", "counterexample"],
            );
            add(
                "query_graph",
                "查询全局命题与证据图的当前状态。",
                "Inspect the global claim & evidence graph.",
                json!({"filter":{"type":"string","enum":["all","active","blocking","verified","refuted","stale"]}}),
                &[],
            );
        }
        add(
            "submit_candidate",
            "提交本路经过推导与边界核查后的候选结论及核心依据。",
            "Submit this route's candidate conclusion and core supporting evidence after verification.",
            json!({
                "answer":{"type":"string","minLength":1,"description":if zh {"候选最终结论与必要条件说明"} else {"Candidate final answer"}},
                "evidence":{"type":"string","description":if zh {"关键推导步骤、取等点或反例验证"} else {"Key supporting evidence"}},
                "confidence":{"type":"string","enum":["high","medium","low"],"description":if zh {"结论把握程度"} else {"Confidence level"}}
            }),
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
