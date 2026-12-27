use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

fn decode(input: &[u8]) -> Result<Vec<SseFrame>, TransportError> {
    let mut decoder = SseDecoder::default();
    let mut events = Vec::new();
    for &byte in input {
        if let Some(frame) = decoder.feed(byte)? {
            events.push(frame);
        }
    }
    decoder.finish()?;
    Ok(events)
}

const SAMPLE: &str = concat!(
    "\u{feff}: OPENROUTER PROCESSING\r\n\r\n",
    "event: delta\rdata: 中文 🧮 $\\frac{1}{2}$\r\n",
    "data:  第二行\n\n",
    "data: {\"arguments\":\"{\\\"行\\\":1}\"}\r\r",
    "data: {\"finish_reason\":\"length\"}\n\n",
    "data: [DONE]\n\n"
);

#[test]
fn preserves_wire_payloads_and_ignores_keepalives() {
    let frames = decode(SAMPLE.as_bytes()).unwrap();
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0].event.as_deref(), Some("delta"));
    assert_eq!(frames[0].data, "中文 🧮 $\\frac{1}{2}$\n 第二行");
    assert_eq!(frames[1].event, None);
    assert_eq!(frames[1].data, r#"{"arguments":"{\"行\":1}"}"#);
    assert_eq!(frames[2].data, r#"{"finish_reason":"length"}"#);
    assert!(!frames[2].is_terminal());
    assert!(frames[3].is_terminal());
    assert_eq!(
        decode(b"event: ping\n\ndata:\n\n").unwrap()[0],
        SseFrame {
            event: None,
            data: String::new()
        }
    );
}

#[test]
fn incomplete_or_invalid_payloads_never_reach_tools() {
    for fragment in ["data: {}", "data: {}\n", "data: [DONE]\n", "event: error\r"] {
        assert_eq!(
            decode(fragment.as_bytes()),
            Err(TransportError::IncompleteFrame)
        );
    }
    assert_eq!(decode(b"data: \xff\n\n"), Err(TransportError::Encoding));
    let frames = decode(b"data: {}\n\n").unwrap();
    assert!(!frames.iter().any(SseFrame::is_terminal));
}

#[test]
fn proxy_and_retry_policy() {
    for address in [
        "socks5h://127.0.0.1:1080",
        "socks4://127.0.0.1:1080",
        "https://127.0.0.1",
    ] {
        client(Some(address)).unwrap();
    }
    for invalid in [
        "file:///foo",
        "malformed",
        "http://127.0.0.1:0",
        "http://proxy/?key=PRIVATE",
        "http://name:PRIVATE@localhost",
        "http://localhost/path",
        "http://localhost/path/..",
        "http://localhost\u{001f}",
        "https:///localhost",
    ] {
        let err = client(Some(invalid)).unwrap_err();
        assert_eq!(err, TransportError::Proxy);
        assert!(!err.to_string().contains("PRIVATE"));
    }
    for err in [
        TransportError::Timeout,
        TransportError::Interrupted,
        TransportError::IncompleteFrame,
        TransportError::Http(503),
    ] {
        assert!(err.retryable());
    }
    for err in [
        TransportError::Cancelled,
        TransportError::Http(402),
        TransportError::Http(401),
        TransportError::Encoding,
    ] {
        assert!(!err.retryable());
    }
}

fn request(url: String) -> WireRequest {
    WireRequest {
        url,
        headers: vec![("Authorization".into(), "Bearer TEST_ONLY".into())],
        body: serde_json::json!({"stream":true}),
    }
}

async fn read_request(socket: TcpStream) -> (TcpStream, String) {
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    let mut body = [0; 15];
    reader.read_exact(&mut body).await.unwrap();
    assert_eq!(&body, br#"{"stream":true}"#);
    assert!(
        headers
            .to_lowercase()
            .contains("authorization: bearer test_only")
    );
    (reader.into_inner(), headers)
}

const HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n";

async fn replay(
    input: &[u8],
    width: usize,
    on_frame: impl FnMut(SseFrame) -> Result<(), String> + Send,
) -> Result<(), TransportError> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = async {
        let (mut socket, head) = read_request(listener.accept().await.unwrap().0).await;
        assert!(head.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        let mut wire = HEAD.to_vec();
        for chunk in input.chunks(width) {
            wire.extend(format!("{:x}\r\n", chunk.len()).as_bytes());
            wire.extend(chunk);
            wire.extend(b"\r\n");
        }
        wire.extend(b"0\r\n\r\n");
        socket.write_all(&wire).await.unwrap();
    };
    let client = client(Some("")).unwrap();
    let read = stream(&client, request(url), CancellationToken::new(), on_frame);
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    result
}

async fn receive(input: &[u8], width: usize) -> Result<Vec<SseFrame>, TransportError> {
    let mut frames = Vec::new();
    replay(input, width, |frame| {
        frames.push(frame);
        Ok(())
    })
    .await?;
    Ok(frames)
}

#[tokio::test]
async fn real_http_chunks_preserve_chinese_math_arguments_and_finish() {
    let expected = decode(SAMPLE.as_bytes()).unwrap();
    for width in [SAMPLE.len(), 1, 7] {
        assert_eq!(receive(SAMPLE.as_bytes(), width).await.unwrap(), expected);
    }
    let event = receive(b"event: error\ndata: {\"error\":1}\n\n", 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(event.event.as_deref(), Some("error"));
    assert_eq!(event.data, r#"{"error":1}"#);
    assert_eq!(
        receive(b"data: [DONE]", 1).await,
        Err(TransportError::IncompleteFrame)
    );
}

#[tokio::test]
async fn custom_proxy_uses_the_last_matching_rule_for_each_request() {
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", gateway.local_addr().unwrap());
    let target = format!("http://{}", origin.local_addr().unwrap());
    let url = format!("{target}/chat");
    let exceptions = format!("<-loopback>; {target}");
    let wrong_scheme = exceptions.replace("http:", "https:");
    for (rules, expected) in [
        ("", "bypassed"),
        ("127.0.0.1,<-loopback>", "proxy"),
        (&exceptions, "bypassed"),
        (&wrong_scheme, "proxy"),
    ] {
        let (client, route) = client_for(Some(&proxy), rules, &url).unwrap();
        assert_eq!(route, expected);
        let accept = async {
            let (socket, proxied) = tokio::select! {
                result = origin.accept() => (result.unwrap().0, false),
                result = gateway.accept() => (result.unwrap().0, true),
            };
            assert_eq!(proxied, expected == "proxy", "{rules}");
            let (mut socket, head) = read_request(socket).await;
            let path = if proxied { &url } else { "/chat" };
            assert!(head.starts_with(&format!("POST {path} HTTP/1.1\r\n")));
            socket.write_all(HEAD).await.unwrap();
            socket
                .write_all(b"e\r\ndata: [DONE]\n\n\r\n0\r\n\r\n")
                .await
                .unwrap();
        };
        let mut terminal = false;
        let send = stream(
            &client,
            request(url.clone()),
            CancellationToken::new(),
            |frame| {
                terminal = frame.is_terminal();
                Ok(())
            },
        );
        let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(accept, send) })
            .await
            .unwrap();
        result.unwrap();
        assert!(terminal);
    }
}

#[test]
fn custom_proxy_matches_the_renderer_host_port_and_address_rules() {
    for (rules, target, expected) in [
        ("api.example", "http://other.api.example/", false),
        ("*.example", "https://example/", true),
        (".example", "https://notexample/", false),
        ("HTTPS://*.example:443", "https://dev.api.example./", true),
        ("https://*.example:443", "https://api.example:8443/", false),
        ("https://x.*.y.test:99", "https://x.api.y.test:99/", true),
        ("x.*.y.test", "https://x.api.y.test.more/", false),
        ("", "http://app.localhost./", true),
        ("", "http://localhost6.localdomain6/", true),
        ("<-loopback>", "http://localhost6/", false),
        ("localhost6,<-loopback>", "http://localhost6/", true),
        ("*,<-LOOPBACK>", "http://[::ffff:7f00:2]/", false),
        ("<-loopback>,<local>", "http://[::1]/", true),
        ("<-loopback>,<local>", "http://app.localhost/", false),
        ("", "http://169.254.3.4/", true),
        ("", "http://[fe80::1]/", true),
        ("", "http://[::ffff:127.0.0.2]/", true),
        ("", "http://[::ffff:8.8.8.8]/", false),
        ("10.*", "http://10.2.3.4/", true),
        ("10.*", "http://110.2.3.4/", false),
        ("10.*", "http://10.other/", false),
        ("10.1.2.3*", "http://10.1.2.3/", false),
        ("10.1.2.3*", "http://10.1.2.34/", true),
        ("10.1", "http://10.0.0.1/", true),
        ("10.0/8", "http://10.2.3.4/", true),
        ("192.168.0.0/16", "http://192.168.1.55/", true),
        ("192.168.0.0/16", "http://192.167.1.55/", false),
        ("10.1.2.3/33", "http://10.1.2.3/", false),
        ("[2001:db8::]/32", "http://[2001:db8:1::2]/", true),
        ("2001:db8::/32", "http://[2001:db9::1]/", false),
        ("0:0:0:0:0:0:0:2", "http://[::2]:8080/", true),
        ("[::2]:8080", "http://[::2]/", false),
        ("[::2]:8080", "http://[::2]:8080/", true),
        ("::2:8080", "http://[::2]:8080/", false),
    ] {
        assert_eq!(
            bypass::matches(rules, &Url::parse(target).unwrap()),
            expected,
            "{rules} {target}"
        );
    }
    let target = "http://localhost/";
    assert_eq!(client_for(Some(""), "*", target).unwrap().1, "direct");
    assert_eq!(
        client_for(Some("bad-address"), "*", target).unwrap_err(),
        TransportError::Proxy
    );
}

#[tokio::test]
async fn explicit_proxy_is_used_and_redirects_do_not_replay_credentials() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = configured_client(Some(&proxy), "<-loopback>").unwrap();
    let server = async {
        let (mut socket, head) = read_request(listener.accept().await.unwrap().0).await;
        assert!(head.starts_with("POST http://127.0.0.1:1/chat HTTP/1.1\r\n"));
        socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:2/\r\nContent-Length: 9\r\n\r\nTEST_ONLY").await.unwrap();
    };
    let read = stream(
        &client,
        request("http://127.0.0.1:1/chat".into()),
        CancellationToken::new(),
        |_| panic!(),
    );
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    let err = result.unwrap_err();
    assert_eq!(err, TransportError::Http(307));
    assert!(err.to_string().starts_with("HTTP 307"));
    assert!(!err.to_string().contains("TEST_ONLY"));
}

#[tokio::test]
async fn cancellation_while_waiting_for_headers_or_data_closes_the_request() {
    for after_headers in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(Some("")).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let cancel = CancellationToken::new();
        let server = async {
            let (mut socket, _) = read_request(listener.accept().await.unwrap().0).await;
            if after_headers {
                socket.write_all(HEAD).await.unwrap();
                socket.write_all(b"9\r\ndata: x\n\n\r\n").await.unwrap();
            } else {
                cancel.cancel();
            }
            let mut buf = [0; 1];
            assert_eq!(socket.read(&mut buf).await.unwrap(), 0);
        };
        let mut count = 0;
        let read = stream(&client, request(url), cancel.clone(), |frame| {
            assert_eq!(frame.data, "x");
            count += 1;
            cancel.cancel();
            Ok(())
        });
        let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
            .await
            .unwrap();
        assert_eq!(result, Err(TransportError::Cancelled));
        assert_eq!(count, usize::from(after_headers));
    }
}

