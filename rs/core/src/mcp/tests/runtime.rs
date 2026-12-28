use super::*;
use tokio::sync::mpsc;

fn local(script: &str) -> Config {
    config(Endpoint::Stdio {
        command: "/usr/bin/python3".into(),
        registry_url: None,
        args: vec!["-B".into(), "-c".into(), script.into()],
    })
}

const SUBSCRIBER: &str = r#"
import json,os,sys,time
stats={"pid":os.getpid(),"sub":0,"unsub":0}
def send(**kw):
    print(json.dumps(dict(jsonrpc="2.0",**kw)),flush=True)
for line in sys.stdin:
    request=json.loads(line)
    if 'id' not in request:continue
    method=request["method"]
    params=request.get("params",{})
    if method=="initialize":
        result={"protocolVersion":"2025-06-18","serverInfo":{"name":"state","version":"1"},
                "capabilities":{"tools":{},"resources":{"subscribe":True,"listChanged":True},"prompts":{"listChanged":True}}}
    elif method=="tools/list":
        result={"tools":[{"name":"tick","inputSchema":{"type":"object"},"_meta":{"ui":{"resourceUri":"ui://math/tick"}}}]}
    elif method=="resources/list":
        result={"resources":[{"uri":"math://stats","name":"stats"}]}
    elif method=="resources/subscribe":
        stats["sub"]+=1
        result={}
    elif method=="resources/unsubscribe":
        stats["unsub"]+=1
        result={}
    elif method=="resources/read":
        uri=params["uri"]
        if uri=="ui://math/tick":
            result={"contents":[{"uri":uri,"text":"<p>36</p>","mimeType":"text/html;profile=mcp-app"}]}
        else:
            result={"contents":[{"uri":uri,"text":json.dumps(stats)}]}
    elif method=="tools/call":
        if stats["sub"]>stats["unsub"]:
            send(method="notifications/resources/updated",params={"uri":"math://stats"})
            send(method="notifications/prompts/list_changed")
        for i in range(params["arguments"].get("steps",0)):
            time.sleep(.55)
            send(method="notifications/progress",params={"progressToken":params["_meta"]["progressToken"],"progress":i+1})
        result={"content":[{"type":"text","text":"36"}]}
    else: raise SystemExit(2)
    send(id=request["id"],result=result)
"#;

