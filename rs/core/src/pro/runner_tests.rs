use super::run;
use crate::{model::*, provider, transport};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{Duration, timeout},
};
use tokio_util::sync::CancellationToken;

fn input() -> Request {
    Request {
        model: ModelConfig {
            protocol: Protocol::OpenRouter,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            tools: true,
            max_tokens: Some(2000),
            ..Default::default()
        },
        system: "严谨核实数学结论".into(),
        turns: vec![Turn {
            text: "每个素数都是奇数吗？".into(),
            ..Default::default()
        }],
        tools: vec![Tool {
            name: "python".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn response(text: &str) -> Completion {
    Completion {
        text: text.into(),
        finish_reason: "stop".into(),
        usage: Usage {
            input: 5,
            output: 3,
            ..Default::default()
        },
        ..Default::default()
    }
}

async fn request(server: &TcpListener) -> (TcpStream, Value) {
    request_at(server, "/v1/chat/completions").await
}

async fn request_at(server: &TcpListener, path: &str) -> (TcpStream, Value) {
    let (conn, _) = server.accept().await.unwrap();
    let mut reader = BufReader::new(conn);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    assert!(headers.starts_with(&format!("POST {path} ")));
    let length = headers
        .lines()
        .find_map(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("content-length: ")?
                .parse::<usize>()
                .ok()
        })
        .unwrap();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    (reader.into_inner(), serde_json::from_slice(&body).unwrap())
}

async fn reply(mut conn: TcpStream, delta: Value) {
    let finish = if delta["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}],"usage":{"prompt_tokens":10,"completion_tokens":3,"completion_tokens_details":{"reasoning_tokens":2},"cost":0.002}});
    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    conn.write_all(header.as_bytes()).await.unwrap();
    conn.write_all(body.as_bytes()).await.unwrap();
}

async fn json_reply(mut conn: TcpStream, body: String) {
    conn.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
}

async fn exercise_server(server: TcpListener) {
    // Do not release any response until all four initial requests are on the wire.
    let mut connections = vec![];
    let mut first = None;
    for _ in 0..4 {
        let (conn, body) = request(&server).await;
        assert_eq!(body["max_tokens"], 2000);
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("共 4 条")
        );
        let tools = body["tools"].as_array().unwrap();
        let parameters = |name: &str| {
            &tools
                .iter()
                .find(|t| t["function"]["name"] == name)
                .unwrap()["function"]["parameters"]
        };
        assert_eq!(
            parameters("propose_claim")["required"],
            json!(["statement"])
        );
        assert!(parameters("check_peers").get("required").is_none());
        assert_eq!(
            parameters("check_peers")["properties"]["route"]["description"],
            "要查看的路线（可选，A, B, C, D）"
        );
        assert_eq!(
            parameters("send_peer_message")["properties"]["to"]["description"],
            "目标路线（A, B, C, D 或 all）"
        );
        assert_eq!(
            parameters("submit_candidate")["properties"]["evidence"]["description"],
            "关键推导步骤、取等点或反例验证"
        );
        assert!(!body.to_string().contains("python"));
        assert_eq!(&body, first.get_or_insert(body.clone()));
        connections.push(conn);
    }
    connections
        .pop()
        .unwrap()
        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
        .await
        .unwrap();
    reply(connections.pop().unwrap(), json!({"content":"2 是素数。"})).await;
    reply(connections.pop().unwrap(), json!({"content":"2 是偶数。"})).await;
    reply(connections.pop().unwrap(),json!({"reasoning":"核对素数定义。","tool_calls":[{"index":0,"id":"read","type":"function","function":{"name":"query_graph","arguments":"{}"}}]})).await;
    let (conn, body) = request(&server).await;
    assert_eq!(body["messages"][2]["reasoning"], "核对素数定义。");
    assert_eq!(body["messages"][3]["tool_call_id"], "read");
    reply(conn,json!({"tool_calls":[{"index":0,"id":"candidate","function":{"name":"submit_candidate","arguments":r#"{"answer":"不成立","evidence":"2 构成反例"}"#}}]})).await;
    let (conn, body) = request(&server).await;
    assert!(body["tools"].is_null());
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert!(body.to_string().contains("核对素数定义。"));
    assert_eq!(body["stream"], false);
    assert!(body.get("stream_options").is_none());
    assert_eq!(body["max_tokens"], 480);
    let body = json!({
        "choices":[{"message":{"role":"assistant","content":"**检验**：反例成立。"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":10,"completion_tokens":3,"completion_tokens_details":{"reasoning_tokens":2},"cost":0.002}
    }).to_string();
    json_reply(conn, body).await;
    let (conn, body) = request(&server).await;
    let synthesis = body["messages"][2]["content"].as_str().unwrap();
    assert!(body["tools"].is_null());
    for text in ["2 构成反例", "2 是素数。", "2 是偶数。"] {
        assert!(synthesis.contains(text));
    }
    assert!(!synthesis.contains("HTTP 503"));
    reply(conn, json!({"content":"不成立，因为 2 是偶素数。"})).await;
}

#[tokio::test]
async fn four_http_routes_one_failure_and_a_tool_round_feed_summary_and_synthesis() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut req = input();
    req.model.endpoint = format!("http://{}/v1", server.local_addr().unwrap());
    let client = transport::client(Some("")).unwrap();
    let mut msg = Message::default();
    let turn = run(
        req,
        &mut msg,
        CancellationToken::new(),
        |request, cancel, feed| {
            let client = &client;
            async move {
                provider::invoke(client, "", &request, cancel, feed)
                    .await
                    .map_err(|e| e.to_string())
            }
        },
        |_| Ok(()),
    );
    timeout(Duration::from_secs(4), async {
        let (result, ()) = tokio::join!(turn, exercise_server(server));
        result.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(msg.text(), "不成立，因为 2 是偶素数。");
    assert!(matches!(&msg.segments[0],Segment::Thinking{text} if text=="**检验**\n\n反例成立。"));
    assert_eq!(msg.rounds.len(), 1);
    assert_eq!(msg.rounds[0].text, msg.text());
    assert_eq!(msg.usage.input, 60);
    assert_eq!(msg.usage.output, 18);
    assert_eq!(msg.usage.reasoning, 12);
    assert!((msg.usage.cost.unwrap() - 0.012).abs() < 1e-9);
    assert_eq!(msg.round_usage.len(), 6);
    let pro = msg.pro.unwrap();
    assert_eq!(pro["summaryUsage"]["input"], 10);
    assert_eq!(pro["synthesisUsage"]["input"], 10);
    let routes = pro["routes"].as_array().unwrap();
    assert_eq!(routes.iter().filter(|r| r["status"] == "done").count(), 3);
    assert!(
        routes
            .iter()
            .any(|r| r["status"] == "failed" && r["error"].as_str().unwrap().contains("503"))
    );
    assert!(
        routes
            .iter()
            .any(|r| r["evidence"] == "2 构成反例" && r["usage"]["input"] == 20)
    );
}

#[tokio::test]
async fn manual_stop_and_restart_only_run_unfinished_routes() {
    let cancel = CancellationToken::new();
    let mut msg = Message::default();
    let index = std::sync::atomic::AtomicUsize::new(0);
    let mut names = vec![];
    let result = run(
        input(),
        &mut msg,
        cancel.clone(),
        |req, _, _| {
            assert!(req.tools.iter().any(|t| t.name == "submit_candidate"));
            let idx = index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                if idx >= 2 {
                    std::future::pending::<()>().await;
                }
                Ok(response("2 是反例"))
            }
        },
        |m| {
            let routes = m.pro.as_ref().unwrap()["routes"].as_array().unwrap();
            if routes.iter().filter(|r| r["status"] == "done").count() == 2 {
                cancel.cancel();
            }
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    let mut saved: Message = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
    assert_eq!(saved.usage.input, 10);
    let pro = saved.pro.as_ref().unwrap();
    for r in pro["routes"].as_array().unwrap() {
        if r["status"] == "done" {
            names.push(r["id"].clone())
        }
    }
    let count = std::sync::atomic::AtomicUsize::new(0);
    run(
        input(),
        &mut saved,
        CancellationToken::new(),
        |req, _, _| {
            let text = if !req.tools.is_empty() {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                "2 是偶数"
            } else {
                "反例为 2"
            };
            async move { Ok(response(text)) }
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(count.into_inner(), 2);
    assert_eq!(saved.usage.input, 25);
    assert_eq!(saved.text(), "反例为 2");
    for r in saved.pro.as_ref().unwrap()["routes"].as_array().unwrap() {
        if names.contains(&r["id"]) {
            assert_eq!(r["answer"], "2 是反例")
        }
    }
}

#[tokio::test]
async fn incomplete_synthesis_resumes_without_replaying_routes_or_summary() {
    let mut base = input();
    base.model.effort = Some("low".into());
    base.model.temperature = Some(0.25);
    base.model.provider = Some(json!({"only":["DeepSeek"]}));
    let mut msg = Message {
        model: Some(base.model.clone()),
        timings: Some(MessageTimings::default()),
        ..Default::default()
    };
    let check_wire = |r: &Request| {
        let body = crate::chat::build(r, "").unwrap().body;
        assert_eq!(body["model"], "deepseek/deepseek-v4.1-flash-1214");
        assert_eq!(body["provider"], json!({"only":["DeepSeek"]}));
        let summary = r.tools.is_empty() && r.turns.len() == 1;
        assert_eq!(body["stream"], !summary);
        assert_eq!(body["max_tokens"], if summary { 480 } else { 2000 });
        assert_eq!(body["temperature"], 0.25);
        assert_eq!(
            body["reasoning"]["effort"],
            if summary { "none" } else { "low" }
        );
    };
    let result = run(
        base.clone(),
        &mut msg,
        CancellationToken::new(),
        |req, _, mut feed| async move {
            check_wire(&req);
            if !req.tools.is_empty() {
                feed(Delta::Thinking("检查边界".into()))?;
                return Ok(response("2 是反例"));
            }
            if req.turns.len() == 1 {
                return Ok(response("摘要\n\n检验反例"));
            }
            feed(Delta::Text("反例".into()))?;
            feed(Delta::Usage(Usage {
                input: 3,
                output: 2,
                cost: Some(0.03125),
                ..Default::default()
            }))?;
            Err("断线".into())
        },
        |_| Ok(()),
    )
    .await;
    assert_eq!(result.unwrap_err(), "断线");
    assert_eq!(msg.text(), "反例");
    assert_eq!(msg.usage.input, 28);
    let prior = msg.timings.as_ref().unwrap().rounds.clone();
    assert_eq!(prior.len(), msg.round_usage.len());
    assert!(prior.iter().all(Option::is_some));
    let mut restored: Message = serde_json::from_value(serde_json::to_value(msg).unwrap()).unwrap();
    run(
        base,
        &mut restored,
        CancellationToken::new(),
        |req, _, mut sink| async move {
            check_wire(&req);
            assert!(req.tools.is_empty());
            assert_eq!(req.turns[2].text, "反例");
            assert_eq!(req.turns[2].role, Role::Assistant);
            assert!(req.turns[3].text.contains("接着写"));
            sink(Delta::Text("为 ".into()))?;
            let mut done = response("为 2。");
            done.usage.cost = Some(0.0625);
            sink(Delta::Usage(done.usage))?;
            Ok(done)
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(restored.text(), "反例为 2。");
    assert_eq!(restored.segments.len(), 2);
    assert_eq!(restored.usage.input, 33);
    let times = restored.timings.as_ref().unwrap();
    assert_eq!(times.rounds.len(), restored.round_usage.len());
    assert_eq!(times.rounds[..prior.len()], prior);
    assert!(
        times
            .rounds
            .last()
            .unwrap()
            .as_ref()
            .unwrap()
            .time_first_token_ms
            .is_some()
    );
    assert_eq!(times.thinking.len(), 1);
    assert!(times.thinking[0].duration_ms.is_some() && times.thinking[0].started_at.is_none());
    assert_eq!(restored.usage.cost, Some(0.09375));
    assert_eq!(restored.round_usage.len(), 7);
    assert_eq!(restored.pro.as_ref().unwrap()["synthesisUsage"]["input"], 8);
    assert_eq!(
        restored.pro.as_ref().unwrap()["synthesisUsage"]["cost"],
        0.09375
    );
}

#[tokio::test]
async fn native_pro_never_launches_parallel_requests() {
    for model in [
        "openai/gpt-6.3-astra",
        "openai/gpt-6.2-sol",
        "gpt-5.5-pro",
        "openai/gpt-5.5-pro:free",
        "o3-pro:cloud",
    ] {
        let mut req = input();
        req.model.model = model.into();
        if model.ends_with("astra") || model.ends_with("-sol") {
            req.model.effort = Some("pro".into());
        }
        let err = run(
            req,
            &mut Message::default(),
            CancellationToken::new(),
            |_, _, _| async { panic!("native pro should not enter the collaborative harness") },
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(err.contains("不能同时使用"));
    }
}

#[tokio::test]
async fn stop_during_synthesis_keeps_already_received_text_and_usage() {
    let mut msg = Message::default();
    let cancel = CancellationToken::new();
    run(
        input(),
        &mut msg,
        cancel.clone(),
        |req, _, mut feed| {
            let stop = cancel.clone();
            async move {
                if !req.tools.is_empty() {
                    return Ok(response("2 是反例"));
                }
                feed(Delta::Text("最终结论".into()))?;
                feed(Delta::Usage(Usage {
                    input: 8,
                    output: 1,
                    ..Default::default()
                }))?;
                stop.cancel();
                std::future::pending().await
            }
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert_eq!(msg.text(), "最终结论");
    assert_eq!(msg.usage.input, 28);
    assert_eq!(msg.pro.as_ref().unwrap()["synthesisUsage"]["output"], 1);
}

#[tokio::test]
async fn long_route_resumes_the_next_tool_exchange_inside_the_original_question() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut req = input();
    req.model.context_window = Some(8192);
    req.turns[0].attachments = vec![Attachment {
        layout: None,
        name: "素数.txt".into(),
        mime: "text/plain".into(),
        data: "2, 3, 5, 7".into(),
    }];
    let mut message = Message {
        model: Some(req.model.clone()),
        ..Default::default()
    };
    let initial = AtomicUsize::new(0);
    let rounds = AtomicUsize::new(0);
    for pass in 0..2 {
        let stop = CancellationToken::new();
        let (question, initial, rounds) = (&req.turns[0], &initial, &rounds);
        let result = run(
            req.clone(),
            &mut message,
            stop.clone(),
            |r, _, _| async move {
                if r.tools.is_empty() && r.turns.len() == 1 {
                    return Ok(response("检查素数定义"));
                }
                assert!(
                    r.turns.contains(question),
                    "original question and attachment lost"
                );
                assert_eq!(r.model.max_tokens, Some(2000));
                if r.tools.is_empty() {
                    assert!(r.turns.last().unwrap().text.contains("2 是唯一的偶素数"));
                    return Ok(response("命题不成立。"));
                }
                if r.turns.len() == 1 {
                    let n = initial.fetch_add(1, Ordering::Relaxed);
                    if n > 0 {
                        return Ok(response(&format!("{} 是奇素数", 2 * n + 1)));
                    }
                }
                let n = rounds.fetch_add(1, Ordering::Relaxed) + 1;
                if n > 1 {
                    let last = r.turns.iter().rev().find(|t| !t.calls.is_empty()).unwrap();
                    assert_eq!(last.calls[0].id, format!("probe-{}", n - 1));
                    assert_eq!(last.calls[0].id, last.results[0].id);
                    let outbound = crate::chat::build(&r, "")?.body;
                    let tool = outbound["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .rev()
                        .find(|v| v["role"] == "tool")
                        .unwrap();
                    assert_eq!(tool["tool_call_id"], last.calls[0].id);
                    assert!(
                        outbound["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v["reasoning"] == last.thinking)
                    );
                }
                if n > 16 {
                    assert!(r.turns.len() < n, "route history did not compact");
                }
                assert!(n <= 48, "route exceeded 6 steps of 8 exchanges");
                let (name, arguments) = if n == 48 {
                    (
                        "submit_candidate",
                        json!({"answer":"2 是唯一的偶素数","evidence":"更大的偶数至少有因子 2。"}),
                    )
                } else {
                    ("query_graph", json!({}))
                };
                let thinking = "分解偶数的质因子。".repeat(64);
                Ok(Completion {
                    calls: vec![ToolCall {
                        id: format!("probe-{n}"),
                        name: name.into(),
                        arguments,
                    }],
                    finish_reason: "tool_calls".into(),
                    raw: json!({"role":"assistant","reasoning":thinking}),
                    thinking,
                    ..response("")
                })
            },
            |m| {
                if pass == 0
                    && m.pro.as_ref().unwrap()["routes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["usage"]["input"] == 80)
                {
                    stop.cancel();
                }
                Ok(())
            },
        )
        .await;
        if pass == 0 {
            assert!(result.is_err());
            assert_eq!(rounds.load(Ordering::Relaxed), 16);
            message = serde_json::from_str(&serde_json::to_string(&message).unwrap()).unwrap();
        } else {
            result.unwrap();
        }
    }
    assert_eq!(initial.into_inner(), 4);
    assert_eq!(rounds.into_inner(), 48);
    let pro = message.pro.unwrap();
    let long = pro["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["step"] == 6)
        .unwrap();
    assert_eq!(long["status"], "done");
    assert_eq!(long["usage"]["input"], 240);
    assert_eq!(long["answer"], "2 是唯一的偶素数");
}

#[tokio::test]
async fn alternate_model_suffixes_and_resumed_private_text_survive_the_wire_request() {
    let mut req = input();
    req.model.model = "deepseek/deepseek-v4.1-flash-1017:free".into();
    let stop = CancellationToken::new();
    let mut msg = Message {
        model: Some(req.model.clone()),
        ..Default::default()
    };
    run(
        req.clone(),
        &mut msg,
        stop.clone(),
        |_, _, mut sink| {
            let stop = stop.clone();
            async move {
                sink(Delta::Text("素数中".into()))?;
                stop.cancel();
                std::future::pending().await
            }
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |r, _, _| async move {
            let outbound = crate::chat::build(&r, "")?.body;
            assert_eq!(outbound["model"], "deepseek/deepseek-v4.1-flash-1017:free");
            if !r.tools.is_empty() {
                assert!(!r.tools.iter().any(|t| t.name == "send_peer_message"));
                if r.turns.len() > 1 {
                    assert_eq!(outbound["messages"][2]["content"], "素数中");
                    return Ok(response("只有 2 是偶数。"));
                }
                return Ok(response("命题不成立。"));
            }
            assert!(r.turns[1].text.contains("素数中只有 2 是偶数。"));
            Ok(response("2 是反例。"))
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(msg.text(), "2 是反例。");
}

#[tokio::test]
async fn cancelled_draft_keeps_split_tag_out_of_the_candidate_and_preserves_the_prefix() {
    let mut req = input();
    req.model.tools = false;
    let stop = CancellationToken::new();
    let mut msg = Message::default();
    run(
        req.clone(),
        &mut msg,
        stop.clone(),
        |_, _, mut sink| {
            let stop = stop.clone();
            async move {
                sink(Delta::Text("素数中<sta".into()))?;
                stop.cancel();
                std::future::pending().await
            }
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |r, _, _| async move {
            if r.system.contains("协作的草稿") {
                return if r.turns.len() > 1 {
                    Ok(response("tus>核查</status>只有 2 是偶数。"))
                } else {
                    Ok(response("存在反例。"))
                };
            }
            if r.turns.len() > 1 {
                let prompt = &r.turns[1].text;
                assert!(prompt.contains("素数中只有 2 是偶数。"));
                assert!(!prompt.contains("</status>"));
            }
            Ok(response("结论不成立。"))
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn all_drafts_disconnect_twice_inside_a_tag_then_resume_from_the_saved_prefix() {
    let mut req = input();
    req.model.tools = false;
    let mut msg = Message::default();
    for piece in ["素数中<sta", "tus>复核</sta"] {
        let error = run(
            req.clone(),
            &mut msg,
            CancellationToken::new(),
            |r, _, mut sink| async move {
                if r.non_streaming {
                    assert!(!r.turns[0].text.contains("<sta"));
                    return Ok(response("**边界**\n\n核实反例。"));
                }
                assert!(r.system.contains("协作的草稿"));
                sink(Delta::Text(piece.into()))?;
                Err("中断".into())
            },
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "中断");
        msg = serde_json::from_value(serde_json::to_value(msg).unwrap()).unwrap();
    }
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |r, _, _| async move {
            if r.system.contains("协作的草稿") {
                let preceding: String = r
                    .turns
                    .iter()
                    .filter(|t| t.role == Role::Assistant)
                    .map(|t| t.text.as_str())
                    .collect();
                assert_eq!(preceding, "素数中<status>复核</sta");
                return Ok(response("tus>只有 2 是偶数。"));
            }
            if r.turns.len() > 1 {
                assert_eq!(r.turns[1].text.matches("素数中只有 2 是偶数。").count(), 4);
                assert!(!r.turns[1].text.contains("tus>"));
            }
            Ok(response("反例是 2。"))
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(msg.text(), "反例是 2。");
}

#[tokio::test]
async fn draft_model_does_not_receive_tools_or_publish_internal_tags() {
    let mut req = input();
    req.model.tools = false;
    let mut msg = Message::default();
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |req, _, _| async move {
            assert!(req.tools.is_empty());
            if req.system.contains("协作的草稿") {
                return Ok(response("<status>核对边界</status>反例 2"));
            }
            if req.turns.len() == 1 {
                return Ok(response("核对边界"));
            }
            let prompt = &req.turns[1].text;
            assert!(prompt.contains("反例 2"));
            assert!(!prompt.contains("<status>"));
            Ok(response("结论不成立"))
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(msg.text(), "结论不成立");
    assert!(
        msg.pro.unwrap()["routes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["answer"] == "反例 2")
    );
}

#[tokio::test]
async fn preempted_route_retains_the_last_decoded_usage_even_if_its_event_is_queued() {
    use super::{CoordinatorConfig, ProCoordinator, session::Session};
    let mut req = input();
    req.model.model = "deepseek/deepseek-v4-pro".into();
    let mut msg = Message::default();
    let mut session = Session::load(&req, &msg).unwrap();
    session.coord = ProCoordinator::new(CoordinatorConfig {
        initial_routes: Some(2),
        preempt_after_ms: Some(0.),
        preempt_min_chars: Some(0),
        ..Default::default()
    });
    session.snapshot(&mut msg, false);
    let stop = CancellationToken::new();
    let index = std::sync::atomic::AtomicUsize::new(0);
    let result = run(
        req,
        &mut msg,
        stop.clone(),
        |_, _, mut feed| {
            let n = index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                if n == 0 {
                    feed(Delta::Thinking(
                        "<send to='B' kind='counterexample'>2 是反例</send>".into(),
                    ))?;
                } else {
                    feed(Delta::Usage(Usage {
                        input: 233,
                        ..Default::default()
                    }))?;
                    feed(Delta::Usage(Usage {
                        input: 233,
                        output: 17,
                        cost: Some(0.004),
                        ..Default::default()
                    }))?;
                }
                std::future::pending().await
            }
        },
        |m| {
            if m.pro.as_ref().unwrap()["routes"][1]["step"] == 2 {
                stop.cancel();
            }
            Ok(())
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(msg.usage.input, 233);
    assert_eq!(msg.usage.output, 17);
    assert_eq!(msg.round_usage.len(), 1);
    assert_eq!(msg.pro.unwrap()["routes"][1]["usage"]["cost"], 0.004);
}

#[tokio::test]
async fn failed_interaction_summary_is_reported_and_does_not_block_synthesis() {
    let mut msg = Message::default();
    let sent = std::sync::atomic::AtomicBool::new(false);
    run(input(),&mut msg,CancellationToken::new(),|r,_,mut sink|{
        let notify=!r.tools.is_empty() && !sent.swap(true,std::sync::atomic::Ordering::Relaxed);
        async move{
            if notify {
                return Ok(Completion {
                    calls:vec![ToolCall{id:"check".into(),name:"send_peer_message".into(),
                    arguments:json!({"to":"all","kind":"counterexample","body":"2 是偶素数"})}],
                    finish_reason:"tool_calls".into(),
                    ..response("")
                });
            }
            if !r.tools.is_empty(){ return Ok(response("不成立")); }
            if r.turns.len()==1 {
                sink(Delta::Usage(Usage{input:17,..Default::default()}))?;
                return Err("摘要连接中断".into());
            }
            assert!(r.turns[1].text.contains("2 是偶素数"));
            Ok(response("2 是反例。"))
        }
    },|_|Ok(())).await.unwrap();
    assert!(matches!(&msg.segments[0],Segment::Thinking{text} if text.contains("摘要生成失败")));
    assert_eq!(msg.pro.as_ref().unwrap()["summaryUsage"]["input"], 17);
    assert_eq!(msg.text(), "2 是反例。");
}

#[tokio::test]
async fn all_failed_after_thinking_publishes_the_last_summary_without_synthesis() {
    let mut msg = Message::default();
    let result = run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, mut sink| async move {
            if req.tools.is_empty() {
                assert_eq!(req.turns.len(), 1);
                assert!(req.turns[0].text.contains("检查反例"));
                return Ok(response("**检查反例**\n\n仍在核对偶素数。"));
            }
            sink(Delta::Thinking("检查反例".into()))?;
            Err("断线".into())
        },
        |_| Ok(()),
    )
    .await;
    assert_eq!(result.unwrap_err(), "断线");
    assert_eq!(msg.round_usage.len(), 1);
    assert!(
        matches!(msg.segments.as_slice(), [Segment::Thinking {text}] if text.contains("仍在核对偶素数"))
    );
    assert!(msg.pro.as_ref().unwrap()["state"].is_object());
}

#[tokio::test]
async fn silent_routes_yield_to_synthesis_at_the_exploration_deadline() {
    silent_exploration(Some(100.)).await;
}

#[tokio::test]
#[ignore = "uses the full 240-second exploration deadline"]
async fn silent_routes_at_the_default_wall_clock_deadline() {
    silent_exploration(None).await;
}

async fn silent_exploration(limit: Option<f64>) {
    use super::{CoordinatorConfig, ProCoordinator, session::Session};
    let req = input();
    let mut msg = Message::default();
    if let Some(ms) = limit {
        let mut session = Session::load(&req, &msg).unwrap();
        session.coord = ProCoordinator::new(CoordinatorConfig {
            user_question: req.turns[0].text.clone(),
            max_explore_ms: Some(ms),
            ..Default::default()
        });
        session.snapshot(&mut msg, false);
    }
    let start = tokio::time::Instant::now();
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |r, _, mut sink| async move {
            if r.tools.is_empty() {
                assert_eq!(r.turns.len(), 2);
                assert_eq!(r.turns[0].text, "每个素数都是奇数吗？");
                return Ok(response("反例是 2。"));
            }
            sink(Delta::Usage(Usage {
                input: 19,
                ..Default::default()
            }))?;
            std::future::pending().await
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert!(start.elapsed().as_millis() >= limit.unwrap_or(240_000.) as u128);
    assert_eq!(msg.usage.input, 81);
    assert_eq!(msg.round_usage.len(), 5);
    assert_eq!(msg.text(), "反例是 2。");
    assert!(
        msg.pro.as_ref().unwrap()["routes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "stopped")
    );
}

#[tokio::test]
async fn no_synthesis_after_total_failure_until_explicit_resume() {
    let mut msg = Message::default();
    let error = run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, _| async move {
            assert!(!req.tools.is_empty());
            Err("无连接".into())
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert_eq!(error, "无连接");
    assert!(
        msg.pro.as_ref().unwrap()["routes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "failed")
    );
    run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, _| async move {
            if req.tools.is_empty() {
                Ok(response("结论不成立"))
            } else {
                Ok(response("反例 2"))
            }
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(msg.text(), "结论不成立");
}

#[tokio::test]
async fn synthesis_thinking_only_and_explicit_length_are_resumable() {
    let mut msg = Message::default();
    let err = run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, _| async move {
            if !req.tools.is_empty() {
                return Ok(response("2 是反例"));
            }
            Ok(Completion {
                thinking: "检查".into(),
                ..response("")
            })
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert!(err.contains("没有返回最终正文"));
    assert!(msg.text().is_empty());
    run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, _| async move {
            assert!(req.tools.is_empty());
            Ok(Completion {
                finish_reason: "length".into(),
                truncated: true,
                ..response("反例")
            })
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert_eq!(msg.status, Status::Length);
    assert_eq!(msg.text(), "反例");
    assert_eq!(msg.finish_reason.as_deref(), Some("length"));
    assert!(!msg.pro.as_ref().unwrap()["state"].is_null());
}

#[tokio::test]
async fn sqlite_reopen_between_exploration_and_summary_does_not_reissue_routes() {
    use crate::{recovery, store::Store};
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    struct Profile(PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let dir = Profile(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("pro-{}", uuid::Uuid::new_v4())),
    );
    fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("session.sqlite");
    let store = Store::open(&path).unwrap();
    let req = input();
    let question = Message {
        id: "q".into(),
        topic_id: "default".into(),
        segments: vec![Segment::Text {
            text: req.turns[0].text.clone(),
        }],
        ..Default::default()
    };
    let mut answer = Message {
        id: "a".into(),
        topic_id: question.topic_id.clone(),
        parent_id: Some(question.id.clone()),
        role: Role::Assistant,
        model: Some(req.model.clone()),
        status: Status::Streaming,
        pro: Some(json!({"summaryModel":{
            "id":"quick-provider::light", "name":"Quick", "model":"light", "protocol":"chat",
            "endpoint":"https://summary.invalid/v1", "options":{"temperature":0.5,"usagePricing":{"reportedCurrency":"USD","snapshot":null}}
        }})),
        ..Default::default()
    };
    store
        .begin(Some(&question), std::slice::from_ref(&answer))
        .unwrap();
    let first_save = tokio::sync::Notify::new();
    let ready = tokio::sync::Notify::new();
    let first = std::sync::atomic::AtomicBool::new(true);
    let receipt = Usage {
        input: 13,
        output: 8,
        reasoning: 3,
        cached: 2,
        cache_written: None,
        cost: Some(0.125),
    };
    let interrupted = run(
        req.clone(),
        &mut answer,
        CancellationToken::new(),
        |_, _, mut sink| {
            let hold = first.swap(false, std::sync::atomic::Ordering::Relaxed);
            let first_save = &first_save;
            async move {
                if hold {
                    sink(Delta::Usage(Usage {
                        input: 8,
                        ..Default::default()
                    }))?;
                    sink(Delta::Text("2 为".into()))?;
                    first_save.notified().await;
                    sink(Delta::Usage(receipt))?;
                    return std::future::pending().await;
                }
                Ok(response("2 为偶数"))
            }
        },
        |m| {
            store.save(m)?;
            if m.usage.input == 23 {
                first_save.notify_one();
            }
            if m.usage.input == 28 {
                ready.notify_one();
            }
            Ok(())
        },
    );
    tokio::select! {
        result = interrupted => panic!("expected open stream, got {result:?}"),
        _ = ready.notified() => (),
        _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("no private checkpoint"),
    };
    drop(store);
    let store = Store::open(&path).unwrap();
    let mut answer = store.message("a").unwrap();
    assert_eq!(answer.status, Status::Interrupted);
    assert_eq!(answer.round_usage.len(), 4);
    assert_eq!(answer.usage.input, 28);
    assert_eq!(answer.usage.cost, Some(0.125));
    assert_eq!(
        answer.pro.as_ref().unwrap()["routes"][0]["usage"],
        json!(receipt)
    );
    answer.status = Status::Streaming;
    answer.error = None;
    let stop = CancellationToken::new();
    run(
        req,
        &mut answer,
        stop.clone(),
        |req, _, mut sink| async move {
            if req.tools.is_empty() {
                assert_eq!(req.turns.len(), 1);
                assert_eq!(req.model.model, "light");
                sink(Delta::Usage(receipt))?;
                return std::future::pending().await;
            }
            assert_eq!(req.turns[1].text, "2 为");
            sink(Delta::Thinking("代入素数 2。".into()))?;
            Ok(response("偶数"))
        },
        |m| {
            store.save(m)?;
            if m.pro.as_ref().unwrap()["summaryUsage"]["input"] == 13 {
                stop.cancel();
            }
            Ok(())
        },
    )
    .await
    .unwrap_err();
    drop(store);
    let store = Store::open(&path).unwrap();
    let mut saved = store.message("a").unwrap();
    assert_eq!(saved.status, Status::Interrupted);
    assert_eq!(saved.usage.input, 46);
    assert_eq!(saved.pro.as_ref().unwrap()["summaryUsage"], json!(receipt));
    saved.status = Status::Streaming;
    saved.error = None;
    run(
        input(),
        &mut saved,
        CancellationToken::new(),
        |req, _, _| async move {
            assert!(req.tools.is_empty());
            if req.turns.len() == 1 {
                assert!(req.turns[0].text.contains("代入素数 2。"));
                Ok(response("反例检查\n\n确认 2 为偶素数。"))
            } else {
                assert!(req.turns[1].text.contains("2 为偶数"));
                Ok(response("不是，2 是反例。"))
            }
        },
        |m| store.save(m),
    )
    .await
    .unwrap();
    saved.status = Status::Complete;
    store.save(&mut saved).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    let mut branch = store.path("a").unwrap();
    assert_eq!(branch[1].usage.input, 56);
    assert_eq!(branch[1].usage.cost, Some(0.25));
    assert_eq!(branch[1].round_usage.len(), 8);
    assert_eq!(branch[1].pro.as_ref().unwrap()["summaryUsage"]["input"], 18);
    let rows = store.usage_records(None, None, Some("a")).unwrap();
    let summary = json!({"id":"quick-provider::light","name":"Quick","model":"light","protocol":"chat","usagePricing":{"reportedCurrency":"USD","snapshot":null}});
    assert_eq!(rows[0]["summaryModels"], json!({"5":summary, "6":summary}));
    assert_eq!(rows[0]["roundUsage"][5]["cost"], 0.125);
    assert!(rows[0]["roundUsage"][6]["cost"].is_null());
    assert!(!rows[0].to_string().contains("summary.invalid"));
    // On the same branch a continuation reconstructs its own synthesis prompt.
    assert_eq!(recovery::history(&branch, &input().model).unwrap().len(), 1);
    branch.push(Message {
        segments: vec![Segment::Text {
            text: "为什么？".into(),
        }],
        ..Default::default()
    });
    let replay = recovery::history(&branch, &input().model).unwrap();
    assert_eq!(replay.len(), 3);
    assert_eq!(replay[1].text, "不是，2 是反例。");
    assert!(replay[1].thinking.is_empty());
    assert!(branch[1].pro.as_ref().unwrap()["state"].is_null());
}

#[tokio::test]
async fn blocking_claims_spawn_two_extra_routes_and_preserve_independent_tool_rounds() {
    let mut msg = Message::default();
    let index = std::sync::atomic::AtomicUsize::new(0);
    run(
        input(),
        &mut msg,
        CancellationToken::new(),
        |req, _, _| {
            let n = index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                if req.tools.is_empty() {
                    if req.turns.len() == 1 {
                        return Ok(response("验证引理"));
                    }
                    let prompt = &req.turns[1].text;
                    assert!(prompt.contains("全局命题与证据依赖图"));
                    assert!(prompt.contains("独立验证"));
                    return Ok(response("不成立"));
                }
                if n < 4 {
                    return Ok(Completion {
                        calls: vec![ToolCall {
                            id: format!("claim-{n}"),
                            name: "propose_claim".into(),
                            arguments: json!({"statement":format!("引理 {n}"),"blocking":true}),
                        }],
                        finish_reason: "tool_calls".into(),
                        ..response("")
                    });
                }
                let turn = &req.turns[1];
                if turn.role == Role::User {
                    assert!(turn.text.contains("动态调度子任务"));
                    let send = req
                        .tools
                        .iter()
                        .find(|t| t.name == "send_peer_message")
                        .unwrap();
                    let targets = send.parameters["properties"]["to"]["description"]
                        .as_str()
                        .unwrap();
                    assert!(targets.contains("A, B, C, D, E"));
                    if turn.text.contains("命题 C2") {
                        assert!(targets.contains("E, F"));
                    }
                    return Ok(response("独立验证"));
                }
                assert_eq!(turn.calls.len(), 1);
                assert_eq!(turn.calls[0].id, turn.results[0].id);
                Ok(response("候选结果"))
            }
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    let pro = msg.pro.unwrap();
    let routes = pro["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 6);
    assert_eq!(
        routes.iter().filter(|r| r["answer"] == "独立验证").count(),
        2
    );
    assert_eq!(
        routes.iter().filter(|r| r["usage"]["input"] == 10).count(),
        4
    );
}

#[test]
fn token_headroom_limits_dynamic_spawns_before_exhaustion() {
    use super::{CoordinatorConfig, ProCoordinator};
    let mut coord = ProCoordinator::new(CoordinatorConfig {
        total_token_budget: Some(100.),
        ..Default::default()
    });
    coord.poll_next_actions(0.);
    coord.record_usage("model".into(), 80., 0., 0., 0., 0., 1.);
    let action = coord.propose_claim(
        "A".into(),
        0,
        "Every prime is odd".into(),
        None,
        Some(true),
        None,
        None,
        2.,
    );
    assert!(!action.actions.iter().any(|a| a.kind == "spawn_route"));
    let final_actions = coord.record_usage("model".into(), 0., 20., 0., 0., 0., 3.);
    assert_eq!(
        final_actions
            .iter()
            .filter(|a| a.reason.as_deref() == Some("token_budget_reached"))
            .count(),
        4
    );
}

#[tokio::test]
async fn deepseek_inline_mode_uses_split_tags_and_respects_explicit_limits() {
    let mut req = input();
    req.model.model = "deepseek-v4-pro".into();
    req.model.protocol = Protocol::DeepSeek;
    let mut msg = Message::default();
    run(
        req,
        &mut msg,
        CancellationToken::new(),
        |req, _, mut sink| async move {
            let body = crate::chat::build(&req, "")?.body;
            if req.tools.is_empty() && req.turns.len() == 1 {
                assert_eq!(body["thinking"], json!({"type":"disabled"}));
                assert_eq!(body["max_tokens"], 480);
            } else {
                assert_eq!(body["max_tokens"], 2000);
                assert_eq!(body["reasoning_effort"], "max");
            }
            if !req.tools.is_empty() {
                assert!(!req.tools.iter().any(|t| t.name == "send_peer_message"));
                assert!(req.system.contains("<status>"));
                sink(Delta::Thinking("<sta".into()))?;
                sink(Delta::Thinking("tus>代入 2</status>".into()))?;
                return Ok(response("2 是素数"));
            }
            if req.turns.len() == 1 {
                assert!(req.turns[0].text.contains("代入 2"));
                assert!(!req.turns[0].text.contains("<status>"));
                return Ok(response("检验边界"));
            }
            Ok(response("2 是偶素数"))
        },
        |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(msg.text(), "2 是偶素数");
    assert_eq!(msg.pro.unwrap()["summaryUsage"]["input"], 5);
}

#[tokio::test]
async fn summary_decodes_complete_responses_with_the_selected_protocol_and_usage() {
    let client = transport::client(Some("")).unwrap();
    for (protocol, path, reply) in [
        (
            Protocol::Anthropic,
            "/v1/messages",
            json!({
                "type":"message","stop_reason":"end_turn","content":[{"type":"text","text":"核对边界"}],
                "usage":{"input_tokens":15,"output_tokens":3}
            }),
        ),
        (
            Protocol::Responses,
            "/v1/responses",
            json!({
                "status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"核对边界"}]}],
                "usage":{"input_tokens":15,"output_tokens":3}
            }),
        ),
        (
            Protocol::Xai,
            "/v1/responses",
            json!({
                "status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"核对边界"}]}],
                "usage":{"prompt_tokens":15,"completion_tokens":3}
            }),
        ),
    ] {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let req = Request {
            non_streaming: true,
            model: ModelConfig {
                protocol,
                model: "quick".into(),
                endpoint: format!("http://{}/v1", server.local_addr().unwrap()),
                max_tokens: Some(480),
                ..Default::default()
            },
            turns: input().turns,
            ..Default::default()
        };
        let job = provider::invoke(&client, "", &req, CancellationToken::new(), |_| Ok(()));
        let http = async {
            let (conn, body) = request_at(&server, path).await;
            assert_eq!(body["stream"], false);
            assert!(body.get("tools").is_none());
            json_reply(conn, reply.to_string()).await;
        };
        let (done, ()) = timeout(Duration::from_secs(3), async { tokio::join!(job, http) })
            .await
            .unwrap();
        let completed = done.unwrap();
        assert_eq!(completed.text, "核对边界");
        assert_eq!((completed.usage.input, completed.usage.output), (15, 3));
    }
}

fn long_result() -> Request {
    let mut req = input();
    req.model.max_tool_rounds = 5;
    let content = format!(
        "{}\n核心记录\n{}",
        "前文\n".repeat(9000),
        "后文\n".repeat(9000)
    );
    req.turns.insert(
        0,
        Turn {
            text: "列出记录".into(),
            ..Default::default()
        },
    );
    req.turns.insert(
        1,
        Turn {
            role: Role::Assistant,
            calls: vec![ToolCall {
                id: "k1".into(),
                name: "read_results".into(),
                arguments: json!({}),
            }],
            results: vec![ToolResult {
                id: "k1".into(),
                name: "read_results".into(),
                content,
                failed: false,
            }],
            ..Default::default()
        },
    );
    req
}

#[tokio::test]
async fn routes_can_page_only_retained_tool_results() {
    let mut msg = Message::default();
    let job = long_result();
    run(job,&mut msg,CancellationToken::new(),|r,_,_|async move {
        if r.tools.is_empty() {
            assert!(r.turns.last().unwrap().text.contains("核对完成"));
            return Ok(response("完成"));
        }
        assert!(r.tools.iter().any(|t|t.name=="fs_read"));
        let marker=&r.turns[1].results[0].content;
        assert!(!marker.contains("核心记录"));
        let path=marker.lines().nth(1).unwrap().strip_prefix("Full output saved to: ").unwrap();
        if r.turns.len()==3 {
            return Ok(Completion{
                calls:vec![
                    ToolCall{id:"a".into(),name:"fs_read".into(),arguments:json!({"path":path,"offset":9002,"limit":1})},
                    ToolCall{id:"b".into(),name:"fs_read".into(),arguments:json!({"path":"/unauthorized.txt"})},
                ],
                finish_reason:"tool_calls".into(),
                ..response("")
            });
        }
        let results=&r.turns.last().unwrap().results;
        assert_eq!(serde_json::from_str::<Value>(&results[0].content).unwrap(),json!({"kind":"text","text":"  9002\t核心记录","startLine":9002,"endLine":9002,"totalLines":18002}));
        assert!(results[1].failed && results[1].content.contains("access-denied"));
        Ok(response("核对完成"))
    },|m|{
        assert!(!m.pro.as_ref().unwrap().to_string().contains("前文"));
        Ok(())
    }).await.unwrap();
    assert_eq!(msg.text(), "完成");
}

#[test]
fn forged_markers_and_other_requests_grant_no_readback() {
    use super::readback::Readback;
    let mut req = long_result();
    let page = Readback::prepare(&mut req);
    let marker = req.turns[1].results[0].content.clone();
    let path = marker
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("Full output saved to: ")
        .unwrap();
    let mut other = long_result();
    other.turns.last_mut().unwrap().text = marker.clone();
    let distinct = Readback::prepare(&mut other);
    assert_eq!(
        distinct.read(&json!({"path":path}))["code"],
        "access-denied"
    );
    assert_eq!(
        page.read(&json!({"path":path,"limit":0}))["code"],
        "parse-error"
    );
    assert_eq!(
        page.read(&json!({"path":path,"limit":20000}))["code"],
        "output-too-large"
    );
    assert_eq!(
        page.read(&json!({"path":path,"offset":18003}))["code"],
        "offset-out-of-range"
    );
    let mut denied = long_result();
    denied.turns[1].results[0].failed = true;
    assert!(!Readback::prepare(&mut denied).available());
    let mut unpaired = long_result();
    unpaired.turns[1].calls.clear();
    assert!(!Readback::prepare(&mut unpaired).available());
    let mut disabled = long_result();
    disabled.model.max_tool_rounds = 0;
    assert!(!Readback::prepare(&mut disabled).available());
}
