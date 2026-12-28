use super::{Approval, Control, Engine, timing};
use crate::{mcp, model::*, python::PythonOutput, recovery};
use serde_json::json;
use tokio::sync::oneshot;

const PYTHON: &str = "python_execute";

pub(super) fn catalog(servers: &[mcp::Server]) -> Vec<Tool> {
    let mut tools = vec![Tool {
        name: PYTHON.into(),
        description: "Execute Python 3.14 offline in an isolated Pyodide worker after approval. NumPy, SymPy, Matplotlib and the standard library are available. Use print for the result. Each call has a fresh namespace.".into(),
        parameters: json!({
            "type":"object",
            "properties":{
                "code":{"type":"string","minLength":1,"description":"Python code to run"},
                "context":{"type":"object","description":"Optional bindings for the script"},
                "timeout":{"type":"integer","minimum":1000,"maximum":600000,
                    "description":"Total milliseconds including startup and queue time. Default 60000."}
            },
            "required":["code"]
        }),
    }];
    tools.extend(mcp::tools(servers));
    tools
}

impl Engine {
    fn may_auto_approve(
        &self,
        topic_id: &str,
        server: &mcp::Server,
        tool: &mcp::ExternalTool,
    ) -> bool {
        let Some(id) = server.id.as_deref() else {
            return false;
        };
        if !tool.allows_automatic() {
            return false;
        }
        let Ok(topic) = self.store.topic(topic_id) else {
            return false;
        };
        let key = format!("assistant:{}", topic.assistant_id);
        let Ok(Some(assistant)) = self.preferences.record("library", &key) else {
            return false;
        };
        if !assistant["deletedAt"].is_null() {
            return false;
        }
        match assistant["settings"]["mcpMode"].as_str() {
            Some("auto") => true,
            Some("manual") => assistant["mcpServerIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|s| s == id)),
            _ => false,
        }
    }

    async fn approve(
        &self,
        answer: &mut Message,
        call: &ToolCall,
        control: &Control,
    ) -> Result<super::Decision, String> {
        let (decision, approval) = oneshot::channel();
        *control.pending.lock().unwrap() = Some(Approval {
            call_id: call.id.clone(),
            decision,
        });
        answer.status = Status::Approval;
        self.checkpoint(answer)?;
        tokio::select! {
            biased;
            _ = control.cancel.cancelled() => Err("已停止".into()),
            decision = approval => decision.map_err(|_|"审批未完成".into()),
        }
    }

    async fn execute(
        &self,
        answer: &mut Message,
        index: usize,
        call: &ToolCall,
        control: &Control,
        automatic: bool,
    ) -> Result<PythonOutput, mcp::CallError> {
        if call.name == PYTHON {
            return self
                .python
                .execute(call.arguments.clone(), control.cancel.clone())
                .await
                .map_err(|error| {
                    if control.cancel.is_cancelled() {
                        mcp::CallError::Cancelled(error)
                    } else {
                        mcp::CallError::Failed(error)
                    }
                });
        }
        if let Some(model) = answer.model.as_ref()
            && crate::web::enabled(model, &call.name).is_some()
        {
            let assistant = self.store.topic(&answer.topic_id)?.assistant_id;
            let model = model.clone();
            let lookup = crate::web::execute(
                &self.preferences,
                &self.dir,
                &assistant,
                &model,
                call,
                |event| {
                    if let Segment::Tool { progress, .. } = &mut answer.segments[index] {
                        *progress = Some(event);
                    }
                    answer.sequence += 1;
                    (self.emit)(answer);
                },
            );
            return tokio::select! {
                biased;
                _ = control.cancel.cancelled() => Err(mcp::CallError::Cancelled("已停止网络工具".into())),
                result = lookup => result.map(|text| PythonOutput { text, image: None, failed: false })
                    .map_err(mcp::CallError::Failed),
            };
        }
        // Re-read the user's permissions after the decision; revoking a tool takes effect immediately.
        let servers = mcp::load(&self.dir)?;
        let topic_id = answer.topic_id.clone();
        let check = |origin: &mcp::Server, definition: &mcp::ExternalTool| {
            let current = mcp::load(&self.dir)?;
            let (server, tool) =
                mcp::find_tool(&current, &call.name).ok_or("工具已停用，未执行调用。")?;
            if origin.id != server.id
                || origin.config.endpoint != server.config.endpoint
                || !definition.same_definition(tool)
                || (automatic && !self.may_auto_approve(&topic_id, server, tool))
            {
                return Err("工具来源或批准设置已变更，未执行调用。".to_string());
            }
            Ok(())
        };
        let text = mcp::call_checked(&servers, call, control.cancel.clone(), check, |event| {
            if let Segment::Tool { progress, .. } = &mut answer.segments[index] {
                *progress = Some(event);
            }
            answer.sequence += 1;
            (self.emit)(answer);
        })
        .await?;
        Ok(PythonOutput {
            text,
            image: None,
            failed: false,
        })
    }

    pub(super) async fn finish_tools(
        &self,
        answer: &mut Message,
        control: &Control,
    ) -> Result<(), String> {
        loop {
            let Some(turn) = answer.rounds.last() else {
                return Ok(());
            };
            let Some(call) = turn.calls.get(turn.results.len()).cloned() else {
                return Ok(());
            };
            if control.cancel.is_cancelled() {
                return Err("已停止".into());
            }
            if let Some(saved) = recovery::reusable(answer, &call)? {
                answer.rounds.last_mut().unwrap().results.push(saved);
                self.checkpoint(answer)?;
                continue;
            }
            let web = answer.pro.is_none()
                && answer
                    .model
                    .as_ref()
                    .is_some_and(|m| crate::web::enabled(m, &call.name).is_some());
            let enabled = web
                || answer.model.as_ref().is_some_and(|m| m.tools)
                    && answer
                        .tool_names
                        .as_ref()
                        .is_none_or(|names| names.contains(&call.name));
            if !enabled || !call.arguments.is_object() {
                return Err("未启用该工具或参数无效，未执行调用".into());
            }
            let automatic = if web {
                true
            } else if call.name == PYTHON {
                false
            } else {
                let servers = mcp::load(&self.dir)?;
                let (server, tool) = mcp::find_tool(&servers, &call.name)
                    .ok_or("未启用该工具或工具已变更，未执行调用")?;
                answer.tool_names.is_some() && self.may_auto_approve(&answer.topic_id, server, tool)
            };

            let index=answer.segments.iter().position(|s|matches!(s,Segment::Tool{call:saved,status:ToolStatus::Pending,..} if saved==&call))
                .unwrap_or_else(|| {
                    answer.segments.push(Segment::Tool{call:call.clone(),status:ToolStatus::Pending,approved:None,result:None,image:None,progress:None});
                    answer.segments.len()-1
                });
            let decision = if automatic {
                super::Decision {
                    allow: true,
                    reason: None,
                    updated_input: None,
                }
            } else {
                timing::start_tool(answer, &call, SpanKind::ApprovalWait);
                let decision = self.approve(answer, &call, control).await;
                timing::end_tool(answer);
                decision?
            };
            let approved = decision.allow;
            let mut call = call;
            if let Some(input) = decision.updated_input {
                call.arguments = input;
                if let Segment::Tool { call: saved, .. } = &mut answer.segments[index] {
                    *saved = call.clone();
                }
            }
            let (status, content, image) = if approved {
                if control.cancel.is_cancelled() {
                    return Err("已停止".into());
                }
                if let Segment::Tool {
                    approved, status, ..
                } = &mut answer.segments[index]
                {
                    *approved = Some(true);
                    *status = ToolStatus::Running;
                }
                answer.status = Status::Running;
                timing::start_tool(answer, &call, SpanKind::ToolExecution);
                if let Err(error) = self.checkpoint(answer) {
                    timing::end_tool(answer);
                    return Err(error);
                }
                let execution = self.execute(answer, index, &call, control, automatic).await;
                timing::end_tool(answer);
                match execution {
                    Ok(output) => (
                        if output.failed {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Success
                        },
                        output.text,
                        output.image,
                    ),
                    Err(mcp::CallError::Uncertain(reason)) => (ToolStatus::Uncertain, reason, None),
                    Err(mcp::CallError::Cancelled(reason)) => (ToolStatus::Cancelled, reason, None),
                    Err(mcp::CallError::Failed(reason)) => (ToolStatus::Failed, reason, None),
                }
            } else {
                (
                    ToolStatus::Rejected,
                    decision
                        .reason
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| format!("用户拒绝执行工具，理由：{s}"))
                        .unwrap_or_else(|| "用户拒绝了工具调用，工具未执行。请勿重复请求。".into()),
                    None,
                )
            };

            // One durable write links the displayed output, approval and the exact protocol result.
            let result = ToolResult {
                id: call.id.clone(),
                name: call.name.clone(),
                content: content.clone(),
                failed: status != ToolStatus::Success,
            };
            answer.segments[index] = Segment::Tool {
                call,
                status,
                approved: Some(approved),
                result: Some(content),
                image,
                progress: None,
            };
            answer.rounds.last_mut().unwrap().results.push(result);
            answer.status = Status::Streaming;
            self.checkpoint(answer)?;
            if status == ToolStatus::Uncertain {
                return Err("工具执行结果未知，请核实外部状态。".into());
            }
        }
    }
}

#[cfg(test)]
#[path = "../web/roundtrip.rs"]
mod web_roundtrip;
