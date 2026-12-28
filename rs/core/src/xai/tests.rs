use super::*;
use crate::model::{Attachment, ModelConfig, Protocol, Role, Tool, ToolResult, Turn};

fn req() -> Request {
    Request {
        model: ModelConfig {
            protocol: Protocol::Xai,
            endpoint: "https://api.x.ai/v1".into(),
            model: "grok-4.7".into(),
            vision: true,
            tools: true,
            effort: Some("high".into()),
            ..Default::default()
        },
        turns: vec![Turn {
            text: "算一下".into(),
            attachments: vec![Attachment {
                layout: None,
                name: "题图.png".into(),
                mime: "image/png".into(),
                data: "YWJj".into(),
            }],
            ..Default::default()
        }],
        tools: vec![Tool {
            name: "calculate".into(),
            description: "计算".into(),
            parameters: json!({"type":"object"}),
        }],
        system: "数学家".into(),
        continuation: false,
        non_streaming: false,
    }
}

fn frame(event: Value) -> SseFrame {
    SseFrame {
        event: event["type"].as_str().map(str::to_owned),
        data: event.to_string(),
    }
}

#[test]
fn native_requests_and_encrypted_tool_history() {
    let mut request = req();
    let initial = build(&request, "test").unwrap();
    assert_eq!(initial.url, "https://api.x.ai/v1/responses");
    assert!(
        initial
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer test")
    );
    assert_eq!(initial.body["instructions"], "数学家");
    assert_eq!(
        initial.body["input"][0]["content"][1]["image_url"],
        "data:image/png;base64,YWJj"
    );
    assert_eq!(initial.body["reasoning"], json!({"effort":"high"}));
    assert_eq!(
        initial.body["include"],
        json!(["reasoning.encrypted_content"])
    );
    assert_eq!(initial.body["store"], false);
    assert!(initial.body.get("max_output_tokens").is_none());
    assert_eq!(initial.body["tools"][0]["name"], "calculate");

    let reasoning = json!({"type":"reasoning","id":"rs1","summary":[{"type":"summary_text","text":"思考"}],"encrypted_content":"preserve-me"});
    let call = json!({"type":"function_call","id":"fc1","call_id":"match-id","name":"calculate","arguments":"{\"n\":120}","status":"completed"});
    let mut decoder = Decoder::new(&request);
    let mut out = Vec::new();
    for event in [
        json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"思考"}),
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","arguments":"","call_id":"match-id","name":"calculate"}}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"n\":"}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"120}"}),
        json!({"type":"response.output_item.done","output_index":1,"item":call}),
        json!({"type":"response.completed","response":{"status":"completed","output":[reasoning,call],
            "usage":{"input_tokens":32,"input_tokens_details":{"cached_tokens":8},"output_tokens":9,
                "output_tokens_details":{"reasoning_tokens":110},"total_tokens":151,"cost_in_usd_ticks":15000000}}}),
    ] {
        out.extend(decoder.push(frame(event)).unwrap());
    }
    assert!(
        out.iter()
            .any(|d| matches!(d,Delta::Tool{index:1,arguments,..} if arguments == "120}"))
    );
    let step = decoder.finish().unwrap();
    assert_eq!(step.thinking, "思考");
    assert_eq!(step.finish_reason, "tool_calls");
    assert_eq!(step.calls[0].arguments, json!({"n":120}));
    assert_eq!(
        step.usage,
        Usage {
            input: 32,
            output: 119,
            cached: 8,
            reasoning: 110,
            cache_written: None,
            cost: Some(0.0015)
        }
    );
    request.turns.push(Turn {
        role: Role::Assistant,
        raw: step.raw,
        calls: step.calls,
        results: vec![ToolResult {
            id: "match-id".into(),
            name: "calculate".into(),
            content: "7".into(),
            failed: false,
        }],
        ..Default::default()
    });
    request.model.max_tokens = Some(5000);
    let next = build(&request, "").unwrap();
    assert_eq!(next.body["input"][1], reasoning);
    assert_eq!(next.body["input"][2], call);
    assert_eq!(
        next.body["input"][3],
        json!({"type":"function_call_output","call_id":"match-id","output":"7"})
    );
    assert_eq!(next.body["max_output_tokens"], 5000);
    request.turns[1].calls[0].arguments = json!({"n":0});
    assert!(build(&request, "").is_err());
}

