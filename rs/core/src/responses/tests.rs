use super::*;
use crate::model::{Attachment, Completion, Delta, Tool, ToolResult};
use crate::transport::{self, SseFrame};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn astra(router: bool) -> Request {
    Request {
        model: ModelConfig {
            protocol: if router {
                Protocol::OpenRouter
            } else {
                Protocol::Responses
            },
            model: if router {
                "openai/gpt-6.3-astra"
            } else {
                "gpt-6.3-astra"
            }
            .into(),
            endpoint: "https://example.invalid/v1".into(),
            max_tokens: Some(72000),
            effort: Some("pro".into()),
            provider: router.then(|| json!({"only":["OpenAI"],"allow_fallbacks":false})),
            tools: true,
            ..Default::default()
        },
        turns: vec![Turn {
            text: "求 2 + 2".into(),
            ..Default::default()
        }],
        system: "用中文回答".into(),
        tools: vec![Tool {
            name: "check".into(),
            parameters: json!({"type":"object"}),
            description: "验证".into(),
        }],
        ..Default::default()
    }
}

fn frame(event: Value) -> SseFrame {
    SseFrame {
        event: None,
        data: event.to_string(),
    }
}

fn fixture_output() -> Value {
    json!([
        {"type":"reasoning_deadline","id":"rd_1","deadline":"2099-01-01T00:00:00Z","reason":"activated"},
        {"type":"current_time_reminder","id":"ctr_1","current_time":"2098-12-31T00:00:00Z"},
        {"type":"clock_call","id":"cc_1","call_id":"clock_1"},
        {"type":"clock_call_output","id":"cco_1","call_id":"clock_1","output":"2098-12-31T01:00:00Z"},
        {"type":"reasoning","id":"rs_1","encrypted_content":"opaque","summary":[]},
        {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"准备验证"}]},
        {"type":"function_call","call_id":"call_1","name":"check","arguments":"{\"值\":4}"}
    ])
}

fn as_turn(completion: Completion) -> Turn {
    Turn {
        role: Role::Assistant,
        calls: completion.calls,
        text: completion.text,
        thinking: completion.thinking,
        raw: completion.raw,
        ..Default::default()
    }
}

async fn capture(
    listener: &TcpListener,
    req: &Request,
    output: Option<Value>,
) -> (String, Value, Result<Completion, transport::TransportError>) {
    let (headers, body, result, _) = match output {
        Some(output) => {
            let event = json!({"type":"response.completed","response":{"output":output,"usage":{"input_tokens":34,"output_tokens":21}}});
            capture_events(listener, req, &[event]).await
        }
        None => capture_reply(listener, req, 422, String::new()).await,
    };
    (headers, body, result)
}

type Captured = (
    String,
    Value,
    Result<Completion, transport::TransportError>,
    Vec<Delta>,
);

async fn capture_events(listener: &TcpListener, req: &Request, events: &[Value]) -> Captured {
    let body = events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect();
    capture_reply(listener, req, 200, body).await
}

async fn capture_reply(
    listener: &TcpListener,
    req: &Request,
    status: u16,
    body: String,
) -> Captured {
    let recv = async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut io = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(io.read_line(&mut headers).await.unwrap(), 0);
        }
        let headers = headers.to_lowercase();
        let len = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut data = vec![0; len];
        io.read_exact(&mut data).await.unwrap();
        let mime = if status == 200 {
            "text/event-stream"
        } else {
            "application/json"
        };
        io.get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 {status} Reply\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        for chunk in body.as_bytes().chunks(5) {
            io.get_mut().write_all(chunk).await.unwrap();
        }
        (headers, serde_json::from_slice(&data).unwrap())
    };
    let client = transport::client(Some("")).unwrap();
    let mut deltas = Vec::new();
    let post = crate::provider::invoke(
        &client,
        "local-only",
        req,
        CancellationToken::new(),
        |delta| {
            deltas.push(delta);
            Ok(())
        },
    );
    let ((headers, body), result) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(recv, post)
        })
        .await
        .unwrap();
    (headers, body, result, deltas)
}

