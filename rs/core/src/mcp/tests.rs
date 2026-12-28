use super::*;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
mod approval;
mod runtime;

const SERVICE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/mcp/math_service.py");

fn config(endpoint: Endpoint) -> Config {
    Config {
        name: "math".into(),
        endpoint,
        timeout_secs: 5,
        long_running: false,
        fields: None,
    }
}

fn gcd(server: &Server, delay: f64) -> ToolCall {
    ToolCall {
        id: "gcd-1".into(),
        name: tools(std::slice::from_ref(server))[0].name.clone(),
        arguments: json!({"a":108,"b":72,"delay":delay}),
    }
}

async fn counters(server: &Server) -> Value {
    let text = read(server, "math://stats".into(), CancellationToken::new())
        .await
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn loopback_service(args: &[&str]) -> (Child, String) {
    let mut process = Command::new("/usr/bin/python3")
        .env_clear()
        .env("TMPDIR", std::env::var_os("TMPDIR").unwrap_or_default())
        .arg("-B")
        .args(args)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
    let info = timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (process, info)
}

async fn http_server() -> (Child, Server) {
    let (process, url) = loopback_service(&[SERVICE, "--http"]).await;
    let server = discover(config(Endpoint::Http { url }), CancellationToken::new())
        .await
        .unwrap();
    (process, server)
}

#[tokio::test]
async fn stdio_pagination_visibility_parameters_and_progress() {
    let server = discover(
        config(Endpoint::Stdio {
            registry_url: None,
            command: "/usr/bin/python3".into(),
            args: vec!["-B".into(), SERVICE.into()],
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let catalog = tools(std::slice::from_ref(&server));
    assert_eq!(catalog.len(), 1);
    assert_eq!(server.tools[0].name, "gcd");
    assert_eq!(catalog[0].parameters["required"], json!(["a", "b"]));
    assert_eq!(server.resources[0].name, "运算次数");
    assert!(Uuid::parse_str(server.id.as_deref().unwrap()).is_ok());
    assert_eq!(server.version.as_deref(), Some("1.0.0"));
    let mut previous = serde_json::to_value(&server).unwrap();
    previous.as_object_mut().unwrap().remove("id");
    previous.as_object_mut().unwrap().remove("version");
    assert_eq!(previous["resources"][0]["mimeType"], "application/json");
    previous["resources"][0]
        .as_object_mut()
        .unwrap()
        .remove("mimeType");
    let prior: Server = serde_json::from_value(previous).unwrap();
    assert_eq!(prior.id, None);
    assert_eq!(prior.version, None);
    assert_eq!(prior.resources[0].mime_type, None);
    let preview = read_preview(&prior, "math://stats".into(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(preview.mime_type.as_deref(), Some("application/json"));
    assert!(!preview.is_binary);
    assert_eq!(
        serde_json::from_str::<Value>(&preview.text).unwrap()["calls"],
        0
    );
    let mut updates = Vec::new();
    let result = call(
        std::slice::from_ref(&server),
        &gcd(&server, 0.08),
        true,
        CancellationToken::new(),
        |s| updates.push(s),
    )
    .await
    .unwrap();
    assert_eq!(result, "36");
    assert_eq!(updates, vec!["1/2 求公约数"]);
}

#[tokio::test]
async fn streamable_http_reject_before_dispatch_then_approve_once() {
    let (mut process, server) = http_server().await;
    let tool = gcd(&server, 0.03);
    let servers = std::slice::from_ref(&server);
    assert!(
        call(servers, &tool, false, CancellationToken::new(), |_| {})
            .await
            .unwrap_err()
            .contains("拒绝")
    );
    let mut invalid = tool.clone();
    invalid.arguments = json!("{}");
    assert!(
        call(servers, &invalid, true, CancellationToken::new(), |_| {})
            .await
            .is_err()
    );
    let mut disabled = server.clone();
    disabled.tools[0].enabled = false;
    assert!(
        call(&[disabled], &tool, true, CancellationToken::new(), |_| {})
            .await
            .is_err()
    );
    assert_eq!(counters(&server).await["calls"], 0);
    let mut updates = Vec::new();
    assert_eq!(
        call(servers, &tool, true, CancellationToken::new(), |s| updates
            .push(s))
        .await
        .unwrap(),
        "36"
    );
    assert_eq!(updates, vec!["1/2 求公约数"]);
    assert_eq!(
        counters(&server).await,
        json!({"calls":1,"completed":1,"cancelled":0})
    );
    process.kill().await.unwrap();
}

#[tokio::test]
async fn streamable_http_sends_cancel_on_stop_and_explicit_timeout_then_recovers() {
    let (mut process, server) = http_server().await;
    let stop = CancellationToken::new();
    let slow = gcd(&server, 5.0);
    let stopped = call(
        std::slice::from_ref(&server),
        &slow,
        true,
        stop.clone(),
        |_| stop.cancel(),
    )
    .await
    .unwrap_err();
    assert!(stopped.contains("取消"));
    assert_eq!(counters(&server).await["cancelled"], 1);
    let mut deadline = server.clone();
    deadline.config.timeout_secs = 1;
    let start = std::time::Instant::now();
    let expired = call_outcome(
        std::slice::from_ref(&deadline),
        &slow,
        true,
        CancellationToken::new(),
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&expired, CallError::Uncertain(reason) if reason.contains("超时")),
        "{expired}"
    );
    assert!(start.elapsed() >= Duration::from_secs(1) && start.elapsed() < Duration::from_secs(3));
    assert_eq!(counters(&server).await["cancelled"], 2);
    assert_eq!(
        call(
            std::slice::from_ref(&server),
            &gcd(&server, 0.),
            true,
            CancellationToken::new(),
            |_| {}
        )
        .await
        .unwrap(),
        "36"
    );
    assert_eq!(
        counters(&server).await,
        json!({"calls":3,"completed":1,"cancelled":2})
    );
    process.kill().await.unwrap();
}

#[tokio::test]
async fn cancellation_before_approval_dispatch_does_not_open_transport() {
    let (mut process, server) = http_server().await;
    let stop = CancellationToken::new();
    stop.cancel();
    let result = call_outcome(
        std::slice::from_ref(&server),
        &gcd(&server, 0.),
        true,
        stop,
        |_| {},
    )
    .await;
    assert!(matches!(result, Err(CallError::Cancelled(_))));
    assert_eq!(counters(&server).await["calls"], 0);
    process.kill().await.unwrap();
}

#[tokio::test]
async fn negotiated_version_and_session_are_used_until_delete() {
    let (mut process, server) = http_server().await;
    let mut strict = server.config.clone();
    let Endpoint::Http { url } = &mut strict.endpoint else {
        unreachable!()
    };
    url.push_str("/session");
    let strict = discover(strict, CancellationToken::new()).await.unwrap();
    assert_eq!(
        call(
            std::slice::from_ref(&strict),
            &gcd(&strict, 0.05),
            true,
            CancellationToken::new(),
            |_| {}
        )
        .await
        .unwrap(),
        "36"
    );
    assert_eq!(counters(&strict).await["completed"], 1);
    let counts = counters(&server).await;
    assert_eq!(counts["opened"], 3);
    assert_eq!(counts["closed"], 3);
    process.kill().await.unwrap();
}

#[tokio::test]
async fn failed_handshake_releases_existing_session() {
    let (mut process, server) = http_server().await;
    let mut config = server.config.clone();
    let Endpoint::Http { url } = &mut config.endpoint else {
        unreachable!()
    };
    url.push_str("/reject/session");
    assert!(discover(config, CancellationToken::new()).await.is_err());
    let counts = counters(&server).await;
    assert_eq!(counts["opened"], 1);
    assert_eq!(counts["closed"], 1);
    process.kill().await.unwrap();
}

#[tokio::test]
async fn resource_timeout_notifies_server_and_next_read_works() {
    let (mut process, server) = http_server().await;
    let mut slow = server.clone();
    let Endpoint::Http { url } = &mut slow.config.endpoint else {
        unreachable!()
    };
    url.push_str("/slow-read");
    slow.config.timeout_secs = 1;
    let error = read(&slow, "math://stats".into(), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.contains("超时"));
    let counts = counters(&server).await;
    assert_eq!(counts["cancelled"], 1);
    assert_eq!(counts["reading"], 0);
    process.kill().await.unwrap();
}

#[tokio::test]
async fn json_http_cancel_reaches_service_before_tool_response() {
    let (mut process, mut server) = http_server().await;
    let Endpoint::Http { url } = &mut server.config.endpoint else {
        unreachable!()
    };
    url.push_str("/json");
    let stop = CancellationToken::new();
    let slow = gcd(&server, 4.);
    let (result, ()) = tokio::join!(
        call_outcome(
            std::slice::from_ref(&server),
            &slow,
            true,
            stop.clone(),
            |_| {}
        ),
        async {
            timeout(Duration::from_secs(2), async {
                while counters(&server).await["calls"] == 0 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            stop.cancel();
        }
    );
    assert!(matches!(result, Err(CallError::Uncertain(_))));
    assert_eq!(
        counters(&server).await,
        json!({"calls":1,"completed":0,"cancelled":1})
    );
    process.kill().await.unwrap();
}

#[tokio::test]
async fn persisted_permissions_survive_restart_and_cancel_is_per_answer() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context")
        .join(format!("mcp-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let mut server = discover(
        config(Endpoint::Stdio {
            registry_url: None,
            command: "/usr/bin/python3".into(),
            args: vec!["-B".into(), SERVICE.into()],
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    server.tools[0].enabled = false;
    save(&dir, std::slice::from_ref(&server)).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(dir.join("mcp.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(tools(&load(&dir).unwrap()).is_empty());
    server.tools[0].enabled = true;
    let slow = gcd(&server, 5.0);
    let fast = gcd(&server, 0.2);
    save(&dir, std::slice::from_ref(&server)).unwrap();
    assert!(save(&dir, &[server.clone(), server]).is_err());
    let list = load(&dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let stop = CancellationToken::new();
    let (cancelled, result) = tokio::join!(
        call(&list, &slow, true, stop.clone(), |_| stop.cancel()),
        call(&list, &fast, true, CancellationToken::new(), |_| {}),
    );
    assert!(cancelled.unwrap_err().contains("取消"));
    assert_eq!(result.unwrap(), "36");
}

#[test]
fn credentials_are_not_accepted_as_public_config_or_echoed_in_errors() {
    for arg in [
        "--api-key=sample-value",
        "Authorization: Bearer sample-value",
        "https://user:sample-value@127.0.0.1/",
        "--access_token=sample-value",
    ] {
        let input = config(Endpoint::Stdio {
            registry_url: None,
            command: "/usr/bin/python3".into(),
            args: vec!["-B".into(), SERVICE.into(), arg.into()],
        });
        assert!(!input.validate().unwrap_err().contains("sample-value"));
    }
    for url in [
        "http://user:sample-value@127.0.0.1/",
        "https://127.0.0.1/?token=sample-value",
    ] {
        let input = config(Endpoint::Http { url: url.into() });
        assert!(!input.validate().unwrap_err().contains("sample-value"));
    }
}

#[tokio::test]
async fn resource_only_stdio_does_not_inherit_host_environment_or_leave_child_running() {
    let script = r#"
import json, os, sys
assert not any(k in os.environ for k in ["CARGO_HOME", "RS_ROOT", "SHELL"])
for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    if req["method"] == "initialize":
        result = {"protocolVersion": "2025-03-26", "serverInfo": {"name":"proc","version":"1"},
                  "capabilities":{"resources":{}}}
    elif req["method"] == "resources/list":
        result = {"resources":[{"name":"process","uri":"test://process"}]}
    elif req["method"] == "resources/read":
        result = {"contents":[{"uri":"test://process","text":str(os.getpid())}]}
    else:
        raise SystemExit(1)
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result}), flush=True)
"#;
    let server = discover(
        config(Endpoint::Stdio {
            registry_url: None,
            command: "/usr/bin/python3".into(),
            args: vec!["-B".into(), "-c".into(), script.into()],
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(server.tools.is_empty());
    let pid = read(&server, "test://process".into(), CancellationToken::new())
        .await
        .unwrap();
    assert!(pid.parse::<u32>().is_ok());
    let status = Command::new("/bin/ps")
        .args(["-p", &pid, "-o", "pid="])
        .output()
        .await
        .unwrap();
    assert!(status.stdout.is_empty());
}

#[tokio::test]
async fn prompt_arguments_and_resource_templates_use_actual_stdio_catalog() {
    let service = r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request: continue
    method = request["method"]
    if method == "initialize":
        result = {"protocolVersion": "2025-03-26", "serverInfo": {"name":"math","version":"2"},
                  "instructions":"使用整数", "capabilities":{"prompts":{}, "resources":{}}}
    elif method == "resources/list":
        result = {"resources":[]}
    elif method == "resources/templates/list":
        result = {"resourceTemplates":[{"name":"整数","uriTemplate":"math://number/{n}","mimeType":"text/plain"}]}
    elif method == "prompts/list":
        result = {"prompts":[{"name":"square","arguments":[{"name":"n","required":True}]}]}
    elif method == "prompts/get":
        assert request["params"]["name"] == "square"
        value = int(request["params"]["arguments"]["n"])
        result = {"messages":[{"role":"user","content":{"type":"text","text":f"求 {value} 的平方。"}}]}
    else: raise SystemExit(1)
    print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":result}),flush=True)
"#;
    let mut server = discover(
        config(Endpoint::Stdio {
            registry_url: None,
            command: "/usr/bin/python3".into(),
            args: vec!["-B".into(), "-c".into(), service.into()],
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(server.instructions.as_deref(), Some("使用整数"));
    let prompts = catalog_query(&server, CatalogQuery::Prompts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(prompts[0]["arguments"][0]["required"], true);
    let templates = catalog_query(&server, CatalogQuery::Templates, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(templates[0]["uriTemplate"], "math://number/{n}");
    let request =
        serde_json::from_value(json!({"kind":"prompt","name":"square","args":{"n":"12"}})).unwrap();
    let prompt = catalog_query(&server, request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(prompt["messages"][0]["content"]["text"], "求 12 的平方。");
    server.enabled = false;
    assert!(
        catalog_query(&server, CatalogQuery::Prompts, CancellationToken::new())
            .await
            .unwrap_err()
            .contains("停用")
    );
}

#[tokio::test]
async fn explicit_consent_is_scoped_to_the_exact_server_and_tool_definition() {
    let (mut process, mut server) = http_server().await;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context")
        .join(format!("mcp-permissions-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let alias = server.tools[0].alias.clone();
    save(&dir, &[server.clone()]).unwrap();
    assert!(!load(&dir).unwrap()[0].tools[0].allows_automatic());
    server.tools[0].auto_approve = true;
    assert!(save(&dir, &[server.clone()]).is_err());
    assert!(save_permissions(&dir, &[server.clone()], Some("stale")).is_err());
    save_permissions(&dir, &[server.clone()], Some(&alias)).unwrap();
    server.config.name = "公开算术".into();
    save(&dir, &[server.clone()]).unwrap();
    assert!(load(&dir).unwrap()[0].tools[0].allows_automatic());
    for field in ["url", "description", "schema", "rules", "id", "enabled"] {
        let mut changed = server.clone();
        match field {
            "url" => {
                if let Endpoint::Http { url } = &mut changed.config.endpoint {
                    url.push_str("/other")
                }
            }
            "description" => changed.tools[0].description.push_str("（有变更）"),
            "schema" => changed.tools[0].parameters["required"] = json!(["a", "b", "delay"]),
            "rules" => changed.tools[0].policy = None,
            "id" => changed.id = Some(Uuid::new_v4().to_string()),
            _ => changed.enabled = false,
        }
        assert!(save(&dir, &[changed]).is_err(), "{field}");
    }
    let mut unexpected = server.clone();
    unexpected.tools[0].policy = Some(json!({"annotations":{"readOnlyHint":true}}));
    let result = call(
        &[unexpected],
        &gcd(&server, 0.),
        true,
        CancellationToken::new(),
        |_| {},
    )
    .await;
    assert!(result.unwrap_err().contains("工具已变更"));
    let blocked = call_checked(
        std::slice::from_ref(&server),
        &gcd(&server, 0.),
        CancellationToken::new(),
        |_, _| Err("已撤销".into()),
        |_| {},
    )
    .await;
    assert!(matches!(blocked, Err(CallError::Failed(reason)) if reason=="已撤销"));
    assert_eq!(counters(&server).await["calls"], 0);
    assert_eq!(
        call(
            &load(&dir).unwrap(),
            &gcd(&server, 0.),
            true,
            CancellationToken::new(),
            |_| {}
        )
        .await
        .unwrap(),
        "36"
    );
    assert_eq!(counters(&server).await["calls"], 1);
    server.tools[0].auto_approve = false;
    save(&dir, &[server]).unwrap();
    assert!(!load(&dir).unwrap()[0].tools[0].allows_automatic());
    process.kill().await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn configured_values_reach_only_the_selected_http_or_stdio_session() {
    let (mut child, url) = loopback_service(&[SERVICE, "--http", "--check-headers"]).await;
    let remote = config(Endpoint::Http { url });
    let session = Session::connect(
        &remote,
        credentials::Values::from([("X-Example".into(), "public example".into())]),
    )
    .await
    .unwrap();
    assert!(!visible_tools(&session.client).await.unwrap().is_empty());
    session.close().await;
    assert!(
        Session::open(&remote, &CancellationToken::new())
            .await
            .is_err()
    );
    child.kill().await.unwrap();

    let local=config(Endpoint::Stdio{registry_url:None,command:"/usr/bin/python3".into(),args:vec!["-B".into(),"-c".into(),
        "import os,runpy,sys;assert os.environ.get('EXAMPLE')=='数学';runpy.run_path(sys.argv[1],run_name='__main__')".into(),SERVICE.into()]});
    let session = Session::connect(
        &local,
        credentials::Values::from([("EXAMPLE".into(), "数学".into())]),
    )
    .await
    .unwrap();
    assert!(!visible_tools(&session.client).await.unwrap().is_empty());
    session.close().await;
}
