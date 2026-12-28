use super::*;
use crate::{
    engine::Engine,
    model::{Attachment, Protocol, Request},
    store::Store,
};
use serde_json::json;
use std::sync::Arc;

fn assistant() -> Message {
    Message {
        id: "a".into(),
        role: Role::Assistant,
        model: Some(ModelConfig::default()),
        status: Status::Interrupted,
        remaining_rounds: 1,
        ..Default::default()
    }
}

fn call(id: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "python".into(),
        arguments: json!({"code":"print(7)", "timeout":120}),
    }
}

fn result(id: &str) -> ToolResult {
    ToolResult {
        id: id.into(),
        name: "python".into(),
        content: "7".into(),
        failed: false,
    }
}

fn tool(id: &str, status: ToolStatus) -> Segment {
    Segment::Tool {
        call: call(id),
        status,
        approved: Some(true),
        result: Some("7".into()),
        image: None,
        progress: None,
    }
}

fn astra() -> ModelConfig {
    ModelConfig {
        model: "gpt-6.3-astra".into(),
        protocol: Protocol::Responses,
        effort: Some("pro".into()),
        context_window: Some(100),
        retries: 3,
        ..Default::default()
    }
}

#[test]
fn after_reopen_the_original_branch_uses_the_saved_result_and_keeps_the_remaining_budget() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("resume.sqlite");
    let store = Store::open(&file).unwrap();
    let topic = store.create_assistant_with_topic("数学家", "").unwrap();
    let q = Message {
        id: "q".into(),
        topic_id: topic.id.clone(),
        segments: vec![Segment::Text {
            text: "求最小值".into(),
        }],
        ..Default::default()
    };
    let mut a = Message {
        topic_id: topic.id,
        parent_id: Some(q.id.clone()),
        status: Status::Streaming,
        ..assistant()
    };
    store.begin(Some(&q), std::slice::from_ref(&a)).unwrap();
    let completion = Completion {
        calls: vec![call("one"), call("two")],
        ..Default::default()
    };
    commit_round(&mut a, &completion).unwrap();
    assert!(history(&[a.clone()], a.model.as_ref().unwrap()).is_err());
    a.rounds[0].results = vec![result("one"), result("two")];
    a.segments = vec![
        tool("one", ToolStatus::Success),
        tool("two", ToolStatus::Success),
    ];
    append_text(&mut a, "最小值 $");
    store.save(&mut a).unwrap();
    drop(store);
    let store = Arc::new(Store::open(&file).unwrap());
    let path = store.path("a").unwrap();
    let mut saved = path[1].clone();
    assert_eq!(saved.status, Status::Interrupted);
    assert_eq!(saved.remaining_rounds, 0);
    assert!(commit_round(&mut saved, &completion).is_err());
    let turns = history(&path, saved.model.as_ref().unwrap()).unwrap();
    assert_eq!(turns[1].results, [result("one"), result("two")]);
    assert_eq!(turns[2].text, "最小值 $");
    assert_eq!(turns[3].role, Role::User);
    assert_eq!(reusable(&saved, &call("one")).unwrap(), Some(result("one")));
    let regenerated = Message {
        id: "a2".into(),
        topic_id: q.topic_id.clone(),
        parent_id: Some(q.id.clone()),
        ..assistant()
    };
    store
        .begin(None, std::slice::from_ref(&regenerated))
        .unwrap();
    assert!(
        reusable(&store.message("a2").unwrap(), &call("one"))
            .unwrap()
            .is_none()
    );
    assert_eq!(store.path("a").unwrap(), path);
    assert!(check_tool_resume(&saved).is_ok());
    let mut changed = call("one");
    changed.arguments["code"] = json!("print(8)");
    saved.rounds.push(Turn {
        role: Role::Assistant,
        calls: vec![changed],
        ..Default::default()
    });
    saved.status = Status::Error;
    saved.finish_reason = Some("tool_calls".into());
    saved.error = Some(check_tool_resume(&saved).unwrap_err());
    store.save(&mut saved).unwrap();
    let view = store.search_preview(&q.topic_id, &saved.id, true).unwrap();
    assert_eq!(view[0]["toolResumeBlocked"], true);
    assert_eq!(view[0]["finishReason"], "tool_calls");
    assert!(view[0].get("rounds").is_none());
    let engine = Engine::new(store.clone(), dir.clone(), Default::default(), |_| {
        panic!("a blocked replay must not emit another attempt")
    });
    assert_eq!(engine.resume(&saved.id).err(), saved.error);
    assert_eq!(store.message(&saved.id).unwrap(), saved);
    drop(engine);
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn expired_astra_uses_the_original_output_and_no_generic_prompt_or_retry() {
    let model = astra();
    let mut a = Message {
        model: Some(model.clone()),
        ..assistant()
    };
    let raw = json!({"expired":true,"output":[{"type":"reasoning_deadline","deadline":"2000-01-01T00:00:00Z"}]});
    commit_round(
        &mut a,
        &Completion {
            raw: raw.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    let q = Message {
        segments: vec![Segment::Text {
            text: "证明".repeat(400),
        }],
        ..Default::default()
    };
    let turns = history(&[q, a], &model).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].raw, raw);
    assert!(retry_delay(&model, 0, false).is_none());
    let mut request = Request {
        model,
        turns,
        continuation: true,
        ..Default::default()
    };
    assert_eq!(compact(&mut request).unwrap(), 0);
    let wire = crate::responses::build(&request, "").unwrap();
    assert_eq!(wire.body["input"][1], raw["output"][0]);
    assert_eq!(wire.body["input"][2]["type"], "configuration_update");
}

