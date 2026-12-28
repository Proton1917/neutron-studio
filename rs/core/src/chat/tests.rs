use super::*;
use crate::model::Delta;
use crate::transport::SseFrame;
use serde_json::{Value, json};

fn data(value: impl ToString) -> SseFrame {
    SseFrame {
        event: None,
        data: value.to_string(),
    }
}

fn delta(value: Value) -> SseFrame {
    data(json!({"choices":[{"index":0,"delta":value}]}))
}

fn end(reason: &str) -> SseFrame {
    data(json!({"choices":[{"delta":{},"finish_reason":reason}]}))
}

#[test]
fn streamed_reasoning_usage_and_tool_inputs_remain_independent() {
    let mut decoder = Decoder::new(&router_request());
    let mut deltas = vec![];
    for frame in [
        delta(json!({"reasoning":"[REDA"})),
        delta(
            json!({"reasoning":"CTED]枚举","reasoning_details":[{"type":"reasoning.text","index":0,"text":"枚举"}]}),
        ),
        delta(json!({"content":"调用工具","tool_calls":[
            {"index":1,"id":"second","function":{"name":"python","arguments":"{\"code\":\""}},
            {"index":0,"id":"first","function":{"name":"clock","arguments":"{}"}}
        ]})),
        delta(json!({"tool_calls":[{"index":1,"function":{"arguments":"print(120)\"}"}}]})),
        data(
            json!({"usage":{"prompt_tokens":5,"completion_tokens":2,"prompt_cache_hit_tokens":1},"choices":[]}),
        ),
        end("tool_calls"),
        data(
            json!({"usage":{"prompt_tokens":5,"completion_tokens":12,"completion_tokens_details":{"reasoning_tokens":7},"cost":0.003},"choices":[]}),
        ),
        data("[DONE]"),
    ] {
        deltas.extend(decoder.push(frame).unwrap());
    }
    let step = decoder.finish().unwrap();
    assert_eq!(step.text, "调用工具");
    assert_eq!(step.thinking, "枚举");
    assert_eq!(step.raw["reasoning_details"][0]["text"], "枚举");
    assert_eq!(step.calls[0].id, "first");
    assert_eq!(step.calls[1].arguments, json!({"code":"print(120)"}));
    assert_eq!(
        (
            step.usage.input,
            step.usage.output,
            step.usage.reasoning,
            step.usage.cached
        ),
        (5, 12, 7, 1)
    );
    assert_eq!(step.usage.cost, Some(0.003));
    assert!(
        deltas
            .iter()
            .any(|d| matches!(d,Delta::Tool{index:1,arguments,..} if arguments == "print(120)\"}"))
    );
}

#[test]
fn incomplete_or_duplicate_tool_calls_cannot_be_executed() {
    for parts in [
        json!([{"index":0,"id":"a","function":{"name":"python","arguments":"{"}}]),
        json!([{"index":0,"id":"a","function":{"name":"python","arguments":"{}"}},{"index":1,"id":"a","function":{"name":"clock","arguments":"{}"}}]),
    ] {
        let mut decoder = Decoder::new(&router_request());
        decoder.push(delta(json!({"tool_calls":parts}))).unwrap();
        decoder.push(end("tool_calls")).unwrap();
        decoder.push(data("[DONE]")).unwrap();
        assert!(decoder.finish().is_err());
    }
}

#[test]
fn late_usage_frame_must_not_undo_truncation_and_dispatch_a_tool() {
    let mut decoder = Decoder::new(&router_request());
    decoder.push(delta(json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"lookup","arguments":"{}"}}]}))).unwrap();
    decoder.push(end("length")).unwrap();
    decoder.push(data(json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"completion_tokens":10}}))).unwrap();
    decoder.push(data("[DONE]")).unwrap();
    let result = decoder.finish().unwrap();
    assert!(result.truncated && result.calls.is_empty());
    assert_eq!(result.usage.output, 10);
}

