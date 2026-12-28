use super::*;
use crate::model::{Completion, Delta};
use crate::transport::SseFrame;

fn frame(event: Value) -> SseFrame {
    SseFrame {
        event: event["type"].as_str().map(str::to_owned),
        data: event.to_string(),
    }
}

fn start() -> Decoder {
    let mut decoder = Decoder::default();
    decoder.push(frame(json!({"type":"message_start","message":{"content":[],"usage":{
        "input_tokens":12,"output_tokens":1,"cache_read_input_tokens":5,"cache_creation_input_tokens":2
    }}}))).unwrap();
    decoder
}

fn block(decoder: &mut Decoder, index: usize, block: Value, deltas: Vec<Value>) -> Vec<Delta> {
    let mut out = decoder
        .push(frame(
            json!({"type":"content_block_start","index":index,"content_block":block}),
        ))
        .unwrap();
    for delta in deltas {
        out.extend(
            decoder
                .push(frame(
                    json!({"type":"content_block_delta","index":index,"delta":delta}),
                ))
                .unwrap(),
        );
    }
    decoder
        .push(frame(json!({"type":"content_block_stop","index":index})))
        .unwrap();
    out
}

fn end(mut decoder: Decoder, reason: &str) -> Result<Completion, String> {
    decoder.push(frame(
        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{
            "output_tokens":14,"output_tokens_details":{"thinking_tokens":4}
        }}),
    ))?;
    decoder.push(frame(json!({"type":"message_stop"})))?;
    decoder.finish()
}

fn tool_round() -> Completion {
    let mut decoder = start();
    let thinking = block(
        &mut decoder,
        0,
        json!({"type":"thinking","thinking":""}),
        vec![
            json!({"type":"thinking_delta","thinking":"先枚举"}),
            json!({"type":"signature_delta","signature":"part-"}),
            json!({"type":"signature_delta","signature":"two"}),
        ],
    );
    assert!(matches!(thinking.as_slice(), [Delta::Thinking(s)] if s == "先枚举"));
    assert!(
        block(
            &mut decoder,
            1,
            json!({"type":"redacted_thinking","data":"opaque"}),
            vec![]
        )
        .is_empty()
    );
    block(
        &mut decoder,
        2,
        json!({"type":"text","text":"交给"}),
        vec![json!({"type":"text_delta","text":"工具"})],
    );
    let tool = block(
        &mut decoder,
        3,
        json!({"type":"tool_use","id":"call1","name":"enumerate","input":{}}),
        vec![
            json!({"type":"input_json_delta","partial_json":"{\"题\":\"矩"}),
            json!({"type":"input_json_delta","partial_json":"形\"}"}),
        ],
    );
    assert!(
        matches!(tool.as_slice(), [Delta::Tool { id:Some(id), .. }, Delta::Tool { .. }, Delta::Tool { .. }] if id == "call1")
    );
    block(
        &mut decoder,
        4,
        json!({"type":"tool_use","id":"call2","name":"clock","input":{}}),
        vec![],
    );
    end(decoder, "tool_use").unwrap()
}

#[test]
fn signed_tool_round_preserves_order_and_cumulative_usage() {
    let done = tool_round();
    assert_eq!(done.finish_reason, "tool_use");
    assert_eq!(
        (
            done.usage.input,
            done.usage.output,
            done.usage.cached,
            done.usage.cache_written,
            done.usage.reasoning
        ),
        (19, 14, 5, Some(2), 4)
    );
    assert_eq!(done.text, "交给工具");
    assert_eq!(done.thinking, "先枚举");
    assert_eq!(done.raw[0]["signature"], "part-two");
    assert_eq!(done.raw[1]["data"], "opaque");
    assert_eq!(done.raw[2]["text"], "交给工具");
    assert_eq!(done.raw[3]["input"], json!({"题":"矩形"}));
    assert_eq!(done.calls.len(), 2);
    assert_eq!(done.calls[0].arguments, json!({"题":"矩形"}));
    assert_eq!(done.calls[1].id, "call2");
    assert_eq!(done.calls[1].arguments, json!({}));
}