#[tokio::test]
async fn both_astra_routes_post_stateless_responses_and_replay_tool_output_once() {
    for router in [false, true] {
        let mut req = astra(router);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let (headers, body, completion) = capture(&listener, &req, Some(fixture_output())).await;
        let completion = completion.unwrap();
        assert!(headers.starts_with("post /v1/responses http/1.1"));
        assert!(headers.contains("authorization: bearer local-only"));
        assert_eq!(
            headers.contains("x-openrouter-title: neutron studio"),
            router
        );
        assert_eq!(
            body["provider"],
            req.model.provider.clone().unwrap_or_default()
        );
        assert_eq!(body["model"], req.model.model);
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["instructions"], "用中文回答");
        assert_eq!(body["max_output_tokens"], 72000);
        assert_eq!(
            body["input"],
            json!([{"role":"user","content":[{"type":"input_text","text":"求 2 + 2"}]}])
        );
        assert_eq!(
            body["tools"],
            json!([
                {"type":"function","name":"check","description":"验证","parameters":{"type":"object"},"strict":false},
                {"type":"clock"}
            ])
        );
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(
            body["reasoning"],
            json!({"experimental":{"persistent":{"deadline":"24h"}},"summary":"auto"})
        );
        for key in [
            "reasoning_mode",
            "reasoning_effort",
            "mode",
            "effort",
            "pro",
            "previous_response_id",
            "conversation",
            "background",
            "background_options",
            "truncation",
            "max_tokens",
            "max_completion_tokens",
        ] {
            assert!(body.get(key).is_none());
        }
        assert!(completion.text.is_empty());
        assert_eq!(completion.thinking, "准备验证");
        assert_eq!(completion.calls.len(), 1);
        assert_eq!(completion.calls[0].arguments, json!({"值":4}));
        assert_eq!(raw_items(&completion.raw), fixture_output().as_array());
        assert_eq!(completion.usage.output, 21);
        reopen_after_tool(&mut req, &completion);
        req.tools.clear();
        let output = json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"答案是 4"}]}]);
        let (_, next, done) = capture(&listener, &req, Some(output)).await;
        let input = next["input"].as_array().unwrap();
        assert_eq!(next["tools"], body["tools"]);
        assert_eq!(next["reasoning"], body["reasoning"]);
        assert_eq!(input.len(), 9);
        assert_eq!(&input[1..8], fixture_output().as_array().unwrap());
        assert_eq!(
            input[8],
            json!({"type":"function_call_output","call_id":"call_1","output":"正确"})
        );
        assert_eq!(done.unwrap().text, "答案是 4");
    }
}