#[test]
fn stream_outcomes_are_distinct_and_no_provider_echo_leaks() {
    let mut incomplete = Decoder::new(&router_request());
    incomplete.push(end("stop")).unwrap();
    assert!(incomplete.finish().err().unwrap().contains("[DONE]"));
    let mut no_reason = Decoder::new(&router_request());
    no_reason.push(data("[DONE]")).unwrap();
    assert!(no_reason.finish().err().unwrap().contains("finish_reason"));
    let mut failed = Decoder::new(&router_request());
    let error = failed
        .push(data(json!({"error":{"code":429,"message":"private"}})))
        .err()
        .unwrap();
    assert!(error.contains("429") && !error.contains("private"));
    let mut truncated = Decoder::new(&router_request());
    truncated
        .push(delta(
            json!({"reasoning":"尚未完成","tool_calls":[{"index":0,"function":{"arguments":"{"}}]}),
        ))
        .unwrap();
    truncated.push(end("length")).unwrap();
    truncated.push(data("[DONE]")).unwrap();
    let result = truncated.finish().unwrap();
    assert!(result.truncated && result.calls.is_empty());
    assert_eq!(result.finish_reason, "length");
    assert_eq!(result.thinking, "尚未完成");
}

fn router_request() -> Request {
    Request {
        model: ModelConfig {
            protocol: Protocol::OpenRouter,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            endpoint: "https://openrouter.ai/api/v1/".into(),
            tools: true,
            vision: true,
            provider: Some(json!({"only":["DeepSeek"],"allow_fallbacks":false})),
            effort: Some("high".into()),
            ..Default::default()
        },
        turns: vec![Turn {
            text: "枚举全部排列".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn router_request_keeps_attribution_provider_and_output_budget() {
    let mut req = router_request();
    let wire = build(&req, "test-only").unwrap();
    assert_eq!(wire.url, "https://openrouter.ai/api/v1/chat/completions");
    assert_eq!(
        wire.body["provider"],
        json!({"only":["DeepSeek"],"allow_fallbacks":false})
    );
    assert_eq!(wire.body["max_tokens"], 393216);
    assert_eq!(wire.body["reasoning"], json!({"effort":"high"}));
    assert!(
        wire.headers
            .contains(&("X-OpenRouter-Title".into(), "Neutron Studio".into()))
    );
    assert!(
        wire.headers
            .contains(&("X-OpenRouter-App-Visibility".into(), "hidden".into()))
    );
    assert!(
        wire.headers
            .contains(&("Authorization".into(), "Bearer test-only".into()))
    );
    assert!(wire.headers.contains(&(
        "HTTP-Referer".into(),
        "https://github.com/Proton1917/neutron-studio".into()
    )));
    assert!(!wire.body.to_string().contains("test-only"));
    req.model.max_tokens = Some(1234);
    assert_eq!(build(&req, "").unwrap().body["max_tokens"], 1234);
    req.model.max_tokens = None;
    for route in [
        json!({"only":["Other"]}),
        json!({"ignore":["DeepSeek"]}),
        json!({"only":[],"order":["Other"]}),
    ] {
        req.model.provider = Some(route.clone());
        let body = build(&req, "").unwrap().body;
        assert_eq!(body["provider"], route);
        assert!(body.get("max_tokens").is_none());
        req.model.max_tokens = Some(100_000);
        assert_eq!(build(&req, "").unwrap().body["max_tokens"], 100_000);
        req.model.max_tokens = None;
    }
}

#[test]
fn custom_request_preserves_address_and_does_not_copy_router_options() {
    let mut req = router_request();
    req.model.protocol = Protocol::Chat;
    req.model.model = "local".into();
    req.model.endpoint = "http://127.0.0.1:8000/custom/api/v2/chat/completions/".into();
    req.model.temperature = Some(0.2);
    let wire = build(&req, "").unwrap();
    assert_eq!(
        wire.url,
        "http://127.0.0.1:8000/custom/api/v2/chat/completions"
    );
    assert!(wire.headers.is_empty());
    assert!(wire.body.get("provider").is_none() && wire.body.get("max_tokens").is_none());
    assert_eq!(wire.body["temperature"], 0.2);
    assert_eq!(wire.body["reasoning_effort"], "high");
    req.model.max_tokens = Some(1000);
    req.model.model = "gpt-5".into();
    assert_eq!(build(&req, "").unwrap().body["max_completion_tokens"], 1000);
}

#[test]
fn ciphertext_replays_without_visible_thinking_and_is_removed_across_routes() {
    let mut req = router_request();
    let mut decoder = Decoder::new(&req);
    let fixture = include_str!("openrouterEncryptedReasoning.sse");
    for line in fixture
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
    {
        decoder.push(data(line)).unwrap();
    }
    let reply = decoder.finish().unwrap();
    assert!(reply.thinking.is_empty());
    use crate::{
        model::{Message, Segment},
        recovery,
    };
    let mut answer = Message {
        role: Role::Assistant,
        model: Some(req.model.clone()),
        ..Default::default()
    };
    recovery::append_text(&mut answer, &reply.text);
    recovery::commit_round(&mut answer, &reply).unwrap();
    let user = |text: &str| Message {
        segments: vec![Segment::Text { text: text.into() }],
        ..Default::default()
    };
    let path = [user("Question"), answer, user("Follow-up")];
    req.turns = recovery::history(&path, &req.model).unwrap();
    assert_eq!(
        build(&req, "").unwrap().body["messages"][1]["reasoning_details"][0]["data"],
        "ciphertext"
    );
    req.model.provider = Some(json!({"only":["Other"]}));
    req.turns = recovery::history(&path, &req.model).unwrap();
    let foreign = build(&req, "").unwrap();
    assert_eq!(
        foreign.body["messages"][1],
        json!({"role":"assistant","content":"Visible reply"})
    );
}

#[test]
fn deepseek_replays_tool_reasoning_and_links_result_to_its_call() {
    use crate::model::{Tool, ToolResult};
    let mut req = router_request();
    req.model.protocol = Protocol::DeepSeek;
    req.model.model = "deepseek-flash".into();
    req.model.endpoint = "https://api.deepseek.com".into();
    req.tools.push(Tool {
        name: "python".into(),
        description: "执行".into(),
        parameters: json!({"type":"object"}),
    });
    let mut decoder = Decoder::new(&req);
    for frame in [
        delta(json!({"reasoning_content":"先枚举"})),
        delta(
            json!({"tool_calls":[{"index":0,"id":"abc","function":{"name":"python","arguments":"{ \"code\": \"print(120)\" }"}}]}),
        ),
        end("tool_calls"),
        data("[DONE]"),
    ] {
        decoder.push(frame).unwrap();
    }
    let step = decoder.finish().unwrap();
    req.turns.push(Turn {
        role: Role::Assistant,
        raw: step.raw,
        calls: step.calls,
        results: vec![ToolResult {
            id: "abc".into(),
            name: "python".into(),
            content: "120".into(),
            failed: false,
        }],
        ..Default::default()
    });
    let body = build(&req, "").unwrap().body;
    assert_eq!(body["tools"][0]["function"]["name"], "python");
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["max_tokens"], 393216);
    assert_eq!(body["messages"][1]["reasoning_content"], "先枚举");
    assert_eq!(
        body["messages"][1]["tool_calls"][0]["function"]["arguments"],
        "{ \"code\": \"print(120)\" }"
    );
    assert_eq!(
        body["messages"][2],
        json!({"role":"tool","tool_call_id":"abc","content":"120"})
    );
    req.model.effort = Some("none".into());
    let off = build(&req, "").unwrap().body;
    assert_eq!(off["thinking"]["type"], "disabled");
    assert!(off.get("reasoning_effort").is_none());
    req.turns[1].results[0].id = "wrong".into();
    assert!(build(&req, "").is_err());
}

#[test]
fn deepseek_native_efforts_do_not_change_router_semantics() {
    let mut req = router_request();
    req.model.effort = Some("xhigh".into());
    assert_eq!(
        build(&req, "").unwrap().body["reasoning"]["effort"],
        "xhigh"
    );
    req.model.protocol = Protocol::DeepSeek;
    req.model.model = "deepseek-flash".into();
    for (effort, mapped) in [
        ("minimal", "low"),
        ("medium", "high"),
        ("xhigh", "high"),
        ("max", "max"),
        ("ultra", "max"),
    ] {
        req.model.effort = Some(effort.into());
        assert_eq!(build(&req, "").unwrap().body["reasoning_effort"], mapped);
    }
}

#[test]
fn deepseek_only_sends_temperature_when_thinking_is_disabled() {
    let mut req = router_request();
    req.model.temperature = Some(0.4);
    assert_eq!(build(&req, "").unwrap().body["temperature"], 0.4);
    req.model.protocol = Protocol::DeepSeek;
    req.model.model = "deepseek-flash".into();
    for effort in [Some("high".into()), None] {
        req.model.effort = effort;
        assert!(build(&req, "").unwrap().body.get("temperature").is_none());
    }
    req.model.effort = Some("none".into());
    assert_eq!(build(&req, "").unwrap().body["temperature"], 0.4);
}

#[test]
fn flash_aliases_reserve_the_catalog_limit_without_overriding_manual_limits() {
    let mut req = router_request();
    req.model.protocol = Protocol::DeepSeek;
    for model in [
        "deepseek-flash",
        "deepseek-v4-1-flash",
        "deepseek-v4.1-flash",
    ] {
        req.model.model = model.into();
        req.model.max_tokens = None;
        assert_eq!(
            build(&req, "").unwrap().body["max_tokens"],
            393_216,
            "{model}"
        );
        req.model.max_tokens = Some(1214);
        assert_eq!(build(&req, "").unwrap().body["max_tokens"], 1214);
    }
}

#[test]
fn attachment_order_and_mime_survive_and_unsupported_input_fails() {
    use crate::model::Attachment;
    let mut req = router_request();
    req.turns[0].attachments = vec![
        Attachment {
            layout: None,
            name: "a.txt".into(),
            mime: "text/plain".into(),
            data: "文字".into(),
        },
        Attachment {
            layout: None,
            name: "b.png".into(),
            mime: "image/png".into(),
            data: "aQ==".into(),
        },
        Attachment {
            layout: None,
            name: "c.pdf".into(),
            mime: "application/pdf".into(),
            data: "YQ==".into(),
        },
    ];
    assert!(build(&req, "").is_err());
    req.model.pdf = true;
    let body = build(&req, "").unwrap().body;
    let content = &body["messages"][0]["content"];
    assert_eq!(content[0]["text"], "枚举全部排列");
    assert_eq!(content[1]["text"], "a.txt\n文字");
    assert_eq!(content[2]["image_url"]["url"], "data:image/png;base64,aQ==");
    assert_eq!(
        content[3]["file"],
        json!({"filename":"c.pdf","file_data":"data:application/pdf;base64,YQ=="})
    );
    req.model.vision = false;
    assert!(build(&req, "").is_err());
}

#[test]
fn official_limits_match_catalog_and_visible_inline_thoughts_stay_local() {
    let mut req = router_request();
    req.model.protocol = Protocol::DeepSeek;
    req.model.model = "deepseek-v4-pro".into();
    assert_eq!(build(&req, "").unwrap().body["max_tokens"], 384000);
    req.model.max_tokens = Some(8080);
    assert_eq!(build(&req, "").unwrap().body["max_tokens"], 8080);
    req.model.protocol = Protocol::Chat;
    let mut decoder = Decoder::new(&req);
    decoder
        .push(delta(json!({"content":"<think>先算</think>正文"})))
        .unwrap();
    decoder.push(end("stop")).unwrap();
    decoder.push(data("[DONE]")).unwrap();
    let reply = decoder.finish().unwrap();
    assert_eq!(reply.thinking, "先算");
    assert_eq!(reply.raw, json!({"role":"assistant","content":"正文"}));
}

#[test]
fn terminal_error_records_usage_before_reporting_failure() {
    let mut decoder = Decoder::new(&router_request());
    let terminal = json!({
        "choices":[{"finish_reason":"error"}],
        "usage":{"prompt_tokens":33,"completion_tokens":14}
    });
    let deltas = decoder.push(data(terminal)).unwrap();
    assert!(
        matches!(deltas.as_slice(),[Delta::Usage(usage)] if usage.input==33 && usage.output==14)
    );
    decoder.push(data("[DONE]")).unwrap();
    assert!(
        decoder
            .finish()
            .unwrap_err()
            .contains("finish_reason=error")
    );
}

#[tokio::test]
async fn loopback_two_round_wire_and_billing() {
    use crate::{
        model::{Tool, ToolResult, Usage},
        transport,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut request = router_request();
    request.model.endpoint = format!("http://{}/api/v1", server.local_addr().unwrap());
    request.tools.push(Tool {
        name: "clock".into(),
        description: "读取时间".into(),
        parameters: json!({"type":"object"}),
    });
    let client = transport::client(Some("")).unwrap();
    let mut total = Usage::default();
    let clock = json!({"index":0,"id":"t","function":{"name":"clock","arguments":"{}"}});
    let steps = [
        json!({
            "choices":[{"delta":{"tool_calls":[clock]},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":23,"completion_tokens":11,"cost":0.001}
        }),
        json!({
            "choices":[{"delta":{"content":"已拒绝"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":37,"completion_tokens":18,"cost":0.002}
        }),
    ];
    for (i, chunk) in steps.into_iter().enumerate() {
        let provider = async {
            let mut socket = BufReader::new(server.accept().await.unwrap().0);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert_ne!(socket.read_line(&mut head).await.unwrap(), 0);
            }
            assert!(head.starts_with("POST /api/v1/chat/completions HTTP/1.1"));
            assert!(
                head.to_lowercase()
                    .contains("x-openrouter-title: neutron studio")
            );
            let size = head
                .to_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut bytes = vec![0; size];
            socket.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["provider"]["allow_fallbacks"], false);
            assert_eq!(body["stream_options"]["include_usage"], true);
            if i == 1 {
                assert_eq!(
                    body["messages"][2],
                    json!({"role":"tool","tool_call_id":"t","content":"用户拒绝"})
                );
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n"
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        };
        let mut last = None;
        let send = crate::provider::invoke(&client, "", &request, Default::default(), |delta| {
            if let Delta::Usage(usage) = delta {
                last = Some(usage);
            }
            Ok(())
        });
        let ((), result) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(provider, send)
        })
        .await
        .unwrap();
        let round = result.unwrap();
        assert_eq!(last, Some(round.usage));
        total += round.usage;
        if i == 0 {
            assert_eq!(round.usage.input, 23);
            let call = &round.calls[0];
            let refusal = ToolResult {
                id: call.id.clone(),
                name: call.name.clone(),
                content: "用户拒绝".into(),
                failed: true,
            };
            request.turns.push(Turn {
                role: Role::Assistant,
                calls: round.calls,
                results: vec![refusal],
                raw: round.raw,
                ..Default::default()
            });
        } else {
            assert_eq!(round.usage.output, 18);
            assert_eq!(round.text, "已拒绝");
        }
    }
    assert_eq!(
        (total.input, total.output, total.cost),
        (60, 29, Some(0.003))
    );
}

#[test]
fn openrouter_pro_switches_only_supported_models_and_keeps_astra_out_of_chat() {
    let mut req = router_request();
    req.model.provider = None;
    req.model.effort = Some("pro".into());
    assert!(build(&req, "").is_err());
    req.model.model = "openai/gpt-6.3-astra".into();
    assert!(build(&req, "").is_err());
    req.model.effort = Some("low".into());
    req.model.temperature = Some(0.5);
    let astra = build(&req, "").unwrap();
    assert_eq!(astra.body["reasoning"]["effort"], "low");
    assert!(astra.body.get("temperature").is_none());
    req.model.effort = Some("pro".into());
    req.model.model = "openai/gpt-6.2-sol".into();
    let native = build(&req, "").unwrap();
    assert_eq!(native.body["model"], "openai/gpt-6.2-sol");
    assert!(native.body.get("temperature").is_none());
    assert_eq!(native.body["reasoning"]["mode"], "pro");
    assert_eq!(native.body["reasoning"]["effort"], "high");
    req.model.model = "openai/gpt-5.4".into();
    let independent = build(&req, "").unwrap();
    assert_eq!(independent.body["model"], "openai/gpt-5.4-pro");
    assert!(independent.body["reasoning"]["mode"].is_null());
    req.model.protocol = Protocol::Chat;
    assert!(build(&req, "").is_err());
}

#[test]
fn inline_thoughts_are_not_replayed_when_native_deltas_arrive_later() {
    let mut req = router_request();
    req.model.model = "Acme/GPT-OSS-120B".into();
    let mut decoder = Decoder::new(&req);
    let mut thoughts = String::new();
    for chunk in [
        delta(json!({"content":"\n <rea"})),
        delta(json!({"content":"soning>本地[RE"})),
        delta(json!({"content":"DACTED]</reas"})),
        delta(json!({"content":"oning>正文[REDACTED]"})),
        delta(json!({"reasoning":"原生[REDA"})),
        delta(json!({"reasoning":"CTED]"})),
        end("stop"),
        data("[DONE]"),
    ] {
        for event in decoder.push(chunk).unwrap() {
            if let Delta::Thinking(text) = event {
                thoughts += &text;
            }
        }
    }
    let reply = decoder.finish().unwrap();
    assert_eq!(thoughts, "本地原生");
    assert_eq!(reply.thinking, thoughts);
    assert_eq!(reply.text, "\n 正文[REDACTED]");
    assert_eq!(reply.raw["reasoning"], "原生");
}

#[test]
fn missing_index_is_unambiguous_only_for_one_call() {
    let mut decoder = Decoder::new(&router_request());
    for frame in [
        delta(
            json!({"tool_calls":[{"id":"t1","function":{"name":"python","arguments":"{\"code\":"}}]}),
        ),
        delta(json!({"tool_calls":[{"function":{"arguments":"\"print(7)\"}"}}]})),
        end("tool_calls"),
        data("[DONE]"),
    ] {
        decoder.push(frame).unwrap();
    }
    let reply = decoder.finish().unwrap();
    assert_eq!(reply.calls[0].arguments, json!({"code":"print(7)"}));
    let mut decoder = Decoder::new(&router_request());
    assert!(
        decoder
            .push(delta(json!({"tool_calls":[{"id":"a"},{"id":"b"}]})))
            .is_err()
    );
}

async fn reject_request(
    mut request: Request,
    response: &str,
) -> (crate::transport::TransportError, Vec<Delta>) {
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    request.model.endpoint = format!("http://{}/v1", server.local_addr().unwrap());
    let client = crate::transport::client(Some("")).unwrap();
    let provider = async {
        let mut socket = BufReader::new(server.accept().await.unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(socket.read_line(&mut head).await.unwrap(), 0);
        }
        let size = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; size];
        socket.read_exact(&mut body).await.unwrap();
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    };
    let mut deltas = vec![];
    let send = crate::provider::invoke(&client, "", &request, Default::default(), |delta| {
        deltas.push(delta);
        Ok(())
    });
    let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(provider, send)
    })
    .await
    .unwrap();
    (result.unwrap_err(), deltas)
}

#[tokio::test]
async fn failed_frame_reports_usage_without_emitting_error_body_or_tool() {
    for event in ["event: error\n", ""] {
        let error = json!({
            "error":{"code":"429","message":"PRIVATE"},
            "usage":{"prompt_tokens":30,"completion_tokens":20},
            "choices":[{"delta":{"content":"PRIVATE","tool_calls":[{"id":"t","index":0}]}}]
        });
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{event}data: {error}\n\n"
        );
        let (error, deltas) = reject_request(router_request(), &response).await;
        let text = error.to_string();
        assert!(
            text.contains("429") && !text.contains("PRIVATE") && !error.retryable(),
            "{text}"
        );
        assert!(matches!(deltas.as_slice(),[Delta::Usage(u)] if u.input==30 && u.output==20));
    }
}

#[tokio::test]
async fn invalid_tool_fragment_keeps_the_same_frames_receipt_without_dispatch() {
    let chunk = json!({
        "choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"first","function":{"name":"lookup","arguments":"{}"}},
            {"index":0,"id":"second","function":{"name":"lookup","arguments":"{}"}}
        ]},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":42,"completion_tokens":17,"cost":0.001}
    });
    let reply =
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\n");
    let (error, emitted) = reject_request(router_request(), &reply).await;
    assert!(error.to_string().contains("标识发生变化") && !error.retryable());
    assert!(
        matches!(emitted.as_slice(), [Delta::Usage(u)] if u.input == 42 && u.output == 17 && u.cost == Some(0.001))
    );
}