#[test]
fn visible_text_and_usage_are_not_double_counted() {
    let mut decoder = Decoder::new(&req());
    for event in [
        json!({"type":"response.output_text.delta","delta":"结果为 7。"}),
        json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"结果为 7。"}]}],
            "usage":{"input_tokens":100,"output_tokens":20,"output_tokens_details":{"reasoning_tokens":15},"total_tokens":120,"cost_in_nano_usd":1000000}}}),
    ] {
        decoder.push(frame(event)).unwrap();
    }
    let step = decoder.finish().unwrap();
    assert_eq!(step.text, "结果为 7。");
    assert_eq!(step.usage.output, 20);
    assert_eq!(step.usage.cost, Some(0.001));
    assert_eq!(step.finish_reason, "completed");
}

#[test]
fn legacy_usage_in_the_grok_rest_reference_counts_reasoning_separately() {
    let usage = json!({
        "prompt_tokens":32,"prompt_tokens_details":{"text_tokens":32,"audio_tokens":0,"image_tokens":0,"cached_tokens":8},
        "completion_tokens":9,"completion_tokens_details":{"reasoning_tokens":110,"audio_tokens":0,"accepted_prediction_tokens":0,"rejected_prediction_tokens":0},
        "total_tokens":151,"num_sources_used":0
    });
    let expected = Usage {
        input: 32,
        output: 119,
        reasoning: 110,
        cached: 8,
        cache_written: None,
        cost: None,
    };
    let mut decoder = Decoder::new(&req());
    let output = decoder
        .push(frame(
            json!({"type":"response.completed","response":{"status":"completed","usage":usage}}),
        ))
        .unwrap();
    assert_eq!(output, vec![Delta::Usage(expected)]);
    assert_eq!(decoder.finish().unwrap().usage, expected);
}

#[test]
fn unsupported_images_and_historical_pdfs_are_identified_before_upload() {
    let mut request = req();
    request.model.name = "Grok 4.7".into();
    request.turns[0].attachments[0].mime = "image/gif".into();
    let error = build(&request, "").err().unwrap();
    assert!(error.contains("GIF") && error.contains("Grok 4.7"));
    request.model.pdf = true;
    request.turns[0].attachments[0].mime = "application/pdf".into();
    request.turns.push(Turn {
        text: "追问".into(),
        ..Default::default()
    });
    assert!(build(&request, "").err().unwrap().contains("PDF"));
}

#[test]
fn explicit_error_incomplete_and_disconnect_are_distinct() {
    let mut decoder = Decoder::new(&req());
    decoder.push(frame(json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}))).unwrap();
    let step = decoder.finish().unwrap();
    assert!(step.truncated);
    assert_eq!(step.finish_reason, "max_output_tokens");
    let mut decoder = Decoder::new(&req());
    let err = decoder.push(frame(json!({"type":"response.failed","response":{"error":{"code":"rate_limit_exceeded","message":"private"}}}))).unwrap_err();
    assert!(err.contains("速率") && !err.contains("private"));
    assert!(Decoder::new(&req()).finish().is_err());
}

use crate::{provider, transport};
use tokio::net::TcpListener;

async fn replay(
    listener: &TcpListener,
    request: &Request,
    events: &[Value],
) -> (
    Value,
    Result<Completion, transport::TransportError>,
    Vec<Delta>,
) {
    replay_wire(listener, request, events, false).await
}

async fn replay_wire(
    listener: &TcpListener,
    request: &Request,
    events: &[Value],
    data_only_keepalive: bool,
) -> (
    Value,
    Result<Completion, transport::TransportError>,
    Vec<Delta>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let client = transport::client(Some("")).unwrap();
    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
        }
        let headers = headers.to_ascii_lowercase();
        let size = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut data = vec![0; size];
        reader.read_exact(&mut data).await.unwrap();
        let body: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(body["stream"], true);

        if request.model.protocol == Protocol::Anthropic {
            assert!(
                headers.starts_with("post /v1/messages ")
                    && headers.contains("x-api-key: local-only")
            );
        } else {
            assert!(
                headers.starts_with("post /v1/responses ")
                    && headers.contains("authorization: bearer local-only")
            );
        }
        let mut socket = reader.into_inner();
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        for event in events {
            let bytes = if data_only_keepalive {
                format!("data: {event}\n\n")
            } else {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            };
            for chunk in bytes.as_bytes().chunks(3) {
                socket.write_all(chunk).await.unwrap();
            }
        }

        if data_only_keepalive {
            assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        }
        body
    };
    let mut emitted = vec![];
    let invoke = provider::invoke(
        &client,
        "local-only",
        request,
        Default::default(),
        |delta| {
            emitted.push(delta);
            Ok(())
        },
    );
    let (body, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(serve, invoke)
    })
    .await
    .unwrap();
    (body, result, emitted)
}