#[test]
fn continuation_joins_markdown_across_reasoning_without_duplicating_prefix() {
    for (prefix, suffix) in [("求 $x^", "2=4$。"), ("```py\nprint(", "7)\n```")] {
        let mut a = assistant();
        append_text(&mut a, prefix);
        a.segments.push(Segment::Thinking { text: "…".into() });
        append_text(&mut a, suffix);
        let body = format!("{prefix}{suffix}");
        assert!(
            matches!(&a.segments[..],[Segment::Thinking{..},Segment::Text{text}] if text==&body)
        );
        commit_round(
            &mut a,
            &Completion {
                text: suffix.into(),
                raw: json!({"content":suffix}),
                ..Default::default()
            },
        )
        .unwrap();
        a.status = Status::Complete;
        let turns = history(&[a], &ModelConfig::default()).unwrap();
        assert_eq!(
            turns.iter().map(|t| t.text.as_str()).collect::<String>(),
            body
        );
        assert!(turns.iter().all(|t| t.role == Role::Assistant));
    }
}

#[test]
fn retries_are_bounded_and_manual_stop_is_final() {
    let mut model = ModelConfig::default();
    assert!(retry_delay(&model, 0, false).is_none());
    model.retries = 3;
    for (attempt, seconds) in [(0, 1), (1, 2), (2, 4)] {
        assert_eq!(
            retry_delay(&model, attempt, false),
            Some(Duration::from_secs(seconds))
        );
        assert!(retry_delay(&model, attempt, true).is_none());
    }
    assert!(retry_delay(&model, 3, false).is_none());
}

#[test]
fn tool_identity_requires_exact_name_and_parameters_and_a_committed_success() {
    let mut a = assistant();
    a.segments = vec![tool("c", ToolStatus::Success)];
    let mut next = call("c");
    next.arguments = json!({"timeout":120,"code":"print(7)"});
    assert_eq!(reusable(&a, &next).unwrap(), Some(result("c")));
    next.name.push('2');
    assert!(reusable(&a, &next).is_err());
    next = call("c");
    next.arguments["code"] = json!("print(8)");
    assert!(reusable(&a, &next).is_err());
    assert!(reusable(&a, &call("other")).unwrap().is_none());
    for status in [
        ToolStatus::Uncertain,
        ToolStatus::Running,
        ToolStatus::Rejected,
        ToolStatus::Cancelled,
        ToolStatus::Failed,
    ] {
        a.segments = vec![tool("c", status)];
        assert!(reusable(&a, &call("c")).is_err());
    }
}

