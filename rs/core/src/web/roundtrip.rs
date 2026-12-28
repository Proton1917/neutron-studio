use super::{Control, Engine};
use crate::{model::*, store::Store, web};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn incoming(server: &TcpListener, path: &str) -> (TcpStream, Value) {
    let mut reader = BufReader::new(
        timeout(Duration::from_secs(5), server.accept())
            .await
            .unwrap()
            .unwrap()
            .0,
    );
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    assert!(headers.starts_with(path), "{headers}");
    let headers = headers.to_ascii_lowercase();
    assert!(
        !headers.contains("authorization:")
            && !headers.contains("x-api-key:")
            && !headers.contains("cookie:")
    );
    let len: usize = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .unwrap_or("0")
        .parse()
        .unwrap();
    let mut data = vec![0; len];
    reader.read_exact(&mut data).await.unwrap();
    (
        reader.into_inner(),
        if len > 0 {
            serde_json::from_slice(&data).unwrap()
        } else {
            Value::Null
        },
    )
}

async fn reply(mut socket: TcpStream, body: Value, sse: bool) {
    let (content, mime) = if sse {
        (
            format!("data: {body}\n\ndata: [DONE]\n\n"),
            "text/event-stream",
        )
    } else {
        (body.to_string(), "application/json")
    };
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",content.len()).as_bytes()).await.unwrap();
}

