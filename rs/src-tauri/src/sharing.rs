use base64::{Engine as _, engine::general_purpose::STANDARD};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};
use serde::Deserialize;
use tauri::WebviewWindow;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CopyData {
    Text {
        text: String,
        html: Option<String>,
        fragment: Option<String>,
    },
    Image {
        png: String,
    },
}

fn formats(data: CopyData) -> Result<Vec<(&'static str, Vec<u8>)>, &'static str> {
    match data {
        CopyData::Image { png } => {
            let bytes = STANDARD.decode(png).map_err(|_| "无法解码图片。")?;
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || bytes.len() < 45 {
                return Err("需要 PNG 格式的图片。");
            }
            Ok(vec![("public.png", bytes)])
        }
        CopyData::Text {
            text,
            html,
            fragment,
        } => {
            let mut values = vec![("public.utf8-plain-text", text.into_bytes())];
            if let Some(html) = html {
                values.push(("public.html", html.into_bytes()));
            }
            if let Some(fragment) = fragment {
                values.push((
                    "com.proton1917.neutronstudio.rs.composer-fragment",
                    fragment.into_bytes(),
                ));
            }
            Ok(values)
        }
    }
}

#[tauri::command]
pub async fn sharing_write(window: WebviewWindow, data: CopyData) -> Result<(), String> {
    if window.label() != "main"
        && !(window.label() == "quick" && matches!(data, CopyData::Text { .. }))
    {
        return Err("只有对话窗口可复制内容。".into());
    }
    let values = formats(data)?;
    let owner = window.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            // WebKit may lose transient activation while an image renders. Never steal focus.
            let result = (|| {
                if !owner.is_focused().unwrap_or(false) {
                    return Err("请在当前对话窗口重试复制。");
                }
                let item = NSPasteboardItem::new();
                for (format, bytes) in values {
                    if !item.setData_forType(&NSData::from_vec(bytes), &NSString::from_str(format))
                    {
                        return Err("无法准备复制内容。");
                    }
                }
                let writer: &ProtocolObject<dyn NSPasteboardWriting> =
                    ProtocolObject::from_ref(&*item);
                let items = NSArray::from_slice(&[writer]);
                let clipboard = NSPasteboard::generalPasteboard();
                clipboard.clearContents();
                if !clipboard.writeObjects(&items) {
                    return Err("写入剪贴板失败。");
                }
                Ok(())
            })();
            let _ = tx.send(result);
        })
        .map_err(|_| "对话窗口已关闭。")?;
    rx.await.map_err(|_| "复制已中断。")?.map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_html_and_fragment_keep_their_distinct_utf8_bytes() {
        let result = formats(CopyData::Text {
            text: "方格\n$x$".into(),
            html: Some("<b>方格</b>".into()),
            fragment: Some(r#"{"version":1}"#.into()),
        })
        .unwrap();
        assert_eq!(
            result[0],
            ("public.utf8-plain-text", "方格\n$x$".as_bytes().to_vec())
        );
        assert_eq!(
            result[1],
            ("public.html", "<b>方格</b>".as_bytes().to_vec())
        );
        assert_eq!(result[2].1, br#"{"version":1}"#);
    }

    #[test]
    fn image_data_is_checked_before_any_native_write() {
        assert!(
            formats(CopyData::Image {
                png: STANDARD.encode(b"not an image")
            })
            .is_err()
        );
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLttAAAAABJRU5ErkJggg==";
        let result = formats(CopyData::Image { png: png.into() }).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, "public.png");
        assert_eq!(&result[0].1[16..24], &[0, 0, 0, 1, 0, 0, 0, 1]);
    }
}