#[test]
fn resume_checks_only_the_next_unpaired_call_and_all_uncertain_outcomes() {
    let mut a = assistant();
    a.segments = vec![tool("c", ToolStatus::Success)];
    a.rounds.push(Turn {
        calls: vec![call("c")],
        ..Default::default()
    });
    assert!(check_tool_resume(&a).is_ok());
    a.rounds[0].calls[0].name.push('2');
    assert!(check_tool_resume(&a).is_err());
    a.rounds[0].calls[0] = call("c");
    a.segments = vec![tool("c", ToolStatus::Rejected)];
    assert!(check_tool_resume(&a).is_err());
    a.rounds[0].results.push(result("c"));
    assert!(check_tool_resume(&a).is_ok());
    a.segments = vec![tool("c", ToolStatus::Uncertain)];
    assert!(check_tool_resume(&a).is_err());
}

#[test]
fn same_router_host_different_protocol_never_replays_signed_items() {
    let conversation = Message::default();
    let mut original = ModelConfig {
        protocol: Protocol::OpenRouter,
        model: "openai/gpt-6.3-astra".into(),
        endpoint: "https://example.invalid/api/v1".into(),
        ..Default::default()
    };
    let mut answer = assistant();
    append_text(&mut answer, "公开正文");
    commit_round(
        &mut answer,
        &Completion {
            text: "公开正文".into(),
            thinking: "私有思考".into(),
            raw: json!([{"type":"reasoning","encrypted_content":"private"}]),
            ..Default::default()
        },
    )
    .unwrap();
    answer.status = Status::Complete;
    for saved in [None, Some("openai-responses"), Some("anthropic-messages")] {
        original.options = saved.map(|route| json!({"openRouterProtocol":route}));
        answer.model = Some(original.clone());
        for protocol in [
            "openai-chat-completions",
            "openai-responses",
            "anthropic-messages",
        ] {
            let mut other = original.clone();
            other.options = Some(json!({"openRouterProtocol":protocol,"serviceTier":"flex"}));
            let same = protocol == saved.unwrap_or("openai-chat-completions");
            assert_eq!(history(std::slice::from_ref(&answer), &other).is_ok(), same);
            let continued = history(&[answer.clone(), conversation.clone()], &other).unwrap();
            assert_eq!(continued[0].text, "公开正文");
            assert_eq!(continued[0].raw.is_null(), !same);
            assert_eq!(continued[0].thinking.is_empty(), !same);
        }
    }
}