// Event payloads from the desktop sseStreamParity test (Anthropic) and Grok's
// troubleshooting-reasoning example (output items) plus streaming guide (usage).
fn normal_turn(claude: bool) -> Vec<Value> {
    if claude {
        vec![
            json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-5","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":100,"output_tokens":1,"cache_read_input_tokens":20,"cache_creation_input_tokens":5}}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"第一步：推导公式。"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqoBCkYIAxgC"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"最终结论："}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"加速度是绝对的 🚀"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":37}}),
            json!({"type":"message_stop"}),
        ]
    } else {
        vec![
            json!({"type":"response.completed","response":{"status":"completed",
              "output":[{"type":"reasoning","summary":[],"encrypted_content":"Hfq+g7jQ...4QfQnY"},
                        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"It is 15°C."}]}],
              "usage":{"input_tokens":1270,"input_tokens_details":{"cached_tokens":1152},"output_tokens":294,"output_tokens_details":{"reasoning_tokens":252},"total_tokens":1564,"cost_in_usd_ticks":25760000}
            }}),
        ]
    }
}

#[tokio::test]
async fn follow_up_after_sqlite_reopen_preserves_native_history() {
    use crate::{
        model::{Message, Segment},
        recovery,
        store::Store,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for protocol in [Protocol::Anthropic, Protocol::Xai] {
        let claude = protocol == Protocol::Anthropic;
        let mut request = local_request(&listener, protocol);
        request.tools.clear();
        if claude {
            request.model.model = "claude-sonnet-4-5".into();
            request.model.effort = Some("high".into());
        }
        let question = if claude {
            "请推导加速度公式。"
        } else {
            "What is the temperature in Paris?"
        };
        request.turns = vec![Turn {
            text: question.into(),
            ..Default::default()
        }];
        let (_, response, deltas) = replay(&listener, &request, &normal_turn(claude)).await;
        let done = response.unwrap();
        let text = if claude {
            "最终结论：加速度是绝对的 🚀"
        } else {
            "It is 15°C."
        };
        assert_eq!(done.text, text);
        assert_eq!(
            done.thinking,
            if claude {
                "第一步：推导公式。"
            } else {
                ""
            }
        );
        assert_eq!(
            done.usage,
            if claude {
                Usage {
                    input: 125,
                    output: 37,
                    cache_written: Some(5),
                    cached: 20,
                    ..Default::default()
                }
            } else {
                Usage {
                    input: 1270,
                    output: 294,
                    cached: 1152,
                    reasoning: 252,
                    cache_written: None,
                    cost: Some(0.002576),
                }
            }
        );
        assert_eq!(deltas.last(), Some(&Delta::Usage(done.usage)));
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("native-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("neutron.sqlite3");
        let db = Store::open(&file).unwrap();
        let topic = db
            .create_assistant_with_topic("数学家", &request.system)
            .unwrap();
        let q = Message {
            id: "q".into(),
            topic_id: topic.id.clone(),
            segments: vec![Segment::Text {
                text: question.into(),
            }],
            ..Default::default()
        };
        let mut answer = Message {
            id: "a".into(),
            topic_id: topic.id.clone(),
            parent_id: Some(q.id.clone()),
            role: Role::Assistant,
            model: Some(request.model.clone()),
            usage: done.usage,
            round_usage: vec![done.usage],
            ..Default::default()
        };
        for delta in deltas {
            match delta {
                Delta::Thinking(text) => answer.segments.push(Segment::Thinking { text }),
                Delta::Text(text) => recovery::append_text(&mut answer, &text),
                _ => {}
            }
        }
        recovery::commit_round(&mut answer, &done).unwrap();
        db.begin(Some(&q), &[answer]).unwrap();
        drop(db);
        let db = Store::open(&file).unwrap();
        let mut path = db.path("a").unwrap();
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(path[1].round_usage, vec![done.usage]);
        let follow_up = if claude {
            "用英文打个招呼。"
        } else {
            "And in Fahrenheit?"
        };
        path.push(Message {
            segments: vec![Segment::Text {
                text: follow_up.into(),
            }],
            ..Default::default()
        });
        let mut changed = request.model.clone();
        changed.endpoint = "https://other.invalid/v1".into();
        let foreign = recovery::history(&path, &changed).unwrap();
        assert!(foreign[1].thinking.is_empty() && foreign[1].raw.is_null());
        assert_eq!(foreign[1].text, text);
        request.turns = recovery::history(&path, &request.model).unwrap();
        let next = if claude {
            vec![
                json!({"type":"message_start","message":{"usage":{"input_tokens":25,"output_tokens":1}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello!"}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}),
                json!({"type":"message_stop"}),
            ]
        } else {
            vec![
                json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"59°F."}]}
        ],"usage":{"input_tokens":199,"output_tokens":1,"total_tokens":200,"cost_in_usd_ticks":158500}}}),
            ]
        };
        let (wire, result, _) = replay(&listener, &request, &next).await;
        let follow = result.unwrap();
        if claude {
            assert_eq!(
                wire["messages"][1]["content"][0],
                json!({"type":"thinking","thinking":"第一步：推导公式。","signature":"EqoBCkYIAxgC"})
            );
            assert_eq!(wire["messages"][1]["content"][1]["text"], text);
            assert_eq!(wire["messages"][2]["content"][0]["text"], follow_up);
            assert_eq!(follow.text, "Hello!");
            assert_eq!(follow.finish_reason, "end_turn");
            assert_eq!((follow.usage.input, follow.usage.output), (25, 15));
        } else {
            assert_eq!(
                wire["input"][1],
                json!({"type":"reasoning","summary":[],"encrypted_content":"Hfq+g7jQ...4QfQnY"})
            );
            assert_eq!(
                wire["input"][2],
                json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"It is 15°C."}]})
            );
            assert_eq!(wire["input"][3]["content"][0]["text"], follow_up);
            assert!(wire.get("previous_response_id").is_none());
            assert_eq!(wire["store"], false);
            assert_eq!(follow.text, "59°F.");
            assert_eq!(follow.finish_reason, "completed");
            assert_eq!(follow.usage.cost, Some(0.00001585));
        }
    }
}