#[tokio::test]
async fn explicit_failure_followed_by_eof_is_not_a_retryable_disconnect() {
    let error = json!({"choices":[{"finish_reason":"error"}],"usage":{"completion_tokens":21}});
    let response =
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {error}\n\n");
    let (error, deltas) = reject_request(router_request(), &response).await;
    assert!(
        !error.retryable() && error.to_string().contains("finish_reason=error"),
        "{error}"
    );
    assert!(matches!(deltas.as_slice(),[Delta::Usage(u)] if u.output==21));
}

#[tokio::test]
async fn only_explicit_astra_expiration_requests_deadline_renewal() {
    use crate::transport::TransportError;
    for (status, code) in [
        (400, "reasoning_deadline_exceeded"),
        (422, "context_length_exceeded"),
    ] {
        let body = json!({"error":{"code":code,"message":"PRIVATE"}});
        let response =
            format!("HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\n\r\n{body}");
        let mut req = router_request();
        req.model.model = "openai/gpt-6.3-astra".into();
        req.model.effort = Some("pro".into());
        let (error, _) = reject_request(req, &response).await;
        assert!(!error.retryable() && !error.to_string().contains("PRIVATE"));
        if status == 400 {
            assert_eq!(error, TransportError::Deadline);
            let (plain, _) = reject_request(router_request(), &response).await;
            assert_ne!(plain, TransportError::Deadline);
        } else {
            assert!(error.to_string().contains("上下文"), "{error}");
        }
    }
}
