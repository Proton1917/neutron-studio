use super::*;
#[test]
fn private_pages_are_not_web_content() {
    for url in [
        "file:///Users/guest/example",
        "http://localhost/",
        "https://127.0.0.1/",
        "http://169.254.169.254/",
        "http://[::1]/",
        "https://user:password@example.org",
    ] {
        assert!(network::page_url(url, &[]).is_err());
    }
}

#[test]
fn public_content_excludes_credentials_local_targets_and_blacklisted_sites() {
    let rules = network::rules(json!([
        "*://*.example.org/*",
        "https://blocked.example/path*"
    ]))
    .unwrap();
    for raw in [
        "http://[::ffff:7f00:1]/",
        "http://0x7f000001/",
        "https://172.31.255.254/",
        "http://100.64.0.1/",
        "http://example.local/",
        "https://example.com/?access_token=private",
        "http://[fc00::12]/",
        "https://example.org/test",
        "https://one.example.org/test",
        "https://blocked.example/path",
    ] {
        assert!(network::page_url(raw, &rules).is_err(), "{raw}");
    }
    let url = "https://example.com/article";
    assert!(network::page_url(url, &rules).is_ok());
    let page=network::html_page(url,"<title>证明</title><nav>导航</nav><article>定理 &amp; 证明<script>跟踪</script><style>广告</style></article>").unwrap();
    assert_eq!(page.title, "证明");
    assert_eq!(page.content, "定理 & 证明");
}

#[test]
fn search_and_fetch_keep_readable_text_and_citation_urls() {
    let url = "https://example.org/proof";
    let item = json!({"title":"引理","url":url,"content":"内容"});
    let linked = json!({"title":"引理","link":url,"snippet":"内容"});
    for (id, raw) in [
        ("searxng", json!({"results":[item]})),
        (
            "bocha",
            json!({"data":{"webPages":{"value":[{"name":"引理","url":url,"summary":"内容"}]}}}),
        ),
        (
            "firecrawl",
            json!({"success":true,"data":{"web":[{"url":url,"markdown":"内容"}]}}),
        ),
        (
            "querit",
            json!({"error_code":200,"results":{"result":[item]}}),
        ),
        ("zhipu", json!({"search_result":[linked]})),
        ("desearch", json!({"data":[linked]})),
        ("searchapi", json!({"organic_results":[linked]})),
        ("yuanbao", json!({"Response":{"Pages":[item.to_string()]}})),
        (
            "parallel",
            json!({"results":[{"url":url,"excerpts":["内容"]}]}),
        ),
    ] {
        let pages = providers::parse(id, SEARCH, "引理", &raw.to_string()).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].url, url);
        assert_eq!(pages[0].content, "内容");
    }
    for (id, raw) in [
        ("deepseek", item.clone()),
        ("firecrawl", json!({"data":{"markdown":"内容"}})),
        ("exa", json!({"results":[{"text":"内容"}]})),
        ("querit", json!({"results":[item]})),
        ("jina", json!({"data":item})),
        ("crawl4ai", json!({"ok":true,"markdown":"内容"})),
    ] {
        let pages = providers::parse(id, FETCH, url, &raw.to_string()).unwrap();
        assert_eq!(pages[0].url, url);
        assert_eq!(pages[0].content, "内容");
    }
    assert!(
        providers::parse(
            "exa-mcp",
            SEARCH,
            "x",
            r#"data: {"error":{"message":"rejected"}}"#
        )
        .is_err()
    );
}

#[test]
fn changing_origin_cannot_reuse_a_saved_service() {
    let cfg = json!({"capabilities":{"searchKeywords":{"apiHost":"http://127.0.0.1:41001"}}});
    let mut target = Service {
        id: "searxng".into(),
        host: "http://127.0.0.1:41001".into(),
    };
    target.validate("searchKeywords", &cfg).unwrap();
    target.host = "http://127.0.0.1:41002".into();
    assert!(target.validate("searchKeywords", &cfg).is_err());
    let db = Store::open(Path::new(":memory:")).unwrap();
    let bad = json!({"searxng":{"capabilities":{"searchKeywords":{"apiHost":"https://example.org/?key=private"}}}});
    assert!(protect(&db, Path::new("."), bad).is_err());
    assert!(
        db.record("preferences", "chat.web_search.provider_overrides")
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn only_failed_inputs_reach_the_enabled_fallback() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let db = Store::open(Path::new(":memory:")).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("web-{}", Uuid::new_v4()));
    let put = |scope: &str, data: Value| {
        db.patch_records(scope, data.as_object().unwrap(), &[])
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
        "exa-mcp":{"capabilities":{"searchKeywords":{"apiHost":format!("{base}/fallback")}}}}}),
    );
    put(
        "web",
        json!({"routes":{"searchKeywords":{"id":"searxng","host":base,"token":"allowed","fallback":{"id":"exa-mcp","host":format!("{base}/fallback")}}}}),
    );
    let provider = async {
        for (expected, body) in [
            (
                "GET /search?q=alpha",
                json!({"results":[{"url":"https://example.com/alpha","title":"Alpha","content":"1"}]}),
            ),
            ("GET /search?q=beta", json!({"error":"failed"})),
            (
                "POST /fallback",
                json!({"result":{"content":[{"type":"text","text":"Title: Beta\nURL: https://example.com/beta\nText: 2"}]}}),
            ),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            let mut buf = [0; 2048];
            loop {
                let size = socket.read(&mut buf).await.unwrap();
                assert_ne!(size, 0);
                received.extend_from_slice(&buf[..size]);
                let text = std::str::from_utf8(&received).unwrap();
                let Some((headers, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                assert!(headers.starts_with(expected));
                if expected.starts_with("GET") {
                    break;
                }
                let Ok(post) = serde_json::from_str::<Value>(body) else {
                    continue;
                };
                assert_eq!(post["params"]["arguments"]["query"], "beta");
                break;
            }
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-type: application/json\r\nConnection: close\r\n\r\n{body}").as_bytes()).await.unwrap();
        }
    };
    let service = Service {
        id: "searxng".into(),
        host: base,
    };
    let inputs = ["alpha".to_owned(), "beta".to_owned()];
    let run = lookup(
        &db,
        &dir,
        &service,
        SEARCH,
        &inputs,
        Some(("default", "allowed")),
        |_| {},
    );
    let (pages, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, provider)
    })
    .await
    .unwrap();
    let pages = pages.unwrap();
    assert_eq!(
        pages.iter().map(|p| &*p.content).collect::<Vec<_>>(),
        ["1", "2"]
    );
}