#[test]
fn history_excludes_private_pro_paths_and_cross_route_signatures() {
    let mut a = assistant();
    append_text(&mut a, "答案");
    let model = ModelConfig {
        provider: Some(json!({"only":["other"]})),
        ..Default::default()
    };
    commit_round(
        &mut a,
        &Completion {
            text: "答案".into(),
            thinking: "private".into(),
            raw: json!({"signature":"private"}),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(history(&[a.clone()], &model).is_err());
    let turns = history(&[a.clone(), Message::default()], &model).unwrap();
    assert_eq!(turns[0].text, "答案");
    assert!(turns[0].thinking.is_empty() && turns[0].raw.is_null());
    a.pro = Some(json!({"routes":[{"candidate":"private"}]}));
    let turns = history(&[a, Message::default()], &ModelConfig::default()).unwrap();
    assert_eq!(
        turns[0],
        Turn {
            role: Role::Assistant,
            text: "答案".into(),
            ..Default::default()
        }
    );
}

#[test]
fn compaction_preserves_the_current_question_and_a_whole_signed_tool_round() {
    let q = Turn {
        text: "请给出最优排列".into(),
        ..Default::default()
    };
    let recent = Turn {
        role: Role::Assistant,
        calls: vec![call("a"), call("b")],
        results: vec![result("a"), result("b")],
        raw: json!({"signature":"keep"}),
        ..Default::default()
    };
    let mut old = recent.clone();
    old.results[0].content = "很多历史数据".repeat(2000);
    old.thinking = "private".into();
    for turns in [
        vec![
            Turn {
                text: "旧问题".into(),
                ..Default::default()
            },
            old.clone(),
            q.clone(),
            recent.clone(),
        ],
        vec![q.clone(), old, recent.clone()],
    ] {
        let mut request = Request {
            model: ModelConfig {
                context_window: Some(4096),
                ..Default::default()
            },
            turns,
            system: "保留公式".into(),
            ..Default::default()
        };
        assert!(compact(&mut request).unwrap() > 0);
        assert_eq!(request.system, "保留公式");
        assert_eq!(&request.turns[1..], &[q.clone(), recent.clone()]);
        assert!(!request.turns[0].text.contains("private"));
        assert!(request.turns[0].text.contains("很多历史数据"));
        assert_eq!(compact(&mut request).unwrap(), 0);
    }
}

#[test]
fn image_bytes_do_not_trigger_compaction_and_special_tokens_are_literal() {
    assert_eq!(count_tokens(""), 0);
    assert_eq!(count_tokens("Hello, world!"), 4);
    assert!(count_tokens("<|endoftext|>") > 1);
    let mut request = Request {
        model: ModelConfig {
            context_window: Some(4096),
            ..Default::default()
        },
        turns: vec![
            Turn {
                attachments: vec![Attachment {
                    mime: "image/png".into(),
                    data: "a".repeat(100000),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Turn {
                text: "看图".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert_eq!(compact(&mut request).unwrap(), 0);
}

#[test]
fn reasoning_only_after_a_tool_does_not_create_an_empty_reply_or_continuation_prompt() {
    let mut a = assistant();
    let raw = json!({"reasoning_details":[{"type":"reasoning.encrypted","data":"retained"}]});
    commit_round(
        &mut a,
        &Completion {
            raw: raw.clone(),
            calls: vec![call("c")],
            ..Default::default()
        },
    )
    .unwrap();
    a.rounds[0].results.push(result("c"));
    a.segments.push(tool("c", ToolStatus::Success));
    a.segments.push(Segment::Thinking {
        text: "仅思考".into(),
    });
    commit_round(
        &mut a,
        &Completion {
            thinking: "仅思考".into(),
            raw: json!({"reasoning":"不可替代正文"}),
            ..Default::default()
        },
    )
    .unwrap();
    let turns = history(&[a], &ModelConfig::default()).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].raw, raw);
    assert_eq!(turns[0].results, [result("c")]);
}

#[test]
fn oversized_recent_tool_result_is_preserved_on_budget_failure() {
    let mut request = Request {
        model: ModelConfig {
            context_window: Some(512),
            ..Default::default()
        },
        turns: vec![
            Turn {
                text: "旧问题".into(),
                ..Default::default()
            },
            Turn {
                text: "当前问题".into(),
                ..Default::default()
            },
            Turn {
                role: Role::Assistant,
                calls: vec![call("c")],
                results: vec![ToolResult {
                    content: "很多结果".repeat(1024),
                    ..result("c")
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let original = request.turns.clone();
    assert!(compact(&mut request).is_err());
    assert_eq!(request.turns, original);
}

#[test]
fn compressed_openrouter_continuation_pairs_each_tool_and_keeps_the_partial_formula() {
    let model = ModelConfig {
        protocol: Protocol::OpenRouter,
        model: "deepseek/deepseek-v4.1-flash-1214".into(),
        max_tokens: Some(512),
        context_window: Some(4096),
        ..Default::default()
    };
    let mut a = Message {
        model: Some(model.clone()),
        ..assistant()
    };
    let raw = json!({"reasoning_details":[{"type":"reasoning.encrypted","data":"retained"}]});
    commit_round(
        &mut a,
        &Completion {
            calls: vec![call("one"), call("two")],
            raw: raw.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    a.rounds[0].results = vec![result("two"), result("one")];
    a.segments = vec![
        tool("one", ToolStatus::Success),
        tool("two", ToolStatus::Success),
    ];
    append_text(&mut a, "所以 $n=");
    let user = |text: String| Message {
        segments: vec![Segment::Text { text }],
        ..Default::default()
    };
    let turns = history(
        &[user("旧问题".repeat(3000)), user("当前问题".into()), a],
        &model,
    )
    .unwrap();
    let mut request = Request {
        model,
        turns,
        continuation: true,
        ..Default::default()
    };
    assert_eq!(compact(&mut request).unwrap(), 1);
    let body = crate::chat::build(&request, "").unwrap().body;
    assert_eq!(body["max_tokens"], 512);
    let messages = &body["messages"];
    assert_eq!(messages[1]["content"], "当前问题");
    assert_eq!(messages[2]["reasoning_details"], raw["reasoning_details"]);
    assert_eq!(messages[3]["tool_call_id"], "one");
    assert_eq!(messages[4]["tool_call_id"], "two");
    assert_eq!(messages[5]["content"], "所以 $n=");
    assert_eq!(messages[6]["role"], "user");
}

fn request_with_history(text: String) -> Request {
    Request {
        model: ModelConfig {
            context_window: Some(8192),
            ..Default::default()
        },
        turns: vec![
            Turn {
                text,
                ..Default::default()
            },
            Turn {
                text: "What is the build command?".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
fn multibyte_text_crosses_the_byte_bound_before_the_compaction_threshold() {
    let mut request = request_with_history("中".into());
    request.turns[1].text = "a".into();
    request.model.context_window = Some(10);
    // Two three-token envelopes and two single tokens exactly fill the 80% threshold.
    let original = request.turns.clone();
    assert_eq!(compact(&mut request).unwrap(), 0);
    assert_eq!(request.turns, original);
    request.system = "!".into();
    assert_eq!(compact(&mut request).unwrap(), 1);
    assert_eq!(request.turns.last(), original.last());
}

#[test]
#[ignore = "manual timing with the 2.3.5 inLoopCompaction fixture"]
fn measure_compaction() {
    let document = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"),
    )
    .unwrap();
    for copies in [1, 9, 90] {
        let original = request_with_history(document.repeat(copies));
        eprint!("{} bytes, ", document.len() * copies);
        time_compaction(&original, usize::from(copies > 1));
    }
}

fn time_compaction(original: &Request, expected: usize) {
    let mut times = Vec::new();
    for _ in 0..6 {
        let mut req = original.clone();
        let start = std::time::Instant::now();
        let count = compact(&mut req).unwrap();
        times.push(start.elapsed());
        assert_eq!(count, expected);
        assert_eq!(req.turns.last(), original.turns.last());
        if count == 0 {
            assert_eq!(req.turns, original.turns);
        }
    }
    times[1..].sort();
    eprintln!("first {:?}, median of five {:?}", times[0], times[3]);
}

#[test]
#[ignore = "manual timing, start in a fresh release process"]
fn measure_proof_history() {
    let settings = crate::settings::Settings::default();
    let mut req = Request {
        model: settings
            .models
            .into_iter()
            .find(|m| m.id == "router-flash")
            .unwrap(),
        system: "你是数学家。请用中文给出证明。".into(),
        ..Default::default()
    };
    for n in 1..=512 {
        req.turns.push(Turn {
            text: format!(r"请证明 $\sum_{{k=1}}^n k = n(n+1)/2$，代入 $n={n}$ 核对。"),
            ..Default::default()
        });
        req.turns.push(Turn {
            role: Role::Assistant,
            text: format!(
                r"记左式为 $S_n$。将求和项反序相加，得到
$$2S_n = \sum_{{k=1}}^n (k+(n+1-k))=n(n+1).$$
因此 $S_n=n(n+1)/2$。当 $n={n}$ 时，$S_n={}$。",
                n * (n + 1) / 2
            ),
            calls: vec![ToolCall {
                arguments: json!({"code":format!("print(sum(range(1, {})))", n + 1)}),
                ..call(&n.to_string())
            }],
            results: vec![ToolResult {
                content: (n * (n + 1) / 2).to_string(),
                ..result(&n.to_string())
            }],
            raw: json!({"reasoning_details":[{"type":"reasoning.text","text":"配对求和。"}]}),
            ..Default::default()
        });
        if matches!(n, 1 | 32 | 512) {
            eprint!("{} rounds, ", n);
            time_compaction(&req, 0);
        }
    }
}

#[test]
fn inactive_schemas_do_not_consume_input_room() {
    let mut req = request_with_history("旧问题".into());
    req.tools.push(crate::model::Tool {
        description: "只在工具启用后传入请求".repeat(2000),
        ..Default::default()
    });
    let original = req.turns.clone();
    assert_eq!(compact(&mut req).unwrap(), 0);
    req.model.tools = true;
    assert!(compact(&mut req).is_err());
    assert_eq!(req.turns, original);
}

#[test]
fn inline_thoughts_do_not_displace_the_actual_question_or_native_reasoning() {
    for protocol in [Protocol::Chat, Protocol::OpenRouter, Protocol::DeepSeek] {
        let mut req = request_with_history("旧问题".into());
        req.model.protocol = protocol;
        let field = if protocol == Protocol::OpenRouter {
            "reasoning"
        } else {
            "reasoning_content"
        };
        req.turns.insert(
            1,
            Turn {
                role: Role::Assistant,
                text: "证明成立".into(),
                thinking: "本地显示".repeat(5000),
                raw: json!({field:"原生"}),
                ..Default::default()
            },
        );
        assert_eq!(compact(&mut req).unwrap(), 0);
        let wire = crate::chat::build(&req, "").unwrap();
        assert_eq!(wire.body["messages"][1][field], "原生");
        req.turns[1].raw[field] = json!("原生".repeat(12000));
        assert_eq!(compact(&mut req).unwrap(), 2);
        assert!(!req.turns[0].text.contains("本地显示"));
        assert!(!req.turns[0].text.contains("原生"));
    }
}

#[test]
fn interrupted_answer_replays_one_markdown_body_at_every_character_boundary() {
    let proof = "证明\n$$\\sum_{i=1}^n i=\\frac{n(n+1)}{2}$$\n所以 $n=7$。\n```py\nprint(7)\n```";
    for protocol in [
        Protocol::Chat,
        Protocol::DeepSeek,
        Protocol::OpenRouter,
        Protocol::Anthropic,
        Protocol::Responses,
        Protocol::Xai,
    ] {
        let model = ModelConfig {
            protocol,
            ..Default::default()
        };
        for (split, _) in proof.char_indices().skip(1) {
            let mut answer = Message {
                model: Some(model.clone()),
                ..assistant()
            };
            let (left, right) = proof.split_at(split);
            append_text(&mut answer, left);
            commit_round(
                &mut answer,
                &Completion {
                    text: left.into(),
                    raw: json!({"content":left}),
                    truncated: true,
                    ..Default::default()
                },
            )
            .unwrap();
            answer.segments.push(Segment::Thinking {
                text: "private".into(),
            });
            append_text(&mut answer, right);
            let turns = history(&[answer], &model).unwrap();
            assert_eq!(turns.len(), 2, "{protocol:?} at {split}");
            assert_eq!(turns[0].text, proof);
            assert_eq!(turns[1].text, CONTINUE);
            let req = Request {
                model: model.clone(),
                turns,
                continuation: true,
                ..Default::default()
            };
            let build = match protocol {
                Protocol::Anthropic => crate::anthropic::build,
                Protocol::Responses => crate::responses::build,
                Protocol::Xai => crate::xai::build,
                _ => crate::chat::build,
            };
            let wire = build(&req, "").unwrap().body;
            let body = match protocol {
                Protocol::Anthropic => &wire["messages"][0]["content"][0]["text"],
                Protocol::Responses | Protocol::Xai => &wire["input"][0]["content"],
                _ => &wire["messages"][0]["content"],
            };
            assert_eq!(body, proof, "{protocol:?} at {split}");
        }
    }
}

#[test]
fn ambiguous_parallel_results_are_never_replayed() {
    let mut answer = assistant();
    answer.rounds.push(Turn {
        role: Role::Assistant,
        calls: vec![call("a"), call("a")],
        results: vec![result("a"), result("b")],
        ..Default::default()
    });
    let model = ModelConfig::default();
    assert!(history(std::slice::from_ref(&answer), &model).is_err());
    let later = history(&[answer, Message::default()], &model).unwrap();
    assert!(
        later
            .iter()
            .all(|t| t.calls.is_empty() && t.results.is_empty())
    );
}

#[test]
fn changed_prefix_invalidates_anthropic_thinking_only_and_keeps_paired_tools() {
    let mut req = request_with_history("很长的旧问题".repeat(3000));
    req.model.protocol = Protocol::Anthropic;
    let tool = call("k");
    let raw = json!([
        {"type":"thinking","thinking":"private","signature":"signed"},
        {"type":"redacted_thinking","data":"opaque"},
        {"type":"text","text":"计算 $n$"},
        {"type":"tool_use","id":tool.id,"name":tool.name,"input":tool.arguments}
    ]);
    req.turns.push(Turn {
        role: Role::Assistant,
        text: "计算 $n$".into(),
        thinking: "private".into(),
        raw: raw.clone(),
        calls: vec![tool],
        results: vec![result("k")],
        ..Default::default()
    });
    let mut short = req.clone();
    short.turns.remove(0);
    assert_eq!(compact(&mut short).unwrap(), 0);
    let wire = crate::anthropic::build(&short, "").unwrap();
    assert_eq!(wire.body["messages"][1]["content"], raw);

    assert_eq!(compact(&mut req).unwrap(), 1);
    let wire = crate::anthropic::build(&req, "").unwrap();
    let messages = &wire.body["messages"];
    assert_eq!(messages[2]["content"], json!([raw[2], raw[3]]));
    assert_eq!(messages[3]["content"][0]["tool_use_id"], "k");
    assert_eq!(messages[3]["content"][0]["content"], "7");
    assert!(req.turns[2].thinking.is_empty());
}

#[test]
fn folded_proof_preserves_complete_display_formula_and_omits_oversized_blocks() {
    let identity = "\\[\n\\sum_{i=1}^n i=\\frac{n(n+1)}{2}\n\\]";
    let long_equation = format!("$$ {} $$", "x+".repeat(1024));
    let mut req = request_with_history(format!(
        "先证明。\n{long_equation}\n{}\n{identity}\n{}\n所以成立。",
        "证明过程。".repeat(2000),
        "推导过程。".repeat(2000)
    ));
    assert_eq!(compact(&mut req).unwrap(), 1);
    let note = &req.turns[0].text;
    assert!(note.contains(identity));
    assert!(!note.contains("x+"));
    assert!(note.contains("先证明。") && note.contains("所以成立。"));
    assert_eq!(compact(&mut req).unwrap(), 0);
}

#[test]
fn pro_compaction_pins_question_and_files_before_private_user_prompts() {
    let mut req = request_with_history("旧问题".into());
    req.turns[1].attachments.push(Attachment {
        layout: None,
        name: "题目.tex".into(),
        mime: "text/plain".into(),
        data: "$x^2=4$".into(),
    });
    let question = req.turns[1].clone();
    let mut step = Turn {
        role: Role::Assistant,
        calls: vec![call("k")],
        results: vec![result("k")],
        ..Default::default()
    };
    let last = step.clone();
    step.results[0].content = "过程".repeat(12000);
    req.turns.extend([
        step,
        last.clone(),
        Turn {
            text: "根据已有证明汇总".into(),
            ..Default::default()
        },
        Turn {
            role: Role::Assistant,
            text: "因此 $x=".into(),
            ..Default::default()
        },
        Turn {
            text: "请续写".into(),
            ..Default::default()
        },
    ]);
    let mut expected = vec![question, last];
    expected.extend_from_slice(&req.turns[4..]);
    let mut too_short = req.clone();
    too_short.model.context_window = Some(16);
    assert!(compact_pro(&mut too_short, 1).is_err());
    assert_eq!(too_short.turns, req.turns);
    assert_eq!(compact_pro(&mut req, 1).unwrap(), 2);
    assert_eq!(&req.turns[1..], &expected);
}

#[test]
fn compacted_native_responses_keep_original_items_and_tool_outputs() {
    for protocol in [Protocol::Responses, Protocol::Xai] {
        let mut req = request_with_history("过程".repeat(12000));
        req.model.protocol = protocol;
        let tool = call("k");
        let raw = json!([
            {"type":"reasoning","encrypted_content":"opaque","summary":[]},
            {"type":"function_call","call_id":tool.id,"name":tool.name,"arguments":tool.arguments.to_string()}
        ]);
        req.turns.push(Turn {
            role: Role::Assistant,
            raw: raw.clone(),
            calls: vec![tool],
            results: vec![result("k")],
            ..Default::default()
        });
        assert_eq!(compact(&mut req).unwrap(), 1);
        let build = if protocol == Protocol::Xai {
            crate::xai::build
        } else {
            crate::responses::build
        };
        let wire = build(&req, "").unwrap();
        let input = &wire.body["input"];
        assert_eq!(input[2], raw[0]);
        assert_eq!(input[3], raw[1]);
        assert_eq!(
            input[4],
            json!({"type":"function_call_output","call_id":"k","output":"7"})
        );
    }
}