#[tokio::test]
async fn broken_http_body_preserves_previous_events_and_is_retryable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(Some("")).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = async {
        let (mut socket, _) = read_request(listener.accept().await.unwrap().0).await;
        socket.write_all(HEAD).await.unwrap();
        socket
            .write_all(b"9\r\ndata: x\n\n\r\n20\r\ndata: par")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    };
    let mut seen = Vec::new();
    let read = stream(&client, request(url), CancellationToken::new(), |frame| {
        seen.push(frame.data);
        Ok(())
    });
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    assert_eq!(seen, ["x"]);
    assert_eq!(result, Err(TransportError::Interrupted));
    assert!(result.unwrap_err().retryable());
}

#[tokio::test]
async fn chat_decoder_distinguishes_length_errors_and_missing_finish_over_http() {
    use crate::{chat, model::Request};
    let input = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\"推理\",\"content\":\"$x²$\",",
        "\"tool_calls\":[{\"index\":0,\"id\":\"t1\",\"function\":{\"name\":\"python\",\"arguments\":\"{\\\"行\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"2}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"completion_tokens\":21}}\n\n",
        "data: [DONE]\n\n"
    );
    for width in [1, input.len()] {
        let mut decoder = chat::Decoder::new(&Request::default());
        replay(input.as_bytes(), width, |frame| {
            decoder.push(frame).map(drop)
        })
        .await
        .unwrap();
        let round = decoder.finish().unwrap();
        assert_eq!(round.thinking, "推理");
        assert_eq!(round.text, "$x²$");
        assert_eq!(round.calls[0].arguments, serde_json::json!({"行":2}));
        assert_eq!(round.usage.output, 21);
        assert_eq!(round.finish_reason, "tool_calls");
    }

    let short =
        b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"},\"finish_reason\":\"length\"}]}\n\n";
    let mut decoder = chat::Decoder::new(&Request::default());
    replay(short, 1, |frame| decoder.push(frame).map(drop))
        .await
        .unwrap();
    assert!(decoder.finish().unwrap_err().contains("[DONE]"));

    let mut decoder = chat::Decoder::new(&Request::default());
    let full = [short.as_slice(), b"data: [DONE]\n\n"].concat();
    replay(&full, 1, |frame| decoder.push(frame).map(drop))
        .await
        .unwrap();
    let completion = decoder.finish().unwrap();
    assert!(completion.truncated);
    assert_eq!(completion.finish_reason, "length");

    let mut decoder = chat::Decoder::new(&Request::default());
    let err = replay(
        b"data: {\"error\":{\"code\":429,\"message\":\"TEST_ONLY\"}}\n\n",
        1,
        |frame| decoder.push(frame).map(drop),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, TransportError::Protocol(_)));
    assert!(err.to_string().contains("429") && !err.to_string().contains("TEST_ONLY"));
}

