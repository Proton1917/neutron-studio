mod archive;

use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::Instant,
};
use tauri::{
    AppHandle, Emitter, Url, WebviewWindow,
    http::{Request, Response},
    ipc::{InvokeBody, Request as IpcRequest},
};
use uuid::Uuid;

static URLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STAGED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
static PAGES: LazyLock<Mutex<HashMap<String, (Instant, String)>>> = LazyLock::new(Default::default);

fn main_only(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("请从主窗口打开。".into());
    }
    Ok(())
}

pub fn attach(app: &AppHandle) {
    let app = app.clone();
    neutron_core::mcp::interaction::attach(move |name, data| {
        app.emit_to("main", name, data).is_ok()
    });
}

pub fn opened(app: &AppHandle, urls: &[Url]) {
    let mut queue = URLS.lock().unwrap();
    for url in urls {
        if queue.len() < 16
            && url.as_str().len() <= 128 * 1024
            && url.scheme() == "neutron-rs"
            && url.host_str() == Some("mcp")
            && url.path() == "/install"
        {
            queue.push(url.to_string());
        }
    }
    if !queue.is_empty() {
        drop(queue);
        let _ = app.emit_to("main", "mcp-install-available", ());
    }
}

#[tauri::command]
pub fn mcp_protocol_drain(window: WebviewWindow) -> Result<Vec<String>, String> {
    main_only(&window)?;
    Ok(std::mem::take(&mut *URLS.lock().unwrap()))
}

#[tauri::command]
pub fn mcp_interaction_respond(
    window: WebviewWindow,
    request_id: String,
    decision: String,
    value: Option<Value>,
) -> Result<bool, String> {
    main_only(&window)?;
    Ok(neutron_core::mcp::interaction::respond(
        &request_id,
        decision,
        value.unwrap_or(Value::Null),
    ))
}

fn package_root(app: &AppHandle) -> Result<PathBuf, String> {
    let directory = crate::data_dir(app)?.join("mcp-packages");
    fs::create_dir_all(&directory).map_err(|_| "无法创建扩展目录。")?;
    if directory.canonicalize().ok().as_ref() != Some(&directory) {
        return Err("扩展目录不能经过链接。".into());
    }
    Ok(directory)
}

#[tauri::command]
pub async fn mcp_package_import(
    app: AppHandle,
    window: WebviewWindow,
    request: IpcRequest<'_>,
) -> Result<Value, String> {
    main_only(&window)?;
    let InvokeBody::Raw(buffer) = request.body() else {
        return Err("需要扩展包原始文件。".into());
    };
    let install = match request
        .headers()
        .get("x-rs-mcp-action")
        .and_then(|s| s.to_str().ok())
    {
        Some("preview") => false,
        Some("install") => true,
        _ => return Err("请选择预览或确认导入。".into()),
    };
    let bytes = buffer.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !install {
            return archive::process(&bytes, None).map_err(str::to_owned);
        }
        let id = Uuid::new_v4().to_string();
        let dir = package_root(&app)?.join(&id);
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "无法创建独立扩展目录。")?;
        if let Err(error) = archive::process(&bytes, Some(&dir)) {
            let _ = fs::remove_dir_all(dir);
            return Err(error.to_owned());
        }
        STAGED.lock().unwrap().insert(id.clone());
        Ok(json!({"id":id,"extractDir":dir}))
    })
    .await
    .map_err(|_| "扩展包读取中断。")?
}

#[tauri::command]
pub fn mcp_package_discard(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    keep: bool,
) -> Result<(), String> {
    main_only(&window)?;
    if !STAGED.lock().unwrap().remove(&id) {
        return Err("临时扩展已处理。".into());
    }
    if !keep {
        fs::remove_dir_all(package_root(&app)?.join(id)).map_err(|_| "未能清理本次导入。")?;
    }
    Ok(())
}