#[test]
fn partial_tools_cannot_run_even_after_message_stop() {
    for reason in [
        "max_tokens",
        "model_context_window_exceeded",
        "tool_use",
        "end_turn",
    ] {
        let mut decoder = start();
        block(
            &mut decoder,
            0,
            json!({"type":"text","text":"已完成部分"}),
            vec![],
        );
        block(
            &mut decoder,
            1,
            json!({"type":"tool_use","name":"clock","id":"pending","input":{}}),
            vec![json!({"type":"input_json_delta","partial_json":"{\"tz\":"})],
        );
        let result = end(decoder, reason);
        if matches!(reason, "tool_use" | "end_turn") {
            assert!(result.is_err());
        } else {
            let done = result.unwrap();
            assert!(done.truncated && done.calls.is_empty());
            assert_eq!(done.text, "已完成部分");
            assert_eq!(done.raw.as_array().unwrap().len(), 1);
        }
    }
}

#[test]
fn error_event_takes_precedence_over_the_nested_error_type() {
    let mut decoder = start();
    let error = decoder
        .push(SseFrame {
            event: Some("error".into()),
            data:
                json!({"type":"rate_limit_error","message":"PRIVATE","usage":{"output_tokens":9}})
                    .to_string(),
        })
        .unwrap_err();
    assert!(error.contains("rate_limit_error") && !error.contains("PRIVATE"));
    let receipt = decoder.take_error_usage().unwrap();
    assert_eq!((receipt.input, receipt.output), (19, 9));
}

#[test]
fn merged_stop_must_not_undo_a_length_limit_and_dispatch_a_tool() {
    let mut decoder = start();
    block(
        &mut decoder,
        0,
        json!({"type":"tool_use","id":"t","name":"lookup","input":{}}),
        vec![],
    );
    decoder
        .push(frame(
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
        ))
        .unwrap();
    decoder.push(frame(json!({"type":"message_stop","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":10}}))).unwrap();
    let result = decoder.finish().unwrap();
    assert!(result.truncated && result.calls.is_empty());
    assert_eq!(result.usage.output, 10);
}

#[test]
fn combined_message_stop_keeps_the_last_receipt_and_reason() {
    let mut decoder = start();
    block(
        &mut decoder,
        0,
        json!({"type":"text","text":"共 120 种"}),
        vec![],
    );
    let emitted = decoder
        .push(frame(json!({
            "type":"message_stop","delta":{"stop_reason":"max_tokens"},
            "usage":{"output_tokens":15,"output_tokens_details":{"thinking_tokens":5}}
        })))
        .unwrap();
    let result = decoder.finish().unwrap();
    assert!(result.truncated);
    assert_eq!(result.finish_reason, "max_tokens");
    assert_eq!(result.text, "共 120 种");
    assert_eq!(
        (
            result.usage.input,
            result.usage.output,
            result.usage.reasoning
        ),
        (19, 15, 5)
    );
    assert_eq!(emitted, [Delta::Usage(result.usage)]);
}

#[test]
fn incomplete_stream_and_redacted_server_errors() {
    let mut decoder = start();
    decoder
        .push(frame(
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
        ))
        .unwrap();
    assert!(decoder.finish().err().unwrap().contains("message_stop"));
    let mut decoder = start();
    decoder.push(frame(json!({"type":"message_stop"}))).unwrap();
    assert!(decoder.finish().err().unwrap().contains("stop_reason"));
    let err = start()
        .push(frame(
            json!({"type":"error","error":{"type":"overloaded_error","message":"do-not-echo"}}),
        ))
        .err()
        .unwrap();
    assert!(err.contains("overloaded_error") && !err.contains("do-not-echo"));
    assert!(end(start(), "refusal").is_err());
}

use crate::model::{Attachment, Protocol, Tool, ToolResult};

fn request() -> Request {
    Request {
        model: ModelConfig {
            endpoint: "https://api.anthropic.com/v1".into(),
            model: "claude-sonnet-5-5".into(),
            protocol: Protocol::Anthropic,
            vision: true,
            pdf: true,
            tools: true,
            effort: Some("high".into()),
            temperature: Some(0.3),
            ..Default::default()
        },
        system: "数学家".into(),
        turns: vec![Turn {
            text: "枚举排列".into(),
            ..Default::default()
        }],
        tools: vec![Tool {
            name: "enumerate".into(),
            description: "遍历".into(),
            parameters: json!({"type":"object"}),
        }],
        continuation: false,
        non_streaming: false,
    }
}