#[tokio::test]
async fn openrouter_client_tools_with_no_mcp_permissions() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let db = Arc::new(Store::open(Path::new(":memory:")).unwrap());
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("web-{}", uuid::Uuid::new_v4()));
    let put = |scope: &str, v: Value| {
        db.patch_records(scope, v.as_object().unwrap(), &[])
            .unwrap()
    };
    put(
        "library",
        json!({"assistant:default":{"settings":{"enableWebSearch":true}}}),
    );
    put(
        "preferences",
        json!({"chat.web_search.default_search_keywords_provider":"searxng","chat.web_search.default_fetch_urls_provider":"firecrawl",
        "chat.web_search.provider_overrides":{"searxng":{"capabilities":{"searchKeywords":{"apiHost":base}}},"firecrawl":{"capabilities":{"fetchUrls":{"apiHost":base}}}},
        "chat.web_search.exclude_domains":["*://*.blocked.example/*"],"chat.web_search.compression.cutoff_limit":16}),
    );
    put(
        "web",
        json!({"routes":{"searchKeywords":{"id":"searxng","host":base,"token":"search-grant"},"fetchUrls":{"id":"firecrawl","host":base,"token":"fetch-grant"}}}),
    );
    let engine = Engine::new(db.clone(), dir.clone(), Default::default(), |m| {
        assert_ne!(m.status, Status::Approval)
    });
    let model = ModelConfig {
        id: "router".into(),
        model: "deepseek/deepseek-v4.1-flash-1214".into(),
        protocol: Protocol::OpenRouter,
        tools: true,
        max_tool_rounds: 3,
        endpoint: format!("{base}/v1"),
        options: Some(json!({"clientWeb":{"search":"search-grant","fetch":"fetch-grant"}})),
        ..Default::default()
    };
    let question = Message {
        id: "q".into(),
        topic_id: "default".into(),
        segments: vec![Segment::Text {
            text: "勾股定理".into(),
        }],
        ..Default::default()
    };
    let mut answer = Message {
        id: "a".into(),
        topic_id: "default".into(),
        role: Role::Assistant,
        parent_id: Some("q".into()),
        model: Some(model.clone()),
        tool_names: Some(vec![]),
        status: Status::Streaming,
        ..Default::default()
    };
    db.begin(Some(&question), &[answer.clone()]).unwrap();
    let url = "https://93.184.216.34/theorem";
    let provider = async {
        for (index, (tool, args)) in [
            ("web_search", json!({"query":"Pythagoras"})),
            ("web_fetch", json!({"urls":[url]})),
        ]
        .into_iter()
        .enumerate()
        {
            let (socket, req) = incoming(&server, "POST /v1/chat/completions ").await;
            assert_eq!(req["tools"].as_array().unwrap().len(), 2);
            assert_eq!(req["tools"][index]["function"]["name"], tool);
            if index == 1 {
                let prior = req["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(prior["tool_call_id"], "t0");
                let rows: Value = serde_json::from_str(prior["content"].as_str().unwrap()).unwrap();
                assert_eq!(rows.as_array().unwrap().len(), 1);
                assert_eq!(rows[0]["url"], url);
                assert!(rows[0]["id"].as_str().unwrap().ends_with("-1"));
            }
            let call = json!({"index":0,"id":format!("t{index}"),"type":"function","function":{"name":tool,"arguments":args.to_string()}});
            reply(socket,json!({"choices":[{"index":0,"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]}),true).await;
            if index == 0 {
                let (socket, _) = incoming(
                    &server,
                    "GET /search?q=Pythagoras&language=auto&format=json ",
                )
                .await;
                reply(socket,json!({"results":[{"title":"secret","url":"https://blocked.example/article"},{"title":"定理","url":url,"content":"直角三角形"}]}),false).await;
            } else {
                let (socket, body) = incoming(&server, "POST /v2/scrape ").await;
                assert_eq!(body, json!({"url":url,"formats":["markdown"]}));
                reply(
                    socket,
                    json!({"success":true,"data":{"markdown":"a² + b² = c²。平方和应在此处截断"}}),
                    false,
                )
                .await;
            }
        }
        let (socket, req) = incoming(&server, "POST /v1/chat/completions ").await;
        let prior = req["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(prior["role"], "tool");
        assert_eq!(prior["tool_call_id"], "t1");
        let rows: Value = serde_json::from_str(prior["content"].as_str().unwrap()).unwrap();
        let content = rows[0]["content"].as_str().unwrap();
        assert!(content.starts_with("a² + b² = c²") && content.chars().count() == 16);
        reply(
            socket,
            json!({"choices":[{"index":0,"delta":{"content":"勾股定理"},"finish_reason":"stop"}]}),
            true,
        )
        .await;
    };
    let worker = async {
        let mut request = Request {
            model: model.clone(),
            turns: vec![Turn {
                text: "勾股定理".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        web::extend(&mut request.tools, &model);
        let control = Control::default();
        let client = crate::transport::client(Some("")).unwrap();
        for i in 0..3 {
            let completion =
                crate::invoke_model(&client, "", &request, control.cancel.clone(), |_| Ok(()))
                    .await
                    .unwrap();
            if i == 2 {
                assert_eq!(completion.text, "勾股定理");
                break;
            }
            answer.rounds.push(Turn {
                role: Role::Assistant,
                calls: completion.calls,
                ..Default::default()
            });
            engine.finish_tools(&mut answer, &control).await.unwrap();
            let saved = db.message("a").unwrap();
            assert_eq!(saved.rounds[i].results.len(), 1);
            assert!(
                !saved.rounds[i].results[0].failed,
                "{}",
                saved.rounds[i].results[0].content
            );
            request.turns.push(saved.rounds[i].clone());
        }
        put("web", json!({"routes":{}}));
        assert!(
            web::execute(
                &db,
                &dir,
                "default",
                &model,
                &answer.rounds[0].calls[0],
                |_| panic!("未授权备用服务")
            )
            .await
            .is_err()
        );
    };
    timeout(Duration::from_secs(12), async {
        tokio::join!(provider, worker);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn consent_and_cancellation_guard_the_fallback_request() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let db = Arc::new(Store::open(Path::new(":memory:")).unwrap());
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("web-{}", uuid::Uuid::new_v4()));
    let put = |scope: &str, v: Value| {
        db.patch_records(scope, v.as_object().unwrap(), &[])
            .unwrap()
    };
    put(
        "library",
        json!({"assistant:default":{"settings":{"enableWebSearch":true}}}),
    );
    put(
        "preferences",
        json!({"chat.web_search.default_search_keywords_provider":"searxng",
        "chat.web_search.provider_overrides":{"searxng":{"capabilities":{"searchKeywords":{"apiHost":base}}},
        "exa-mcp":{"capabilities":{"searchKeywords":{"apiHost":format!("{base}/exa")}}}}}),
    );
    let grant = json!({"routes":{"searchKeywords":{"id":"searxng","host":base,"token":"grant","fallback":{"id":"exa-mcp","host":format!("{base}/exa")}}}});
    put("web", grant.clone());
    let model = ModelConfig {
        tools: true,
        max_tool_rounds: 3,
        options: Some(json!({"clientWeb":{"search":"grant"}})),
        ..Default::default()
    };
    let call = ToolCall {
        id: "call".into(),
        name: "web_search".into(),
        arguments: json!({"query":"theorem"}),
    };
    let fail = |mut socket: TcpStream| async move {
        socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap()
    };
    let mut notices = Vec::new();
    let lookup = web::execute(&db, &dir, "default", &model, &call, |event| {
        notices.push(event)
    });
    let provider = async {
        fail(incoming(&server, "GET /search?q=theorem").await.0).await;
        let (socket, request) = incoming(&server, "POST /exa ").await;
        assert_eq!(request["params"]["arguments"]["query"], "theorem");
        reply(socket,json!({"result":{"content":[{"type":"text","text":"Title: Proof\nURL: https://example.org/proof\nText: 120"}]}}),false).await;
    };
    let (result, _) = tokio::join!(lookup, provider);
    assert!(result.unwrap().contains("example.org/proof"));
    assert_eq!(notices, ["web-fallback:searxng:exa-mcp:searchKeywords"]);

    let lookup = web::execute(&db, &dir, "default", &model, &call, |_| {
        panic!("授权已撤销")
    });
    let revoke = async {
        let (socket, _) = incoming(&server, "GET /search?q=theorem").await;
        put("web", json!({"routes":{}}));
        fail(socket).await;
    };
    assert!(tokio::join!(lookup, revoke).0.unwrap_err().contains("授权"));
    put("web", grant);
    let engine = Engine::new(db, dir, Default::default(), |_| {});
    let mut answer = Message {
        topic_id: "default".into(),
        model: Some(model),
        ..Default::default()
    };
    let control = Control::default();
    let cancel = async {
        let (mut socket, _) = incoming(&server, "GET /search?q=theorem").await;
        control.cancel.cancel();
        let mut buf = [0; 1];
        assert_eq!(
            timeout(Duration::from_secs(2), socket.read(&mut buf))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    };
    let (result, _) = tokio::join!(
        engine.execute(&mut answer, 0, &call, &control, true),
        cancel
    );
    assert!(matches!(result, Err(crate::mcp::CallError::Cancelled(_))));
    assert!(
        timeout(Duration::from_millis(80), server.accept())
            .await
            .is_err()
    );
}
