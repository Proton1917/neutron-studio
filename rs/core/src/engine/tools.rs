use super::{Approval, Control, Engine};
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
    async fn approve(
        &self,
        answer: &mut Message,
        call: &ToolCall,
        control: &Control,
    ) -> Result<bool, String> {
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
        // Re-read the user's permissions after the decision; revoking a tool takes effect immediately.
        let servers = mcp::load(&self.dir)?;
        let text = mcp::call_outcome(&servers, call, true, control.cancel.clone(), |event| {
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
            let enabled = answer.model.as_ref().is_some_and(|m| m.tools)
                && (call.name == PYTHON
                    || mcp::tools(&mcp::load(&self.dir)?)
                        .iter()
                        .any(|tool| tool.name == call.name));
            if !enabled || !call.arguments.is_object() {
                return Err("未启用该工具或参数无效，未执行调用".into());
            }

            let index=answer.segments.iter().position(|s|matches!(s,Segment::Tool{call:saved,status:ToolStatus::Pending,..} if saved==&call))
                .unwrap_or_else(|| {
                    answer.segments.push(Segment::Tool{call:call.clone(),status:ToolStatus::Pending,approved:None,result:None,image:None,progress:None});
                    answer.segments.len()-1
                });
            let approved = self.approve(answer, &call, control).await?;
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
                self.checkpoint(answer)?;
                match self.execute(answer, index, &call, control).await {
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
                    "用户拒绝了工具调用，工具未执行。请勿重复请求。".into(),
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