#[test]
fn native_request_and_reversed_tool_results_bind_to_correct_calls() {
    let mut req = request();
    let done = tool_round();
    req.turns.push(Turn {
        role: Role::Assistant,
        text: done.text,
        thinking: done.thinking,
        calls: done.calls,
        raw: done.raw.clone(),
        results: vec![
            ToolResult {
                id: "call2".into(),
                name: "clock".into(),
                content: "拒绝".into(),
                failed: true,
            },
            ToolResult {
                id: "call1".into(),
                name: "enumerate".into(),
                content: "7".into(),
                failed: false,
            },
        ],
        ..Default::default()
    });
    let wire = build(&req, "test-only").unwrap();
    assert_eq!(wire.url, "https://api.anthropic.com/v1/messages");
    assert!(
        wire.headers
            .contains(&("x-api-key".into(), "test-only".into()))
    );
    assert!(
        wire.headers
            .contains(&("anthropic-version".into(), "2023-06-01".into()))
    );
    assert!(wire.headers.iter().any(|(k, _)| k == "anthropic-beta"));
    let body = wire.body;
    assert_eq!(body["system"], "数学家");
    assert_eq!(body["max_tokens"], 128000);
    assert!(body.get("temperature").is_none());
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["thinking"]["display"], "summarized");
    assert_eq!(
        body["thinking"]["block_binding"]["prefix_mismatch_behavior"],
        "drop_block"
    );
    assert_eq!(body["output_config"]["effort"], "high");
    assert_eq!(body["tools"][0]["input_schema"], json!({"type":"object"}));
    assert_eq!(body["messages"][1]["content"], done.raw);
    assert_eq!(
        body["messages"][2],
        json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"call1","content":"7","is_error":false},
            {"type":"tool_result","tool_use_id":"call2","content":"拒绝","is_error":true}
        ]})
    );
    req.turns[1].calls[0].arguments = json!({"题":"不同"});
    assert!(build(&req, "").is_err());
    req.turns[1].raw = Value::Null;
    let foreign = build(&req, "").unwrap();
    assert!(!foreign.body.to_string().contains("part-two"));
    assert!(!foreign.body.to_string().contains("先枚举"));
    req.turns[1].results[0].name = "wrong".into();
    assert!(build(&req, "").is_err());
}

#[test]
fn adaptive_defaults_and_binding_preserve_empty_signed_blocks() {
    // Desktop anthropic.thinkingBinding.test.ts and Claude's thinking/reference/configuration.
    let mut req = request();
    req.model.effort = None;
    let original = json!([
        {"type":"thinking","thinking":"","signature":"signed-original"},
        {"type":"redacted_thinking","data":"opaque-original"},
        {"type":"thinking","thinking":"Private thinking","signature":"signed-thinking"},
        {"type":"text","text":"Visible reply"}
    ]);
    req.turns.push(Turn {
        role: Role::Assistant,
        text: "Visible reply".into(),
        raw: original.clone(),
        ..Default::default()
    });
    req.turns.push(Turn {
        text: "Follow up.".into(),
        ..Default::default()
    });
    for model in ["claude-sonnet-5-5", "claude-opus-5-6", "claude-sonnet-5-6"] {
        req.model.model = model.into();
        let wire = build(&req, "").unwrap();
        assert_eq!(wire.body["messages"][1]["content"], original);
        assert_eq!(wire.body["thinking"]["display"], "summarized");
        assert_eq!(
            wire.body["thinking"]["block_binding"]["prefix_mismatch_behavior"],
            "drop_block"
        );
        assert!(wire.body.get("output_config").is_none());
        assert!(wire.headers.iter().any(|(k, _)| k == "anthropic-beta"));
    }
    req.model.endpoint = "https://api.anthropic.com.gateway.example/v1".into();
    let wire = build(&req, "").unwrap();
    assert_eq!(
        wire.body["thinking"],
        json!({"type":"adaptive","display":"summarized"})
    );
    assert!(!wire.headers.iter().any(|(k, _)| k == "anthropic-beta"));
    req.model.model = "claude-opus-4-7".into();
    assert!(build(&req, "").unwrap().body.get("thinking").is_none());
    req.model.effort = Some("auto".into());
    let wire = build(&req, "").unwrap();
    assert_eq!(
        wire.body["thinking"],
        json!({"type":"adaptive","display":"summarized"})
    );
    assert!(wire.body.get("output_config").is_none());
    req.model.effort = Some("high".into());
    assert_eq!(
        build(&req, "").unwrap().body["thinking"]["display"],
        "summarized"
    );
    req.model.effort = Some("none".into());
    assert_eq!(
        build(&req, "").unwrap().body["thinking"],
        json!({"type":"disabled"})
    );
    req.model.model = "claude-sonnet-5-5".into();
    assert_eq!(
        build(&req, "").unwrap().body["thinking"],
        json!({"type":"between_tools"})
    );
    req.model.model = "claude-opus-5-6".into();
    assert!(build(&req, "").is_err());
}