#[tokio::test]
async fn native_errors_deliver_final_usage_without_echoing_server_messages() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for protocol in [Protocol::Anthropic, Protocol::Xai] {
        let request = local_request(&listener, protocol);
        let (events, expected) = if protocol == Protocol::Anthropic {
            (
                vec![
                    json!({"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":2}}}),
                    json!({"type":"error","error":{"type":"overloaded_error","message":"private"},"usage":{"output_tokens":6}}),
                ],
                Usage {
                    input: 12,
                    output: 6,
                    cached: 2,
                    ..Default::default()
                },
            )
        } else {
            (
                vec![
                    json!({"type":"response.failed","response":{"error":{"code":"server_error","message":"private"},
                "usage":{"input_tokens":14,"output_tokens":2,"output_tokens_details":{"reasoning_tokens":8},"total_tokens":24,"cost_in_usd_ticks":158500}}}),
                ],
                Usage {
                    input: 14,
                    output: 10,
                    reasoning: 8,
                    cost: Some(0.00001585),
                    ..Default::default()
                },
            )
        };
        let (_, result, emitted) = replay(&listener, &request, &events).await;
        let error = result.unwrap_err();
        assert!(!error.to_string().contains("private"));
        assert_eq!(emitted.last(), Some(&Delta::Usage(expected)));
    }
}

fn local_request(listener: &TcpListener, protocol: Protocol) -> Request {
    let mut request = req();
    request.model.protocol = protocol;
    request.model.endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    request.model.effort = None;
    if protocol == Protocol::Anthropic {
        request.model.model = "claude-sonnet-5-5".into();
    }
    request
}

#[tokio::test]
async fn data_only_terminal_frames_finish_before_http_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for protocol in [Protocol::Anthropic, Protocol::Xai, Protocol::Responses] {
        let request = local_request(&listener, protocol);
        let claude = protocol == Protocol::Anthropic;
        let events = normal_turn(claude);
        let (_, result, emitted) = replay_wire(&listener, &request, &events, true).await;
        let done = result.unwrap();
        assert_eq!(
            done.text,
            if claude {
                "最终结论：加速度是绝对的 🚀"
            } else {
                "It is 15°C."
            }
        );
        assert_eq!(done.usage.output, if claude { 37 } else { 294 });
        assert_eq!(emitted.last(), Some(&Delta::Usage(done.usage)));
    }
}