#[tokio::test]
async fn shared_connection_resource_events_last_unsubscribe_and_restart() {
    let server = discover(local(SUBSCRIBER), CancellationToken::new())
        .await
        .unwrap();
    let id = server.id.as_deref().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    attach(&server, move |event| {
        let _ = tx.send(event);
    })
    .await
    .unwrap();
    let (first, concurrent) = tokio::join!(counters(&server), counters(&server));
    assert_eq!(first, concurrent);
    for listener in ["a", "b"] {
        assert!(
            observe(
                &server,
                "math://stats".into(),
                listener.into(),
                CancellationToken::new()
            )
            .await
            .unwrap()
        );
    }
    assert_eq!(counters(&server).await["sub"], 1);
    unobserve(id, "a").await;
    assert_eq!(counters(&server).await["unsub"], 0);
    let tool = &server.tools[0];
    let call = ToolCall {
        id: "event".into(),
        name: tool.alias.clone(),
        arguments: json!({}),
    };
    assert_eq!(
        super::call(
            std::slice::from_ref(&server),
            &call,
            true,
            CancellationToken::new(),
            |_| {}
        )
        .await
        .unwrap(),
        "36"
    );
    let mut updated = false;
    let mut prompts = false;
    for _ in 0..2 {
        match timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Change::Updated { uri } => updated = uri == "math://stats",
            Change::Prompts => prompts = true,
            _ => panic!("unexpected event"),
        }
    }
    assert!(updated && prompts);
    assert_eq!(
        read_app(
            &server,
            &tool.alias,
            "ui://math/tick".into(),
            CancellationToken::new()
        )
        .await
        .unwrap(),
        "<p>36</p>"
    );
    assert!(
        read_app(
            &server,
            &tool.alias,
            "ui://math/unknown".into(),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    unobserve(id, "b").await;
    let last = counters(&server).await;
    assert_eq!(last["pid"], first["pid"]);
    assert_eq!(last["unsub"], 1);
    disconnect(id).await;
    let exited = Command::new("/bin/ps")
        .args(["-p", &first["pid"].to_string(), "-o", "pid="])
        .output()
        .await
        .unwrap();
    assert!(exited.stdout.is_empty());
    attach(&server, |_| {}).await.unwrap();
    assert_ne!(counters(&server).await["pid"], first["pid"]);
    disconnect(id).await;
}

#[tokio::test]
async fn progress_extends_only_a_long_running_request() {
    let mut server = discover(local(SUBSCRIBER), CancellationToken::new())
        .await
        .unwrap();
    server.config.timeout_secs = 1;
    let op = ToolCall {
        id: "progress".into(),
        name: server.tools[0].alias.clone(),
        arguments: json!({"steps":3}),
    };
    for extend in [false, true] {
        server.config.long_running = extend;
        let mut events = Vec::new();
        let result = call_outcome(
            std::slice::from_ref(&server),
            &op,
            true,
            CancellationToken::new(),
            |p| events.push(p),
        )
        .await;
        if extend {
            assert_eq!(result.unwrap(), "36");
            assert!(events.len() >= 2);
        } else {
            assert!(matches!(result,Err(CallError::Uncertain(msg)) if msg.contains("超时")));
        }
    }
}

#[tokio::test]
async fn cancelling_a_shared_http_request_preserves_the_session() {
    let (mut process, mut server) = http_server().await;
    if let Endpoint::Http { url } = &mut server.config.endpoint {
        url.push_str("/session");
    }
    let id = server.id.as_deref().unwrap();
    attach(&server, |_| {}).await.unwrap();
    let servers = std::slice::from_ref(&server);
    let stop = CancellationToken::new();
    let fast = gcd(&server, 0.12);
    let slow = gcd(&server, 5.);
    let (cancelled, other) = tokio::join!(
        call_outcome(servers, &slow, true, stop.clone(), |_| stop.cancel()),
        call(servers, &fast, true, CancellationToken::new(), |_| {})
    );
    assert!(matches!(cancelled, Err(CallError::Uncertain(_))));
    assert_eq!(other.unwrap(), "36");
    let state = counters(&server).await;
    assert_eq!(state["opened"], 1);
    assert_eq!(state["cancelled"], 1);
    assert_eq!(state["completed"], 1);
    disconnect(id).await;
    if let Endpoint::Http { url } = &mut server.config.endpoint {
        *url = url.trim_end_matches("/session").to_string();
    }
    assert_eq!(counters(&server).await["closed"], 1);
    process.kill().await.unwrap();
}

#[test]
fn registry_selection_is_scoped_to_the_actual_runner() {
    assert_eq!(
        registry_env("/opt/homebrew/bin/uvx").unwrap(),
        &["UV_DEFAULT_INDEX", "PIP_INDEX_URL"]
    );
    assert_eq!(registry_env("npx").unwrap(), &["NPM_CONFIG_REGISTRY"]);
    assert!(registry_env("my-npx").is_err());
    for url in [
        "file:///index",
        "https://user@example.invalid/",
        "https://example.invalid/?token=example",
    ] {
        let cfg = config(Endpoint::Stdio {
            command: "npx".into(),
            args: vec![],
            registry_url: Some(url.into()),
        });
        assert!(cfg.validate().is_err());
    }
}

#[tokio::test]
async fn legacy_sse_stream_uses_announced_same_origin_post_url() {
    let service = r#"
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import json,queue
events=queue.Queue()
class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type","text/event-stream; charset=utf-8")
        self.end_headers()
        if self.path=="/bad":
            self.wfile.write(b"event: endpoint\ndata: http://127.0.0.1:1/other\n\n")
            return
        self.wfile.write(b": ready\n\nevent: endpoint\ndata: /messages?session=1\n\n")
        while True:
            event=events.get()
            self.wfile.write(b"event: message\ndata: "+json.dumps(event).encode()+b"\n\n")
    def do_POST(self):
        assert self.path=="/messages?session=1"
        request=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.send_response(202)
        self.end_headers()
        if "id" not in request:return
        if request["method"]=="initialize":
            result={"protocolVersion":"2025-03-26","serverInfo":{"name":"sse","version":"1"},"capabilities":{"resources":{}}}
        elif request["method"]=="resources/list":
            result={"resources":[{"uri":"math://stats","name":"stats"}]}
        elif request["method"]=="resources/read":
            result={"contents":[{"uri":"math://stats","text":"36"}]}
        events.put(dict(id=request["id"],jsonrpc="2.0",result=result))
server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
print("http://127.0.0.1:"+str(server.server_port),flush=True)
server.serve_forever()
"#;
    let (mut child, url) = loopback_service(&["-c", service]).await;
    let mut server = Server {
        id: Some(Uuid::new_v4().to_string()),
        version: None,
        instructions: None,
        enabled: true,
        tools: vec![],
        resources: vec![],
        config: config(Endpoint::Sse {
            url: format!("{url}/sse"),
        }),
    };
    attach(&server, |_| {}).await.unwrap();
    server = rediscover(&server, CancellationToken::new()).await.unwrap();
    assert_eq!(
        read(&server, "math://stats".into(), CancellationToken::new())
            .await
            .unwrap(),
        "36"
    );
    assert!(
        !observe(
            &server,
            "math://stats".into(),
            "test".into(),
            CancellationToken::new()
        )
        .await
        .unwrap()
    );
    disconnect(server.id.as_deref().unwrap()).await;
    let error = discover(
        config(Endpoint::Sse {
            url: format!("{url}/bad"),
        }),
        CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert!(error.contains("同源"));
    child.kill().await.unwrap();
}

#[tokio::test]
async fn stdio_server_requests_are_decided_once_and_never_expose_local_roots() {
    let service = r#"
import json,sys
def send(**data):print(json.dumps(dict(jsonrpc="2.0",**data)),flush=True)
def ask(i,method,params):
    send(id=i,method=method,params=params)
    response=json.loads(sys.stdin.readline())
    assert response["id"]==i
    return response
for line in sys.stdin:
    request=json.loads(line)
    if "id" not in request:continue
    if request["method"]=="initialize":
        assert all(k in request["params"]["capabilities"] for k in ("roots","elicitation","sampling"))
        result={"protocolVersion":"2025-06-18","serverInfo":{"name":"questions","version":"1"},"capabilities":{"resources":{}}}
    elif request["method"]=="resources/list":
        result={"resources":[{"name":"integer","uri":"math://stats"}]}
    elif request["method"]=="resources/read":
        assert ask("roots","roots/list",{})["result"]["roots"]==[]
        assert ask("sample","sampling/createMessage",{"messages":[],"maxTokens":4})["error"]["code"]==-32800
        value=ask("form","elicitation/create",{"mode":"form","message":"n","requestedSchema":{"type":"object","properties":{"n":{"type":"integer"}}}})["result"]
        assert value["action"]=="accept"
        result={"contents":[{"uri":"math://stats","text":str(value["content"]["n"])}]}
    send(id=request["id"],result=result)
"#;
    let server = Server {
        id: Some(Uuid::new_v4().to_string()),
        version: None,
        instructions: None,
        enabled: true,
        tools: vec![],
        resources: vec![],
        config: local(service),
    };
    let id = server.id.clone().unwrap();
    interaction::attach(move |event, data| {
        if event == "mcp-interaction-ended" {
            return true;
        }
        if data["serverId"] != id {
            return false;
        }
        let request = data["requestId"].as_str().unwrap();
        let decision = if data["kind"] == "sampling" {
            "decline"
        } else {
            "accept"
        };
        let delivered = interaction::respond(request, decision.into(), json!({"n":36}));
        assert!(!interaction::respond(
            request,
            "accept".into(),
            json!({"n":0})
        ));
        delivered
    });
    attach(&server, |_| {}).await.unwrap();
    let server = rediscover(&server, CancellationToken::new()).await.unwrap();
    let value = read(&server, "math://stats".into(), CancellationToken::new()).await;
    disconnect(server.id.as_deref().unwrap()).await;
    assert_eq!(value.unwrap(), "36");
}
