use super::*;

#[test]
fn reject_unsupported_saved_files_even_when_model_flags_are_enabled() {
    let mut model = ModelConfig {
        name: "并排模型".into(),
        vision: true,
        pdf: true,
        ..Default::default()
    };
    let mut files = [
        Attachment {
            name: "题面".into(),
            mime: "text/plain".into(),
            data: "题目".into(),
        },
        Attachment {
            name: "原图".into(),
            mime: "application/pdf".into(),
            data: sample(""),
        },
    ];
    assert!(validate_model(&model, &files).is_ok());
    for protocol in [Protocol::DeepSeek, Protocol::Xai] {
        model.protocol = protocol;
        let error = validate_model(&model, &files).unwrap_err();
        assert!(error.contains("原图") && error.contains("并排模型") && error.contains("PDF"));
    }
    files[1].mime = "image/gif".into();
    assert!(validate_model(&model, &files).unwrap_err().contains("GIF"));
    model.protocol = Protocol::Anthropic;
    assert!(validate_model(&model, &files).is_ok());
    model.vision = false;
    assert!(validate_model(&model, &files).unwrap_err().contains("图片"));
    files[1].mime = "application/zip".into();
    assert!(validate_model(&model, &files).is_err());
}

fn sample(content: &str) -> String {
    let stream = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents [] >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &stream,
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut table = String::from("xref\n0 7\n0000000000 65535 f \n");
    for (i, obj) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    let offset = pdf.len();
    pdf.push_str(&format!(
        "{table}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    ));
    STANDARD.encode(pdf)
}

#[test]
fn reads_actual_text_over_ambiguous_display_glyph_and_reports_blank_pages() {
    let source =
        sample("/Span << /ActualText <FEFFFF1A> >> BDC BT /F1 16 Tf 72 720 Td ($) Tj ET EMC");
    let result = read_pdf(&source, true).unwrap();
    assert_eq!(result.text.trim(), "：");
    assert_eq!(result.skipped, 1);
}

#[test]
fn extracted_pdf_is_only_text_on_all_routes_despite_pdf_filename() {
    use crate::model::{Request, Turn};
    let source = sample("BT /F1 16 Tf 72 720 Td (120 permutations) Tj ET");
    let extracted = read_pdf(&source, true).unwrap();
    let mut request = Request {
        turns: vec![Turn {
            text: "核对".into(),
            attachments: vec![Attachment {
                name: "原题.pdf".into(),
                mime: "text/plain".into(),
                data: extracted.text,
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    for protocol in [
        Protocol::Chat,
        Protocol::OpenRouter,
        Protocol::DeepSeek,
        Protocol::Responses,
        Protocol::Anthropic,
        Protocol::Xai,
    ] {
        request.model.protocol = protocol;
        let (wire, field, kind) = match protocol {
            Protocol::Responses => (crate::responses::build(&request, ""), "input", "input_text"),
            Protocol::Xai => (crate::xai::build(&request, ""), "input", "input_text"),
            Protocol::Anthropic => (crate::anthropic::build(&request, ""), "messages", "text"),
            _ => (crate::chat::build(&request, ""), "messages", "text"),
        };
        let parts = &wire.unwrap().body[field][0]["content"];
        assert_eq!(parts.as_array().unwrap().len(), 2);
        assert_eq!(parts[0]["text"], "核对");
        assert_eq!(parts[1]["type"], kind);
        assert_eq!(
            parts[1]["text"].as_str().unwrap().trim_end(),
            "原题.pdf\n120 permutations"
        );
    }
}

#[test]
fn image_only_pages_require_native_delivery_and_invalid_documents_fail() {
    let blank = sample("");
    assert!(read_pdf(&blank, false).is_ok());
    assert!(read_pdf(&blank, true).err().unwrap().contains("OCR"));
    assert!(read_pdf(&STANDARD.encode("%PDF-1.4\n"), false).is_err());
}