#[tokio::test]
async fn data_only_terminal_errors_are_distinct_from_disconnects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for protocol in [Protocol::Anthropic, Protocol::Xai, Protocol::Responses] {
        let request = local_request(&listener, protocol);
        let mut events = if protocol == Protocol::Anthropic {
            vec![
                json!({"type":"message_start","message":{}}),
                json!({"type":"message_stop"}),
            ]
        } else {
            vec![
                json!({"type":"response.created","response":{"status":"in_progress"}}),
                json!({"type":"response.completed","response":{"status":"completed","output":[
                    {"type":"function_call","name":"lookup","call_id":"c","arguments":"{"}
                ]}}),
            ]
        };
        let (_, result, _) = replay_wire(&listener, &request, &events, true).await;
        assert!(matches!(
            result,
            Err(transport::TransportError::Protocol(_))
        ));
        events.pop();
        let (_, result, _) = replay(&listener, &request, &events).await;
        assert!(matches!(
            result,
            Err(transport::TransportError::MissingEnd(_))
        ));
    }
}

#[tokio::test]
async fn refusal_without_message_stop_is_not_retryable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = local_request(&listener, Protocol::Anthropic);
    let events = [
        json!({"type":"message_start","message":{"usage":{"input_tokens":21}}}),
        json!({"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":6}}),
    ];
    let (_, result, emitted) = replay(&listener, &request, &events).await;
    let error = result.unwrap_err();
    assert!(
        !error.retryable() && error.to_string().contains("refusal"),
        "{error}"
    );
    assert!(matches!(emitted.last(), Some(Delta::Usage(u)) if u.input == 21 && u.output == 6));
}

#[tokio::test]
async fn loopback_native_tool_roundtrips() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for protocol in [Protocol::Anthropic, Protocol::Xai] {
        let mut request = local_request(&listener, protocol);
        let claude = protocol == Protocol::Anthropic;
        for second in [false, true] {
            let events = if claude {
                let mut events = vec![
                    json!({"type":"message_start","message":{"content":[],"usage":{"input_tokens":20}}}),
                ];
                let block = if second {
                    json!({"type":"text","text":"最少 7 个"})
                } else {
                    json!({"type":"tool_use","id":"call-7","name":"calculate","input":{"n":5}})
                };
                let reason = if second { "end_turn" } else { "tool_use" };
                events.extend([
                        json!({"type":"content_block_start","index":0,"content_block":block}),
                        json!({"type":"content_block_stop","index":0}),
                        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":4}}),
                        json!({"type":"message_stop"})
                    ]);
                events
            } else {
                let item = if second {
                    json!({"type":"message","content":[{"type":"output_text","text":"最少 7 个"}]})
                } else {
                    json!({"type":"function_call","call_id":"call-7","name":"calculate","arguments":"{\"n\":5}"})
                };
                vec![
                    json!({"type":"response.completed","response":{"status":"completed","output":[item],"usage":{"input_tokens":20,"output_tokens":4}}}),
                ]
            };

            let (body, result, _) = replay(&listener, &request, &events).await;
            assert!(body.get("reasoning").is_none());
            if second {
                if claude {
                    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "call-7");
                    assert_eq!(body["messages"][2]["content"][0]["content"], "7");
                } else {
                    assert_eq!(body["input"][2]["call_id"], "call-7");
                    assert_eq!(body["input"][2]["output"], "7");
                }
            }
            let done = result.unwrap();
            assert_eq!((done.usage.input, done.usage.output), (20, 4));
            if second {
                assert_eq!(done.text, "最少 7 个");
            } else {
                assert_eq!(done.calls[0].arguments, json!({"n":5}));
                request.turns.push(Turn {
                    role: Role::Assistant,
                    calls: done.calls,
                    raw: done.raw,
                    results: vec![ToolResult {
                        id: "call-7".into(),
                        name: "calculate".into(),
                        content: "7".into(),
                        failed: false,
                    }],
                    ..Default::default()
                });
            }
        }
    }
}