#[tokio::test]
async fn socks5h_delegates_resolution_and_does_not_wait_for_eof_after_done() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("socks5h://{}", listener.local_addr().unwrap());
    let client = configured_client(Some(&proxy), "<-loopback>").unwrap();
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut greeting = [0; 3];
        socket.read_exact(&mut greeting).await.unwrap();
        assert_eq!(greeting, [5, 1, 0]);
        socket.write_all(&[5, 0]).await.unwrap();
        let mut connect = [0; 16];
        socket.read_exact(&mut connect).await.unwrap();
        assert_eq!(&connect[..5], &[5, 1, 0, 3, 9]);
        assert_eq!(&connect[5..14], b"localhost");
        assert_eq!(&connect[14..], &[0, 1]);
        socket
            .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1])
            .await
            .unwrap();
        let (mut socket, _) = read_request(socket).await;
        socket.write_all(HEAD).await.unwrap();
        socket
            .write_all(b"e\r\ndata: [DONE]\n\n\r\n")
            .await
            .unwrap();
        let mut buf = [0; 1];
        assert_eq!(socket.read(&mut buf).await.unwrap(), 0);
    };
    let mut finished = false;
    let read = stream(
        &client,
        request("http://localhost:1/chat".into()),
        CancellationToken::new(),
        |frame| {
            finished = frame.data == "[DONE]";
            Ok(())
        },
    );
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    result.unwrap();
    assert!(finished);
}