#[test]
fn redacted_token_estimates_do_not_change_replay_or_billing() {
    let mut decoder = start();
    let redacted = json!({"type":"redacted_thinking","data":"opaque"});
    let emitted = block(
        &mut decoder,
        0,
        redacted.clone(),
        vec![json!({"type":"thinking_delta","thinking":"","estimated_tokens":42})],
    );
    assert!(emitted.is_empty());
    let answer = end(decoder, "end_turn").unwrap();
    assert_eq!(answer.raw[0], redacted);
    assert_eq!(answer.usage.reasoning, 4);
    assert!(answer.thinking.is_empty());
}

#[test]
fn invalid_tool_turn_cannot_run() {
    let mut decoder = start();
    block(
        &mut decoder,
        0,
        json!({"type":"thinking","thinking":"未签名"}),
        vec![],
    );
    block(
        &mut decoder,
        1,
        json!({"type":"tool_use","id":"t","name":"lookup","input":{}}),
        vec![],
    );
    assert!(end(decoder, "tool_use").unwrap_err().contains("签名"));
    assert!(
        end(start(), "schema_enforcement_failed")
            .unwrap_err()
            .contains("schema_enforcement_failed")
    );
}

#[test]
fn attachments_and_per_model_output_limits() {
    let mut req = request();
    req.turns[0].attachments = vec![
        Attachment {
            layout: None,
            name: "题.txt".into(),
            mime: "text/plain".into(),
            data: "内容".into(),
        },
        Attachment {
            layout: None,
            name: "图.png".into(),
            mime: "image/png".into(),
            data: "YWJj".into(),
        },
        Attachment {
            layout: None,
            name: "文档.pdf".into(),
            mime: "application/pdf".into(),
            data: "JVBERg==".into(),
        },
    ];
    req.model.endpoint = "https://example.invalid/v1/messages".into();
    req.model.max_tokens = Some(4096);
    req.model.model = "claude-sonnet-4-5".into();
    let wire = build(&req, "").unwrap();
    assert_eq!(wire.url, req.model.endpoint);
    let content = &wire.body["messages"][0]["content"];
    assert_eq!(content[0]["text"], "枚举排列");
    assert_eq!(content[1]["text"], "题.txt\n内容");
    assert_eq!(
        content[2]["source"],
        json!({"type":"base64","media_type":"image/png","data":"YWJj"})
    );
    assert_eq!(content[3]["type"], "document");
    assert_eq!(content[3]["source"]["media_type"], "application/pdf");
    assert_eq!(wire.body["max_tokens"], 4096);
    assert_eq!(wire.body["thinking"]["budget_tokens"], 4095);
    req.model.max_tokens = Some(1024);
    assert!(build(&req, "").is_err());
    req.model.max_tokens = None;
    assert_eq!(max_tokens(&req.model), Some(64_000));
    req.model.model = "custom-compatible".into();
    req.model.effort = None;
    assert!(build(&req, "").unwrap().body.get("max_tokens").is_none());
    req.model.pdf = false;
    assert!(build(&req, "").is_err());
    req.turns[0].attachments.pop();
    req.model.vision = false;
    assert!(build(&req, "").is_err());
}

#[test]
fn hosted_search_arguments_are_replayed_without_local_dispatch() {
    let mut decoder = start();
    let events = block(
        &mut decoder,
        0,
        json!({"type":"server_tool_use","id":"srv1","name":"web_search","input":{}}),
        vec![
            json!({"type":"input_json_delta","partial_json":"{\"query\":"}),
            json!({"type":"input_json_delta","partial_json":"\"matrix\"}"}),
        ],
    );
    assert!(events.is_empty());
    block(
        &mut decoder,
        1,
        json!({"type":"web_search_tool_result","tool_use_id":"srv1","content":[]}),
        vec![],
    );
    block(
        &mut decoder,
        2,
        json!({"type":"text","text":"没有结果"}),
        vec![],
    );
    let done = end(decoder, "end_turn").unwrap();
    assert_eq!(done.text, "没有结果");
    assert!(done.calls.is_empty());
    let blocks = assistant_blocks(&Turn {
        raw: done.raw,
        ..Default::default()
    });
    assert_eq!(blocks[0]["input"]["query"], "matrix");
    assert_eq!(blocks[1]["tool_use_id"], "srv1");
}