#[tauri::command]
pub fn mcp_app_publish(window: WebviewWindow, html: String) -> Result<String, String> {
    main_only(&window)?;
    if html.len() > 2 * 1024 * 1024 {
        return Err("MCP 应用文档过大。".into());
    }
    let id = Uuid::new_v4().to_string();
    let mut pages = PAGES.lock().unwrap();
    pages.retain(|_, (start, _)| start.elapsed().as_secs() < 60);
    if pages.len() >= 16 {
        return Err("待显示的 MCP 应用过多。".into());
    }
    pages.insert(id.clone(), (Instant::now(), html));
    Ok(id)
}

#[tauri::command]
pub fn mcp_app_close(window: WebviewWindow, id: String) -> Result<(), String> {
    main_only(&window)?;
    PAGES.lock().unwrap().remove(&id);
    Ok(())
}

// Wry passes subframe navigations through the same guard as the main document.
pub fn allows_frame(label: &str, url: &Url) -> bool {
    let Some(id) = url.path().strip_prefix('/') else {
        return false;
    };
    label == "main"
        && url.as_str() == format!("rsmcp://localhost/{id}")
        && PAGES
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|(start, _)| start.elapsed().as_secs() < 60)
}

const POLICY: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; form-action 'none'; frame-src 'none'; base-uri 'none'; object-src 'none'; worker-src 'none'";

fn document(label: &str, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let uri = request.uri();
    let allowed = label == "main"
        && request.method() == "GET"
        && uri.scheme_str() == Some("rsmcp")
        && uri.authority().is_some_and(|a| a.as_str() == "localhost")
        && uri.query().is_none()
        && request
            .headers()
            .get("sec-fetch-dest")
            .is_none_or(|v| v == "iframe");
    let page = allowed
        .then(|| PAGES.lock().unwrap().remove(&uri.path()[1..]))
        .flatten()
        .filter(|(start, _)| start.elapsed().as_secs() < 60);
    // A sandboxed child can parse its own resource. A top-level or Tauri-injected context never can.
    let body=page.map(|(_,html)|{
        use base64::{Engine,engine::general_purpose::STANDARD};
        format!(r#"<!doctype html><meta charset="utf-8"><script>if(self!==top&&parent===top&&!('__TAURI_INTERNALS__' in self))document.write(new TextDecoder().decode(Uint8Array.from(atob('{}'),c=>c.charCodeAt(0))))</script>"#,STANDARD.encode(html)).into_bytes()
    });
    Response::builder()
        .status(if body.is_some() { 200 } else { 204 })
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Referrer-Policy", "no-referrer")
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", POLICY)
        .body(body.unwrap_or_default())
        .unwrap()
}

pub fn app_document(
    context: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    document(context.webview_label(), request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_single_use_scoped_and_inert_in_main_frame() {
        let key = Uuid::new_v4().to_string();
        let uri = format!("rsmcp://localhost/{key}");
        let url = Url::parse(&uri).unwrap();
        let get = |dest: &str| {
            Request::get(&uri)
                .header("sec-fetch-dest", dest)
                .body(Vec::new())
                .unwrap()
        };
        assert!(!allows_frame("main", &url));
        PAGES
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), "<div>测试</div>".into()));
        assert!(allows_frame("main", &url));
        assert!(!allows_frame("quick", &url));
        assert!(!allows_frame(
            "main",
            &Url::parse(&(uri.clone() + "?x")).unwrap()
        ));
        assert_eq!(document("main", get("document")).status(), 204);
        assert_eq!(document("quick", get("iframe")).status(), 204);
        let response = document("main", get("iframe"));
        assert_eq!(response.status(), 200);
        let csp = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(
            csp.contains("connect-src 'none'")
                && csp.contains("sandbox allow-scripts;")
                && !csp.contains("allow-same-origin")
        );
        let body = std::str::from_utf8(response.body()).unwrap();
        assert!(body.contains("self!==top") && !body.contains("<div>测试</div>"));
        assert_eq!(document("main", get("iframe")).status(), 204);
        assert!(!allows_frame("main", &url));
    }
}