#[tokio::test]
async fn https_proxy_auth_failure_is_actionable_and_never_sends_provider_auth() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = configured_client(Some(&proxy), "<-loopback>").unwrap();
    let server = async {
        let mut socket = BufReader::new(listener.accept().await.unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(socket.read_line(&mut head).await.unwrap(), 0);
        }
        assert!(head.starts_with("CONNECT localhost:443 "));
        assert!(!head.to_ascii_lowercase().contains("authorization"));
        socket
            .get_mut()
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    };
    let read = stream(
        &client,
        request("https://localhost/chat".into()),
        CancellationToken::new(),
        |_| panic!(),
    );
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    assert_eq!(result, Err(TransportError::Http(407)));
}

async fn rejected(status: u16, body: &str) -> TransportError {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(Some("")).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = async {
        let (mut socket, _) = read_request(listener.accept().await.unwrap().0).await;
        let headers = format!(
            "HTTP/1.1 {status} Reply\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        socket.write_all(headers.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
    };
    let read = stream(
        &client,
        request(url),
        CancellationToken::new(),
        |_| panic!(),
    );
    let (_, result) = timeout(Duration::from_secs(5), async { tokio::join!(server, read) })
        .await
        .unwrap();
    result.unwrap_err()
}

#[tokio::test]
async fn api_error_hints_never_echo_untrusted_messages_or_keys() {
    for (status, code, hint) in [
        (200, "context_length_exceeded", "上下文"),
        (400, "context_length_exceeded", "上下文"),
        (422, "unsupported_parameter", "不支持"),
        (429, "insufficient_quota", "余额"),
        (403, "unsupported_country_region_territory", "地区"),
        (404, "model_not_found", "模型"),
    ] {
        let body = serde_json::json!({"error":{"code":code,"message":"TEST_ONLY","metadata":{"raw":"PRIVATE"}}});
        let err = rejected(status, &body.to_string()).await;
        let message = err.to_string();
        assert!(message.contains(hint), "{status}: {message}");
        if status != 200 {
            assert!(message.contains(&status.to_string()));
        }
        assert!(!message.contains("TEST_ONLY") && !message.contains("PRIVATE") && !err.retryable());
    }
    assert_eq!(
        rejected(429, r#"{"error":{"code":"TEST_ONLY","message":"PRIVATE"}}"#).await,
        TransportError::Http(429)
    );
    assert_eq!(
        rejected(200, r#"{"choices":[]}"#).await,
        TransportError::NotStream
    );
}

// Expanded from the 2.3.5 native decoder and sseStreamParity OpenRouter fixtures.
#[tokio::test]
async fn long_math_stream_matches_whole_body_across_comments_and_split_markers() {
    use crate::{
        chat,
        model::{Delta, ModelConfig, Protocol, Request},
    };
    use serde_json::json;
    let req = Request {
        model: ModelConfig {
            protocol: Protocol::OpenRouter,
            ..Default::default()
        },
        ..Default::default()
    };
    let math = "你好，世界 🚀 $E=mc^2$。枚举全部 $5!=120$ 个排列。\n$$\\sum_{k=1}^n k=\\frac{n(n+1)}{2}$$\n";
    let mut data = String::from("\u{feff}: OPENROUTER PROCESSING\r\n\r\n");
    for part in [
        "思考中",
        "[",
        "R",
        "E",
        "D",
        "A",
        "C",
        "T",
        "E",
        "D",
        "]",
        "验证",
    ] {
        let delta = json!({"choices":[{"index":0,"delta":{"reasoning":part}}]});
        data += &format!("data: {delta}\r\n\r\n: OPENROUTER PROCESSING\r\n\r\n");
    }
    let delta = json!({"choices":[{"index":0,"delta":{"content":math}}]});
    let line = format!("data: {delta}\n\n");
    let count = 8192;
    data += &line.repeat(count);
    data += concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"python\",\"arguments\":\"{\\\"题\\\":\"}}]}}]}\r\r",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"矩形\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":42,\"completion_tokens\":131072,\"prompt_tokens_details\":{\"cached_tokens\":12},\"completion_tokens_details\":{\"reasoning_tokens\":4}}}\n\n",
        "data: [DONE]\n\n"
    );
    for width in [data.len(), 509] {
        let mut decoder = chat::Decoder::new(&req);
        let mut text = String::new();
        let mut thought = String::new();
        replay(data.as_bytes(), width, |frame| {
            for delta in decoder.push(frame)? {
                match delta {
                    Delta::Text(chunk) => text += &chunk,
                    Delta::Thinking(chunk) => thought += &chunk,
                    _ => (),
                }
            }
            Ok(())
        })
        .await
        .unwrap();
        let result = decoder.finish().unwrap();
        assert!(result.text == math.repeat(count) && result.text == text);
        assert_eq!(result.thinking, "思考中验证");
        assert_eq!(result.thinking, thought);
        assert_eq!(result.calls[0].arguments, json!({"题":"矩形"}));
        assert_eq!(result.finish_reason, "tool_calls");
        assert_eq!(
            (
                result.usage.input,
                result.usage.output,
                result.usage.cached,
                result.usage.reasoning
            ),
            (42, 131072, 12, 4)
        );
    }
}
