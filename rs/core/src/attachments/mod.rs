mod docx;
pub use docx::{DOCX_MIME, read_docx};

use crate::model::{Attachment, ModelConfig, Protocol};
use base64::{Engine, engine::general_purpose::STANDARD};
use objc2::{AnyThread, rc::autoreleasepool};
use objc2_foundation::NSData;
use objc2_pdf_kit::PDFDocument;
use serde::Serialize;

pub const MAX_ATTACHMENT_BYTES: usize = 100 * 1024 * 1024;
const MAX_EXTRACTED_TEXT: usize = 16 * 1024 * 1024;

/// Validate all destinations before committing a question, including edits with saved files.
pub fn validate_model(model: &ModelConfig, files: &[Attachment]) -> Result<(), String> {
    for file in files {
        let reason = match file.mime.as_str() {
            mime if mime.starts_with("text/")
                || matches!(mime, "application/json" | "application/xml") =>
            {
                continue;
            }
            "application/pdf" => {
                if model.pdf && !matches!(model.protocol, Protocol::DeepSeek | Protocol::Xai) {
                    continue;
                }
                "不支持 PDF 原件，请提取文字或更换模型"
            }
            "image/gif" if model.protocol == Protocol::Xai => {
                "xAI 不支持 GIF 图片，请改用 PNG、JPEG 或 WebP"
            }
            "image/jpeg" | "image/png" | "image/webp" | "image/gif" => {
                if model.vision {
                    continue;
                }
                "不支持图片，请更换模型或移除图片"
            }
            _ => "不支持此附件格式",
        };
        let name = if model.name.is_empty() {
            &model.model
        } else {
            &model.name
        };
        return Err(format!("无法向{name}发送附件「{}」。{reason}。", file.name));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct PdfResult {
    pub text: String,
    pub skipped: usize,
}

pub fn read_pdf(data: &str, extract: bool) -> Result<PdfResult, String> {
    let bytes = STANDARD.decode(data).map_err(|_| "PDF 数据不完整。")?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err("PDF 不能超过 100 MiB。".into());
    }
    autoreleasepool(|_| {
        let source = NSData::with_bytes(&bytes);
        // SAFETY: Each document stays on the creating worker, with a copied immutable data source.
        let doc = unsafe { PDFDocument::initWithData(PDFDocument::alloc(), &source) }
            .ok_or("无法解析 PDF，请检查文件是否完整。")?;
        if unsafe { doc.isLocked() } {
            return Err("PDF 受密码保护，请先解锁。".into());
        }
        let count = unsafe { doc.pageCount() };
        if count == 0 {
            return Err("PDF 没有可读取的页面。".into());
        }
        let mut result = PdfResult {
            text: String::new(),
            skipped: 0,
        };
        if !extract {
            return Ok(result);
        }
        if !unsafe { doc.allowsCopying() } {
            return Err("此 PDF 限制复制，无法提取文字。".into());
        }
        for index in 0..count {
            // SAFETY: The unmodified document owns these pages and index is in range.
            let text = autoreleasepool(|_| unsafe {
                let page = doc.pageAtIndex(index)?;
                Some(page.string().map(|s| s.to_string()).unwrap_or_default())
            })
            .ok_or_else(|| format!("无法读取 PDF 第 {} 页。", index + 1))?;
            if text.trim().is_empty() {
                result.skipped += 1;
            }
            if index > 0 {
                result.text.push_str("\n\n");
            }
            if result.text.len() + text.len() > MAX_EXTRACTED_TEXT {
                return Err("提取的文字超过 16 MiB，请拆分 PDF。".into());
            }
            result.text.push_str(&text);
        }
        if result.skipped == count {
            return Err("未提取到文字。扫描件需要 OCR，请改用支持 PDF 原件的模型。".into());
        }
        Ok(result)
    })
}

/// Preserve the stored document but count and send only its plain text.
pub(crate) fn model_files(
    files: &[Attachment],
) -> Result<std::borrow::Cow<'_, [Attachment]>, String> {
    if !files.iter().any(|file| file.mime == DOCX_MIME) {
        return Ok(std::borrow::Cow::Borrowed(files));
    }
    let mut prepared = Vec::with_capacity(files.len());
    for file in files {
        prepared.push(if file.mime == DOCX_MIME {
            Attachment {
                name: file.name.clone(),
                mime: "text/plain".into(),
                data: read_docx(&file.data, true)
                    .map_err(|reason| format!("无法读取附件「{}」。{reason}", file.name))?,
            }
        } else {
            file.clone()
        });
    }
    Ok(std::borrow::Cow::Owned(prepared))
}

#[cfg(test)]
mod tests;
