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
            layout: None,
            name: "题面".into(),
            mime: "text/plain".into(),
            data: "题目".into(),
        },
        Attachment {
            layout: None,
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
                layout: None,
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

fn document(format: LayoutFormat, pages: usize, content: Vec<String>) -> Attachment {
    Attachment {
        name: "方格.docx".into(),
        mime: DOCX_MIME.into(),
        data: STANDARD.encode(include_bytes!("../../../tests/compare/fixtures/04.docx")),
        layout: Some(DocumentLayout {
            format,
            pages,
            content,
        }),
    }
}

#[test]
fn word_layout_keeps_the_original_and_sends_only_the_selected_pages() {
    use crate::model::{Message, Request, Role};
    use crate::store::Store;
    let pdf = sample("BT /F1 12 Tf 72 720 Td (120 permutations) Tj ET");
    let png = STANDARD.encode(include_bytes!("../../../../build/icons/128x128.png"));
    let files = vec![
        document(LayoutFormat::Pdf, 2, vec![pdf.clone()]),
        document(LayoutFormat::Images, 2, vec![png.clone(), png.clone()]),
    ];
    let db = Store::open(std::path::Path::new(":memory:")).unwrap();
    let question = Message {
        id: "q".into(),
        topic_id: "default".into(),
        attachments: files.clone(),
        ..Default::default()
    };
    let answer = Message {
        id: "a".into(),
        parent_id: Some("q".into()),
        topic_id: "default".into(),
        role: Role::Assistant,
        ..Default::default()
    };
    db.begin(Some(&question), &[answer]).unwrap();
    let model = ModelConfig {
        protocol: Protocol::OpenRouter,
        vision: true,
        pdf: true,
        ..Default::default()
    };
    let turns = db.history("q", &model).unwrap();
    let projected = &turns[0].attachments;
    assert_eq!(
        projected
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["方格.pdf", "方格-1.png", "方格-2.png"]
    );
    assert!(projected.iter().all(|a| a.layout.is_none()));
    assert_eq!(db.file_attachment("q", 0).unwrap(), Some(files[0].clone()));
    assert_eq!(db.file_attachment("q", 1).unwrap(), Some(files[1].clone()));
    let mut req = Request {
        model,
        turns,
        ..Default::default()
    };
    let wire = crate::chat::build(&req, "").unwrap().body;
    let parts = &wire["messages"][0]["content"];
    assert_eq!(
        parts[0]["file"]["file_data"],
        format!("data:application/pdf;base64,{pdf}")
    );
    assert_eq!(
        parts[1]["image_url"]["url"],
        format!("data:image/png;base64,{png}")
    );
    assert_eq!(parts[2]["image_url"]["url"], parts[1]["image_url"]["url"]);
    assert!(!wire.to_string().contains(&files[0].data));
    req.model.pdf = false;
    assert!(crate::chat::build(&req, "").is_err());
    req.model.pdf = true;
    req.model.vision = false;
    assert!(crate::chat::build(&req, "").is_err());
}

#[test]
fn word_layout_rejects_invalid_binary_or_inconsistent_page_counts() {
    let invalid = STANDARD.encode(b"incomplete");
    for file in [
        document(LayoutFormat::Images, 1, vec![invalid.clone()]),
        document(LayoutFormat::Images, 2, vec![invalid.clone()]),
        document(LayoutFormat::Pdf, 1, vec![invalid]),
        document(LayoutFormat::Pdf, 1, vec![sample("")]),
        document(LayoutFormat::Pdf, 0, Vec::new()),
        document(LayoutFormat::Images, 101, Vec::new()),
    ] {
        assert!(model_files(&[file]).is_err());
    }
    let mut wrong = document(LayoutFormat::Pdf, 2, vec![sample("")]);
    wrong.mime = "text/plain".into();
    assert!(model_files(&[wrong]).is_err());
}
