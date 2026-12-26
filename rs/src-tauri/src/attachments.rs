use neutron_core::attachments::{PdfResult, read_pdf};

#[tauri::command]
pub async fn pdf_read(data: String, extract: bool) -> Result<PdfResult, String> {
    tokio::task::spawn_blocking(move || read_pdf(&data, extract))
        .await
        .map_err(|_| "PDF 读取任务意外中断，请重试".to_string())?
}