#[test]
fn renewed_deadline_must_come_from_provider_and_survive_another_turn() {
    let mut req = astra(false);
    let mut d = Decoder::new(&req);
    d.push(frame(json!({"type":"response.incomplete","response":{"output":[{"type":"reasoning","encrypted_content":"preserve"}],"incomplete_details":{"reason":"reasoning_deadline_exceeded"}}}))).unwrap();
    let completion = d.finish().unwrap();
    assert!(completion.truncated);
    assert_eq!(completion.finish_reason, "reasoning_deadline_exceeded");
    req.turns.push(as_turn(completion));
    assert!(build(&req, "").is_err());
    req.continuation = true;
    let wire = build(&req, "").unwrap();
    assert_eq!(wire.body["input"][1]["encrypted_content"], "preserve");
    assert_eq!(
        wire.body["input"][2],
        json!({"type":"configuration_update","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}}})
    );
    let mut d = Decoder::new(&req);
    d.push(frame(json!({"type":"response.completed","response":{"output":[{"type":"reasoning_deadline","deadline":"2099-02-01T00:00:00Z"}]}}))).unwrap();
    req.turns.push(as_turn(d.finish().unwrap()));
    req.continuation = false;
    let next = build(&req, "").unwrap();
    assert_eq!(next.body["input"][2], wire.body["input"][2]);
    assert_eq!(next.body["input"][3]["deadline"], "2099-02-01T00:00:00Z");
}

#[tokio::test]
async fn interrupted_proposal_is_not_executed_or_confused_with_a_committed_call() {
    for router in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut req = astra(router);
        req.model.endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let (_, first, completed) = capture(&listener, &req, Some(fixture_output())).await;
        reopen_after_tool(&mut req, &completed.unwrap());
        let part = json!({"type":"function_call","status":"incomplete","id":"fc_2","name":"check","call_id":"call_2","arguments":"{\"值\":"});
        let output = json!([{"type":"reasoning","id":"rs_2","encrypted_content":"state_2","summary":[]},part]);
        let (_, previous, stopped, _) = capture_events(&listener, &req, &[
            json!({"type":"response.created","response":{"id":"resp_2","status":"in_progress"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":output[0]}),
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","status":"in_progress","id":"fc_2","name":"check","call_id":"call_2","arguments":""}}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_2","delta":"{\"值\":"}),
            json!({"type":"response.output_item.done","output_index":1,"item":part}),
            json!({"type":"response.incomplete","response":{"status":"incomplete","output":output,"incomplete_details":{"reason":"reasoning_deadline_exceeded"}}})
        ]).await;
        let stopped = stopped.unwrap();
        assert!(stopped.calls.is_empty() && stopped.truncated);
        assert_eq!(stopped.raw["output"], output);
        req.turns.push(as_turn(stopped));
        req.continuation = false;
        assert!(build(&req, "").err().unwrap().contains("到期"));
        req.continuation = true;
        let updated = json!({"type":"reasoning_deadline","id":"rd_2","deadline":"2099-01-02T00:00:00Z","reason":"updated"});
        let call = json!({"type":"function_call","status":"completed","name":"check","call_id":"call_3","arguments":"{\"值\":4}"});
        let (headers, resumed, done) = capture(&listener, &req, Some(json!([updated, call]))).await;
        assert!(headers.starts_with("post /v1/responses "));
        let input = resumed["input"].as_array().unwrap();
        assert_eq!(&input[..9], previous["input"].as_array().unwrap());
        assert_eq!(&input[9..11], output.as_array().unwrap());
        assert_eq!(input[11]["type"], "function_call_output");
        assert_eq!(input[11]["call_id"], "call_2");
        assert!(input[11]["output"].as_str().unwrap().contains("未执行"));
        assert_eq!(
            input[12],
            json!({"type":"configuration_update","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}}})
        );
        let mut turn = as_turn(done.unwrap());
        assert_eq!(turn.calls[0].id, "call_3");
        turn.results.push(ToolResult {
            id: "call_3".into(),
            name: "check".into(),
            content: "已确认".into(),
            failed: false,
        });
        req.turns.push(turn);
        req.continuation = false;
        let (_, last, done) = capture(&listener, &req, Some(json!([{"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"4"}]}]))).await;
        assert_eq!(done.unwrap().text, "4");
        assert_eq!(last["tools"], first["tools"]);
        assert_eq!(&last["input"].as_array().unwrap()[..13], input);
        assert_eq!(last["input"][13], updated);
        assert_eq!(last["input"][14], call);
        assert_eq!(
            last["input"][15],
            json!({"type":"function_call_output","call_id":"call_3","output":"已确认"})
        );
        assert_eq!(last["input"].as_array().unwrap().len(), 16);
    }
}

#[tokio::test]
async fn local_expiry_requires_manual_renewal_after_pending_results() {
    let mut req = astra(false);
    let mut output = fixture_output();
    output[0]["deadline"] = json!("2001-01-01T00:00:00Z");
    let mut d = Decoder::new(&req);
    d.push(frame(
        json!({"type":"response.completed","response":{"output":output}}),
    ))
    .unwrap();
    req.turns.push(as_turn(d.finish().unwrap()));
    assert!(build(&req, "").is_err());
    req.turns[1].results.push(ToolResult {
        id: "call_1".into(),
        name: "check".into(),
        content: "ok".into(),
        failed: false,
    });
    assert!(build(&req, "").err().unwrap().contains("到期"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let client = transport::client(Some("")).unwrap();
    let result = crate::provider::invoke(&client, "", &req, CancellationToken::new(), |_| Ok(()));
    tokio::select! {
        reply = result => assert_eq!(reply.unwrap_err(), transport::TransportError::Deadline),
        _ = listener.accept() => panic!("expired request sent to provider"),
    }
    req.continuation = true;
    let wire = build(&req, "").unwrap();
    assert_eq!(wire.body["input"][8]["type"], "function_call_output");
    assert_eq!(wire.body["input"][9]["type"], "configuration_update");
    req.turns[1].calls[0].arguments = json!({"值":5});
    assert!(build(&req, "").is_err());
}

#[tokio::test]
async fn manual_resume_is_replayed_in_the_next_request_even_after_commentary_only() {
    let mut output = fixture_output().as_array().unwrap().clone();
    let call = output.pop().unwrap();
    for router in [false, true] {
        for text in ["", "已得 $x^"] {
            let mut req = astra(router);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
            let mut items = output.clone();
            if !text.is_empty() {
                items.push(json!({"type":"message","phase":"final_answer","content":[{"type":"output_text","text":text}]}));
            }
            let (_, _, result) = capture(&listener, &req, Some(json!(items))).await;
            let first = result.unwrap();
            assert_eq!(first.text, text);
            assert_eq!(first.thinking, "准备验证");
            req.turns.push(as_turn(first));
            req.continuation = true;
            let (_, sent, result) = capture(&listener, &req, Some(json!([call]))).await;
            let input = sent["input"].as_array().unwrap();
            assert_eq!(&input[1..=items.len()], &items);
            assert_eq!(input.last().unwrap()["role"], "user");
            let mut turn = as_turn(result.unwrap());
            assert_eq!(raw_items(&turn.raw).unwrap(), std::slice::from_ref(&call));
            turn.results.push(ToolResult {
                id: "call_1".into(),
                name: "check".into(),
                content: "正确".into(),
                failed: false,
            });
            req.turns.push(turn);
            req.continuation = false;
            let (_, next, result) = capture(&listener, &req, Some(json!([
                {"type":"message","phase":"final_answer","content":[{"type":"output_text","text":"4"}]}
            ]))).await;
            assert_eq!(result.unwrap().text, "4");
            let replay = next["input"].as_array().unwrap();
            assert_eq!(&replay[..input.len()], input);
            assert_eq!(replay[input.len()], call);
            assert_eq!(replay.len(), input.len() + 2);
            assert_eq!(replay.last().unwrap()["output"], "正确");
        }
    }
}

#[tokio::test]
async fn terminal_errors_keep_the_receipt_and_never_execute_conflicting_proposals() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = astra(false);
    req.model.effort = None;
    req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let call = json!({"type":"function_call","name":"check","call_id":"x","arguments":"{}"});
    let receipt = json!({"input_tokens":21,"output_tokens":8});
    for (nested, output) in [
        (
            true,
            json!([{"type":"function_call","name":"check","call_id":"x","arguments":"{\"值\":4}"}]),
        ),
        (false, json!("invalid")),
    ] {
        let mut event =
            json!({"type":"response.completed","response":{"status":"completed","output":output}});
        if nested {
            event["response"]["usage"] = receipt.clone();
        } else {
            event["usage"] = receipt.clone();
        }
        let (_, _, result, deltas) = capture_events(
            &listener,
            &req,
            &[
                json!({"type":"response.output_item.done","output_index":0,"item":call}),
                event,
            ],
        )
        .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains(if nested { "不一致" } else { "output" }));
        let mut receipts = deltas.iter().filter(|d| matches!(d, Delta::Usage(_)));
        assert!(matches!(receipts.next(), Some(Delta::Usage(u)) if u.input == 21 && u.output == 8));
        assert!(receipts.next().is_none());
    }
}

#[test]
fn sparse_message_does_not_turn_commentary_into_a_final_answer() {
    let mut decoder = Decoder::new(&astra(true));
    let deadline = fixture_output()[0].clone();
    for event in [
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message","id":"m1","phase":"commentary","content":[]}}),
        json!({"type":"response.output_text.delta","output_index":1,"delta":"正在"}),
        json!({"type":"response.completed","response":{"output":[deadline,{"type":"message","id":"m1","content":[{"type":"output_text","text":"正在计算"}]}]}}),
    ] {
        let deltas = decoder.push(frame(event)).unwrap();
        assert!(!deltas.iter().any(|d| matches!(d, Delta::Text(_))));
    }
    let done = decoder.finish().unwrap();
    assert!(done.text.is_empty());
    assert_eq!(done.thinking, "正在计算");
    assert_eq!(done.raw["output"][1]["phase"], "commentary");
}

#[test]
fn invalid_timing_items_and_duplicate_call_ids_block_tool_dispatch() {
    for (index, field, value, hint) in [
        (0, "deadline", "2099-01-01T06:00:00+06:00", "截止时间"),
        (1, "current_time", "yesterday", "时钟"),
        (3, "output", "", "时钟"),
        (6, "call_id", "clock_1", "ID"),
    ] {
        let mut output = fixture_output();
        output[index][field] = json!(value);
        let mut decoder = Decoder::new(&astra(false));
        decoder
            .push(frame(
                json!({"type":"response.completed","response":{"output":output}}),
            ))
            .unwrap();
        let error = decoder.finish().unwrap_err();
        assert!(error.contains(hint), "{error}");
    }
    let mut output = fixture_output();
    for index in [2, 3] {
        let copy = output[index].clone();
        output.as_array_mut().unwrap().push(copy);
    }
    let mut decoder = Decoder::new(&astra(true));
    decoder
        .push(frame(
            json!({"type":"response.completed","response":{"output":output}}),
        ))
        .unwrap();
    assert!(decoder.finish().unwrap_err().contains("ID"));
}

#[test]
fn replay_rejects_duplicated_raw_ids_even_if_result_counts_match() {
    let mut req = astra(false);
    let mut d = Decoder::new(&req);
    d.push(frame(
        json!({"type":"response.completed","response":{"output":fixture_output()}}),
    ))
    .unwrap();
    let mut turn = as_turn(d.finish().unwrap());
    let mut second = turn.calls[0].clone();
    second.id = "call_2".into();
    turn.calls.push(second);
    for call in &turn.calls {
        turn.results.push(ToolResult {
            id: call.id.clone(),
            name: call.name.clone(),
            content: "正确".into(),
            failed: false,
        });
    }
    let items = turn.raw["output"].as_array_mut().unwrap();
    items.push(items.last().unwrap().clone());
    req.turns.push(turn);
    assert!(build(&req, "").err().unwrap().contains("ID"));
}

#[tokio::test]
async fn remote_expiry_overrides_the_local_clock_and_renews_after_the_saved_result() {
    for router in [false, true] {
        let mut req = astra(router);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let (_, _, reply) = capture(&listener, &req, Some(fixture_output())).await;
        reopen_after_tool(&mut req, &reply.unwrap());
        let failure =
            json!({"error":{"code":"reasoning_deadline_exceeded","message":"private-value"}});
        let (_, sent, result, _) = if router {
            capture_reply(&listener, &req, 400, failure.to_string()).await
        } else {
            capture_events(
                &listener,
                &req,
                &[json!({"type":"response.failed","response":failure})],
            )
            .await
        };
        assert_eq!(result.unwrap_err(), transport::TransportError::Deadline);
        assert_eq!(sent["input"].as_array().unwrap().len(), 9);
        let mut answer = Message {
            rounds: req.turns.split_off(1),
            ..Default::default()
        };
        if router {
            // Legacy checkpoints were raw arrays.
            let turn = &mut answer.rounds[0];
            turn.raw = turn.raw["output"].take();
        }
        mark_expired(&mut answer);
        req.turns.extend(answer.rounds);
        assert!(expired(&req));
        let (_, renewed, reply) = capture(
            &listener,
            &req,
            Some(json!([{"type":"message","content":[{"type":"output_text","text":"4"}]}])),
        )
        .await;
        assert_eq!(
            &renewed["input"].as_array().unwrap()[..9],
            sent["input"].as_array().unwrap()
        );
        assert_eq!(renewed["input"][9], renewal());
        assert!(reply.unwrap_err().to_string().contains("截止时间"));
    }
}

#[test]
fn missing_deadline_or_failed_stream_does_not_fall_back_or_echo_errors() {
    let req = astra(true);
    let mut d = Decoder::new(&req);
    d.push(frame(
        json!({"type":"response.completed","response":{"output":[]}}),
    ))
    .unwrap();
    assert!(d.finish().unwrap_err().contains("clock"));
    let err=Decoder::new(&req).push(frame(json!({"type":"response.failed","response":{"error":{"message":"clock unsupported. Authorization: Bearer private-value"}}}))).unwrap_err();
    assert!(!err.contains("private-value"));
    assert!(err.contains("persistent"));
}

#[tokio::test]
async fn failed_and_cancelled_streams_report_usage_once_without_echoing_provider_data() {
    for router in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut req = astra(router);
        req.model.endpoint = format!("http://{}/v1/responses", listener.local_addr().unwrap());
        let usage = json!({"input_tokens":80,"output_tokens":21,"cost":0.002,"output_tokens_details":{"reasoning_tokens":19}});
        for (event, hint) in [
            (
                json!({"type":"response.failed","response":{"status":"failed","error":{"code":"rate_limit_exceeded","message":"Authorization: private-value"},"usage":usage}}),
                "速率",
            ),
            (
                json!({"type":"response.failed","response":{"error":{"code":"model_not_found","message":"private-value"},"usage":usage}}),
                "模型 ID",
            ),
            (
                json!({"type":"error","error":{"code":400,"param":"tools[1].type","message":"private-value"},"usage":usage}),
                "clock",
            ),
            (
                json!({"type":"error","error":{"code":"unsupported_parameter","param":"max_output_tokens","message":"private-value"},"usage":usage}),
                "输出上限",
            ),
            (
                json!({"type":"error","error":{"code":402,"message":"private-value"},"usage":usage}),
                "402",
            ),
            (
                json!({"type":"response.cancelled","response":{"status":"cancelled","usage":usage}}),
                "取消",
            ),
        ] {
            let (_, _, result, deltas) = capture_events(&listener, &req, &[event]).await;
            let error = result.unwrap_err();
            assert!(!error.retryable());
            assert!(
                error.to_string().contains(hint) && !error.to_string().contains("private-value")
            );
            assert!(
                matches!(&deltas[..],[Delta::Usage(u)] if u.input == 80 && u.output == 21 && u.reasoning == 19 && u.cost == Some(0.002))
            );
        }
    }
}

#[test]
fn terminal_status_and_clock_pairs_must_be_consistent_before_tool_dispatch() {
    let req = astra(false);
    let output = fixture_output();
    for status in ["in_progress", "queued", "unknown"] {
        let mut d = Decoder::new(&req);
        let result = d.push(frame(
            json!({"type":"response.completed","response":{"status":status,"output":output}}),
        ));
        assert!(result.is_err() || d.finish().is_err());
    }
    let mut mismatched = output;
    mismatched[3]["call_id"] = json!("unrelated");
    let mut d = Decoder::new(&req);
    d.push(frame(
        json!({"type":"response.completed","response":{"status":"completed","output":mismatched}}),
    ))
    .unwrap();
    assert!(d.finish().unwrap_err().contains("clock"));
}

#[test]
fn an_unconfirmed_proposal_cannot_execute_when_the_terminal_omits_output() {
    let mut d = Decoder::new(&Request::default());
    d.push(frame(
        json!({"type":"response.output_item.added","output_index":0,"item":
        {"type":"function_call","name":"check","call_id":"c","arguments":"{}"}}),
    ))
    .unwrap();
    d.push(frame(
        json!({"type":"response.completed","response":{"status":"completed"}}),
    ))
    .unwrap();
    assert!(d.finish().is_err());
}

#[test]
fn sparse_terminal_keeps_streamed_text_for_an_astra_continuation() {
    let mut req = astra(false);
    let mut d = Decoder::new(&req);
    let deadline = fixture_output()[0].clone();
    d.push(frame(
        json!({"type":"response.output_item.done","output_index":0,"item":deadline}),
    ))
    .unwrap();
    d.push(frame(
        json!({"type":"response.output_text.delta","output_index":1,"delta":"已得 $x^"}),
    ))
    .unwrap();
    d.push(frame(json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}))).unwrap();
    let c = d.finish().unwrap();
    assert_eq!(c.text, "已得 $x^");
    req.turns.push(as_turn(c));
    req.continuation = true;
    let body = build(&req, "").unwrap().body;
    assert_eq!(body["input"][1], deadline);
    assert_eq!(
        body["input"][2],
        json!({"role":"assistant","content":"已得 $x^"})
    );
    assert_eq!(body["input"][3]["role"], "user");
}

#[test]
fn renewal_requires_a_new_utc_cutoff() {
    let mut req = astra(false);
    let old = json!({"type":"reasoning_deadline","id":"rd_1","deadline":"2001-01-01T00:00:00Z"});
    req.turns.push(Turn {
        role: Role::Assistant,
        raw: json!([old]),
        ..Default::default()
    });
    req.continuation = true;
    let mut d = Decoder::new(&req);
    d.push(frame(
        json!({"type":"response.completed","response":{"output":[old]}}),
    ))
    .unwrap();
    assert!(d.finish().unwrap_err().contains("截止时间"));
}

#[test]
fn repeated_done_events_do_not_duplicate_text_thinking_or_split_tool_arguments() {
    let mut d = Decoder::new(&Request::default());
    let mut streamed = vec![];
    for event in [
        json!({"type":"response.reasoning_summary_text.delta","output_index":0,"delta":"先算"}),
        json!({"type":"response.reasoning_summary_text.done","output_index":0,"text":"先算"}),
        json!({"type":"response.output_text.delta","output_index":1,"delta":"公式 $x"}),
        json!({"type":"response.output_text.done","output_index":1,"text":"公式 $x^2$"}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"output_text","text":"公式 $x^2$"}]}}),
        json!({"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","name":"lookup","call_id":"c","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":2,"delta":"{\"k\":"}),
        json!({"type":"response.function_call_arguments.delta","output_index":2,"delta":"\"值\"}"}),
        json!({"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","name":"lookup","call_id":"c","arguments":"{\"k\":\"值\"}"}}),
        json!({"type":"response.completed","response":{"usage":{"input_tokens":80,"output_tokens":32,"input_tokens_details":{"cached_tokens":16},"output_tokens_details":{"reasoning_tokens":14}}}}),
    ] {
        streamed.extend(d.push(frame(event)).unwrap());
    }
    let c = d.finish().unwrap();
    assert_eq!(c.text, "公式 $x^2$");
    assert_eq!(c.thinking, "先算");
    assert_eq!(c.calls[0].arguments, json!({"k":"值"}));
    assert_eq!(c.usage.cached, 16);
    assert_eq!(c.usage.reasoning, 14);
    let args: String = streamed
        .iter()
        .filter_map(|e| {
            if let Delta::Tool { arguments, .. } = e {
                Some(arguments.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(args, "{\"k\":\"值\"}");
}

#[test]
fn incomplete_or_ambiguous_calls_never_execute() {
    let mut d = Decoder::new(&Request::default());
    d.push(frame(json!({"type":"response.output_item.added","item":{"type":"function_call","arguments":"{}","name":"x","call_id":"c"}}))).unwrap();
    d.push(SseFrame {
        data: "[DONE]".into(),
        event: None,
    })
    .unwrap();
    assert!(d.finish().is_err());
    for reason in ["max_output_tokens", "content_filter", "unknown_stop"] {
        let mut d = Decoder::new(&Request::default());
        d.push(frame(json!({"type":"response.incomplete","response":{"output":[{"type":"function_call","arguments":"{"}],"incomplete_details":{"reason":reason}}}))).unwrap();
        let result = d.finish().unwrap();
        assert!(result.truncated && result.calls.is_empty());
        assert_eq!(result.finish_reason, reason);
        assert_eq!(result.raw, json!([]));
    }
    let call = json!({"type":"function_call","name":"x","call_id":"same","arguments":"{}"});
    for output in [
        json!([call, call]),
        json!([{"type":"function_call","name":"x","call_id":"c","arguments":"[]"}]),
    ] {
        let mut d = Decoder::new(&Request::default());
        d.push(frame(
            json!({"type":"response.completed","response":{"output":output}}),
        ))
        .unwrap();
        assert!(d.finish().is_err());
    }
}

#[test]
fn native_pro_modes_and_multimodal_content_preserve_user_choices() {
    let mut req = astra(false);
    req.model.vision = true;
    req.model.pdf = true;
    req.turns[0].attachments = vec![
        Attachment {
            layout: None,
            name: "x.png".into(),
            mime: "image/png".into(),
            data: "YWJj".into(),
        },
        Attachment {
            layout: None,
            name: "x.pdf".into(),
            mime: "application/pdf".into(),
            data: "ZGVm".into(),
        },
        Attachment {
            layout: None,
            name: "note".into(),
            mime: "text/plain".into(),
            data: "说明".into(),
        },
    ];
    req.model.model = "gpt-5.4".into();
    let wire = build(&req, "").unwrap();
    assert_eq!(wire.body["model"], "gpt-5.4-pro");
    let parts = &wire.body["input"][0]["content"];
    assert_eq!(parts[1]["image_url"], "data:image/png;base64,YWJj");
    assert_eq!(parts[2]["file_data"], "data:application/pdf;base64,ZGVm");
    assert_eq!(parts[3]["text"], "note\n说明");
    req.model.model = "gpt-6.2-sol".into();
    let body = build(&req, "").unwrap().body;
    assert_eq!(body["reasoning"]["mode"], "pro");
    assert_eq!(body["reasoning"]["effort"], "high");
    req.model.pdf = false;
    assert!(build(&req, "").is_err());
    req.model.pdf = true;
    req.model.model = "unsupported".into();
    assert!(build(&req, "").is_err());
    req.model.effort = Some("low".into());
    req.model.max_tokens = None;
    let body = build(&req, "").unwrap().body;
    assert!(body.get("max_output_tokens").is_none());
    assert_eq!(body["reasoning"]["effort"], "low");
}

#[tokio::test]
async fn http_rejection_of_astra_is_not_retried_as_ordinary_chat() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = astra(true);
    req.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (_, _, response) = capture(&listener, &req, None).await;
    let error = response.unwrap_err();
    assert!(!error.retryable());
    assert!(error.to_string().contains("persistent"));
    assert!(error.to_string().contains("clock"));
}

#[test]
fn partial_astra_body_is_preserved_if_first_stream_was_interrupted_before_terminal() {
    let mut req = astra(false);
    req.continuation = true;
    req.turns.push(Turn {
        role: Role::Assistant,
        text: "已证明 $x".into(),
        ..Default::default()
    });
    let wire = build(&req, "").unwrap();
    assert_eq!(
        wire.body["input"][1],
        json!({"role":"assistant","content":"已证明 $x"})
    );
    assert_eq!(wire.body["input"][2]["role"], "user");
    assert_eq!(wire.body["input"].as_array().unwrap().len(), 3);
}

#[test]
fn default_astra_is_separate_from_native_pro() {
    let mut req = astra(false);
    req.model.effort = Some("xhigh".into());
    let wire = build(&req, "").unwrap();
    assert_eq!(wire.body["reasoning"]["effort"], "xhigh");
    assert!(wire.body["reasoning"].get("experimental").is_none());
    assert_eq!(wire.body["tools"].as_array().unwrap().len(), 1);
    assert!(!is_persistent(&req.model));
}

#[test]
fn final_output_overrides_a_cancelled_tool_proposal() {
    let mut decoder = Decoder::new(&Request::default());
    decoder
        .push(frame(
            json!({"type":"response.output_item.added","output_index":0,
         "item":{"type":"function_call","arguments":"{}","name":"run","call_id":"discarded"}}),
        ))
        .unwrap();
    decoder
        .push(frame(
            json!({"type":"response.completed","response":{"output":[]}}),
        ))
        .unwrap();
    let c = decoder.finish().unwrap();
    assert!(c.calls.is_empty());
    assert_eq!(c.raw, json!([]));
}

#[test]
fn provider_clock_remains_available_when_local_tools_are_off() {
    let mut req = astra(true);
    req.model.tools = false;
    req.model.temperature = Some(0.5);
    let body = build(&req, "").unwrap().body;
    assert_eq!(body["tools"], json!([{"type":"clock"}]));
    assert!(body.get("temperature").is_none());
}

fn reopen_after_tool(req: &mut Request, completion: &Completion) {
    use crate::model::{Message, Segment, Status, ToolStatus};
    use crate::{recovery, store::Store};
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("responses-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("neutron.sqlite3");
    let store = Store::open(&file).unwrap();
    let topic = store
        .create_assistant_with_topic("数学家", &req.system)
        .unwrap();
    let question = Message {
        id: "q".into(),
        topic_id: topic.id.clone(),
        segments: vec![Segment::Text {
            text: req.turns[0].text.clone(),
        }],
        ..Default::default()
    };
    let mut answer = Message {
        id: "a".into(),
        topic_id: topic.id,
        parent_id: Some(question.id.clone()),
        role: Role::Assistant,
        model: Some(req.model.clone()),
        remaining_rounds: 3,
        status: Status::Streaming,
        ..Default::default()
    };
    store
        .begin(Some(&question), std::slice::from_ref(&answer))
        .unwrap();
    recovery::commit_round(&mut answer, completion).unwrap();
    let call = &completion.calls[0];
    answer.segments.push(Segment::Tool {
        call: call.clone(),
        status: ToolStatus::Success,
        approved: Some(true),
        result: Some("正确".into()),
        image: None,
        progress: None,
    });
    let result = ToolResult {
        id: call.id.clone(),
        name: call.name.clone(),
        content: "正确".into(),
        failed: false,
    };
    answer.rounds[0].results.push(result.clone());
    store.save(&mut answer).unwrap();
    drop(store);
    let store = Store::open(&file).unwrap();
    let path = store.path("a").unwrap();
    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
    let saved = &path[1];
    assert_eq!(saved.status, Status::Interrupted);
    assert_eq!(saved.remaining_rounds, 2);
    assert_eq!(recovery::reusable(saved, call).unwrap(), Some(result));
    let mut changed = req.model.clone();
    changed.endpoint = "https://different.invalid/v1".into();
    assert!(recovery::history(&path, &changed).is_err());
    let mut provider_change = req.model.clone();
    provider_change.provider = Some(json!({"only":["changed"]}));
    assert!(recovery::history(&path, &provider_change).is_err());
    let mut effort_change = req.model.clone();
    effort_change.effort = Some("high".into());
    assert!(recovery::history(&path, &effort_change).is_err());
    let other_route = astra(req.model.protocol != Protocol::OpenRouter).model;
    assert!(recovery::history(&path, &other_route).is_err());
    let mut next = path.clone();
    next.push(Message {
        role: Role::User,
        segments: vec![Segment::Text {
            text: "请复核".into(),
        }],
        ..Default::default()
    });
    for model in [other_route, req.model.clone()] {
        let turns = recovery::history(&next, &model).unwrap();
        let follow_up = Request {
            model,
            turns,
            ..Default::default()
        };
        let body = build(&follow_up, "").unwrap().body;
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 4);
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(
            input[2],
            json!({"type":"function_call_output","call_id":"call_1","output":"正确"})
        );
        assert_eq!(input[3]["content"][0]["text"], "请复核");
        assert_eq!(body["tools"], json!([{"type":"clock"}]));
        assert!(!body.to_string().contains("opaque"));
        assert!(deadline(&follow_up).is_none());
    }
    req.turns = recovery::history(&path, &req.model).unwrap();
    req.continuation = true;
    assert_eq!(recovery::compact(req).unwrap(), 0);
}
