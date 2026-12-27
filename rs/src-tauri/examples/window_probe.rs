//! Integration runner for an isolated WKWebView. No listener, inspection port or foreground window.
use block2::RcBlock;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{NSDictionary, NSError};
use objc2_web_kit::WKWebView;
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, WebviewWindow};

fn png(image: &NSImage) -> Option<Vec<u8>> {
    let tiff = image.TIFFRepresentation()?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // The empty AppKit options dictionary takes the default lossless PNG settings.
    unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .map(|data| data.to_vec())
}

fn snapshot(window: &WebviewWindow, file: PathBuf) {
    let (tx, rx) = mpsc::channel();
    window
        .with_webview(move |webview| {
            // Tauri provides the window's own WKWebView on its main thread.
            let view = unsafe { &*webview.inner().cast::<WKWebView>() };
            let block = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
                let result = unsafe { image.as_ref() }.and_then(png);
                let _ = tx.send(result);
            });
            unsafe { view.takeSnapshotWithConfiguration_completionHandler(None, &block) };
        })
        .unwrap();
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Some(bytes)) => {
            match std::fs::File::create_new(file).and_then(|mut dst| dst.write_all(&bytes)) {
                Ok(()) => println!("RESULT snapshot {}", bytes.len()),
                Err(e) => println!("RESULT io {e}"),
            }
        }
        _ => println!("RESULT snapshot-failed"),
    }
}

fn drive(window: WebviewWindow, profile: PathBuf) {
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        if line == ":quit" {
            break;
        }
        if matches!(line.as_str(), ":legacy" | ":files") {
            let action = &line[1..];
            window.app_handle().emit("desktop-action", action).unwrap();
            println!("RESULT {action}");
            continue;
        }
        if let Some(value) = line.strip_prefix(":size ") {
            let sizes: Vec<_> = value
                .split_whitespace()
                .map(|n| n.parse::<u32>().unwrap())
                .collect();
            window
                .set_size(tauri::LogicalSize::new(sizes[0], sizes[1]))
                .unwrap();
            println!("RESULT size");
            continue;
        }
        if let Some(stem) = line.strip_prefix(":capture ") {
            if !stem.is_empty()
                && stem
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                snapshot(&window, profile.join(format!("{stem}.png")));
            } else {
                println!("RESULT invalid filename");
            }
            continue;
        }
        let (tx, rx) = mpsc::channel();
        let js = format!(
            "(()=>{{try{{return ({});}}catch(e){{return {{error:String(e),stack:e.stack}}}}}})()",
            line
        );
        window
            .eval_with_callback(js, move |result| {
                let _ = tx.send(result);
            })
            .unwrap();
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(result) => println!("RESULT {result}"),
            Err(err) => println!("RESULT interrupted {err}"),
        }
    }
    window.app_handle().exit(0);
}

fn main() {
    let start = Instant::now();
    let context = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context")
        .canonicalize()
        .unwrap();
    let profile = PathBuf::from(std::env::var_os("NEUTRON_RS_DATA_DIR").unwrap());
    assert!(profile.is_absolute() && profile.canonicalize().unwrap() == profile);
    assert_eq!(profile.parent(), Some(context.as_path()));
    assert!(
        profile
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("renderer-probe-")
    );
    assert_eq!(std::env::var("NEUTRON_RS_BACKGROUND").unwrap(), "1");
    assert_eq!(
        PathBuf::from(std::env::var_os("HOME").unwrap()),
        profile.join("home")
    );
    let app = neutron_studio_rs::application(false);
    eprintln!("built_us={}", start.elapsed().as_micros());
    app.run(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let window = app.get_webview_window("main").expect("main WKWebView");
        eprintln!("ready_us={}", start.elapsed().as_micros());
        let folder = profile.clone();
        std::thread::spawn(move || drive(window, folder));
    });
}
