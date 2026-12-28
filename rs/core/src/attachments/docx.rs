//! Read the main WordprocessingML story without opening relationships or writing ZIP members.
use super::{MAX_ATTACHMENT_BYTES, MAX_EXTRACTED_TEXT};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use quick_xml::{
    NsReader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
    name::ResolveResult,
};
use std::{
    collections::HashSet,
    ffi::{CStr, c_char, c_int, c_void},
    io::Read,
    ptr,
};

pub const DOCX_MIME: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const INVALID: &str = "DOCX 格式无效或文档损坏，请检查原件。";
const ENCRYPTED: &str = "无法读取加密的 Word 文档，请先解锁并另存为 DOCX。";
const UNSAFE: &str = "DOCX 包含不安全的路径、宏、嵌入对象或外部资源。";
const LARGE: &str = "DOCX 解压后过大或结构过于复杂，请拆分文档。";
const DOCUMENT: &str = "word/document.xml";
const TEXT_LIMIT: &str = "提取的文字超过 16 MiB，请拆分 Word 文档。";
const TYPES: &str = "[Content_Types].xml";
const RELS: &str = "_rels/.rels";
type ResultOf<T> = Result<T, &'static str>;

#[link(name = "archive")]
unsafe extern "C" {
    fn archive_read_new() -> *mut c_void;
    fn archive_read_support_format_zip_seekable(a: *mut c_void) -> c_int;
    fn archive_read_open_memory(a: *mut c_void, data: *const u8, size: usize) -> c_int;
    fn archive_read_next_header(a: *mut c_void, entry: *mut *mut c_void) -> c_int;
    fn archive_read_data(a: *mut c_void, data: *mut u8, size: usize) -> isize;
    fn archive_read_free(a: *mut c_void) -> c_int;
    fn archive_entry_pathname_utf8(entry: *mut c_void) -> *const c_char;
    fn archive_entry_filetype(entry: *mut c_void) -> libc::mode_t;
    fn archive_entry_size(entry: *mut c_void) -> i64;
    fn archive_entry_is_encrypted(entry: *mut c_void) -> c_int;
    fn archive_entry_hardlink(entry: *mut c_void) -> *const c_char;
    fn archive_entry_symlink(entry: *mut c_void) -> *const c_char;
}

struct Archive(*mut c_void);
impl Drop for Archive {
    fn drop(&mut self) {
        // SAFETY: This is the unique owner of the allocated reader.
        unsafe {
            archive_read_free(self.0);
        }
    }
}
impl Read for Archive {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // SAFETY: The live reader borrows the ZIP and may write only the supplied buffer.
        let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr(), buf.len()) };
        usize::try_from(n).map_err(|_| std::io::ErrorKind::InvalidData.into())
    }
}

fn package(bytes: &[u8], extract: bool) -> ResultOf<String> {
    if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        return Err("不支持旧版 DOC 或加密文档，请另存为未加密的 DOCX。");
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(INVALID);
    }
    // SAFETY: The reader is dropped before the borrowed ZIP bytes leave scope.
    let mut archive = unsafe {
        let raw = archive_read_new();
        if raw.is_null() {
            return Err(INVALID);
        }
        let archive = Archive(raw);
        if archive_read_support_format_zip_seekable(raw) != 0
            || archive_read_open_memory(raw, bytes.as_ptr(), bytes.len()) != 0
        {
            return Err(INVALID);
        }
        archive
    };
    let mut seen = HashSet::new();
    let mut required = HashSet::from([TYPES, RELS, DOCUMENT]);
    let mut expanded = 0_u64;
    let mut result = String::new();
    loop {
        let mut entry = ptr::null_mut();
        // SAFETY: An entry is owned by the reader until its next header. Copy the UTF-8 name now.
        let (path, kind, size) = unsafe {
            match archive_read_next_header(archive.0, &mut entry) {
                1 => break,
                0 if !entry.is_null() => (),
                _ => return Err(INVALID),
            }
            if archive_entry_is_encrypted(entry) != 0 {
                return Err(ENCRYPTED);
            }
            let name = archive_entry_pathname_utf8(entry);
            if name.is_null()
                || !archive_entry_hardlink(entry).is_null()
                || !archive_entry_symlink(entry).is_null()
            {
                return Err(UNSAFE);
            }
            (
                CStr::from_ptr(name)
                    .to_str()
                    .map_err(|_| INVALID)?
                    .to_owned(),
                archive_entry_filetype(entry),
                u64::try_from(archive_entry_size(entry)).map_err(|_| INVALID)?,
            )
        };
        let name = path.strip_suffix('/').unwrap_or(&path);
        let lower = name.to_ascii_lowercase();
        let relationships = lower.ends_with(".rels");
        if name.len() > 4096
            || name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || name.split('/').any(|p| matches!(p, "" | "." | ".."))
            || lower.contains("vbaproject")
            || lower.starts_with("word/activex/")
            || lower.starts_with("word/embeddings/")
            || !seen.insert(lower)
        {
            return Err(UNSAFE);
        }
        expanded = expanded.checked_add(size).ok_or(LARGE)?;
        if expanded > 512 * 1024 * 1024 || seen.len() > 30_000 {
            return Err(LARGE);
        }
        if kind == libc::S_IFDIR {
            continue;
        }
        if kind != libc::S_IFREG || name != path {
            return Err(UNSAFE);
        }
        if !required.remove(name) && !relationships {
            continue;
        }
        if size > MAX_ATTACHMENT_BYTES as u64 {
            return Err(LARGE);
        }
        let mut xml = Vec::new();
        (&mut archive)
            .take(size + 1)
            .read_to_end(&mut xml)
            .map_err(|_| INVALID)?;
        if xml.len() as u64 != size {
            return Err(INVALID);
        }
        parse(name, &xml, extract, &mut result)?;
    }
    if !required.is_empty() {
        return Err(INVALID);
    }
    Ok(result)
}

const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WORD_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const MATH_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/math";
const TYPE_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn attr(tag: &BytesStart<'_>, key: &str) -> ResultOf<String> {
    match tag.try_get_attribute(key).map_err(|_| INVALID)? {
        Some(value) => value
            .normalized_value(XmlVersion::Implicit1_0)
            .map(|s| s.into_owned())
            .map_err(|_| INVALID),
        None => Ok(String::new()),
    }
}

fn relationship(tag: &BytesStart<'_>) -> ResultOf<bool> {
    let kind = attr(tag, "Type")?;
    let target = attr(tag, "Target")?;
    let external = attr(tag, "TargetMode")?.eq_ignore_ascii_case("external");
    if external
        && kind.ends_with("/hyperlink")
        && (target.starts_with("https://") || target.starts_with("http://"))
    {
        return Ok(false);
    }
    if external
        || target.contains([':', '\\'])
        || target.starts_with("//")
        || matches!(
            kind.rsplit('/').next(),
            Some("oleObject" | "vbaProject" | "control" | "aFChunk")
        )
    {
        return Err(UNSAFE);
    }
    Ok(matches!(
        kind.as_str(),
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
            | "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"
    ) && target.trim_start_matches('/') == DOCUMENT)
}

fn parse(path: &str, bytes: &[u8], extract: bool, out: &mut String) -> ResultOf<()> {
    let raw = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    let mut reader = NsReader::from_str(raw.trim_start_matches('\u{feff}'));
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    let mut root = false;
    let mut found = false;
    let mut body = false;
    let mut capture = false;
    let mut skipped = None;
    let mut visible_text = false;
    loop {
        let (ns, event) = reader.read_resolved_event().map_err(|_| INVALID)?;
        let ns = match ns {
            ResolveResult::Bound(ns) => ns.0,
            ResolveResult::Unbound => "",
            ResolveResult::Unknown(_) => return Err(INVALID),
        };
        let word = matches!(ns, WORD | WORD_STRICT);
        let math = matches!(ns, MATH | MATH_STRICT);
        match event {
            Event::Start(tag) => {
                depth += 1;
                if depth > 256 || tag.attributes_raw().len() > 1024 * 1024 {
                    return Err(LARGE);
                }
                for (i, attr) in tag.attributes().enumerate() {
                    if i >= 256 {
                        return Err(LARGE);
                    }
                    attr.map_err(|_| INVALID)?
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(|_| INVALID)?;
                }
                let local = tag.local_name().into_inner();
                if depth == 1 {
                    if root
                        || !match path {
                            DOCUMENT => word && local == "document",
                            TYPES => ns == TYPE_NS && local == "Types",
                            _ => ns == REL_NS && local == "Relationships",
                        }
                    {
                        return Err(INVALID);
                    }
                    root = true;
                } else if ns == TYPE_NS && depth == 2 && path == TYPES {
                    let content = attr(&tag, "ContentType")?;
                    if content.to_ascii_lowercase().contains("macroenabled")
                        || content.contains("vbaProject")
                    {
                        return Err(UNSAFE);
                    }
                    if local == "Override" && attr(&tag, "PartName")? == "/word/document.xml" {
                        if found
                            || content
                                != "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
                        {
                            return Err(INVALID);
                        }
                        found = true;
                    }
                } else if ns == REL_NS && depth == 2 && local == "Relationship" {
                    if relationship(&tag)? && path == RELS {
                        if found {
                            return Err(INVALID);
                        }
                        found = true;
                    }
                } else if path == DOCUMENT && word && local == "body" {
                    if found || depth != 2 {
                        return Err(INVALID);
                    }
                    body = true;
                    found = true;
                } else if body && skipped.is_none() {
                    if word && matches!(local, "altChunk" | "object") {
                        return Err(UNSAFE);
                    }
                    if word && matches!(local, "del" | "moveFrom") {
                        skipped = Some(depth);
                    }
                    if extract {
                        capture = (word || math) && local == "t";
                        match (word, math, local) {
                            (true, _, "tab") if tag.attributes_raw().trim().is_empty() => {
                                out.push('\t')
                            }
                            (true, _, "br" | "cr") => out.push('\n'),
                            (_, true, "sup") => out.push_str("^("),
                            (_, true, "sub") => out.push_str("_("),
                            (_, true, "num" | "den") => out.push('('),
                            _ => (),
                        }
                    }
                }
            }
            Event::End(tag) => {
                let local = tag.local_name().into_inner();
                if body && skipped.is_none() && extract {
                    match (word, math, local) {
                        (true, _, "p") => out.push('\n'),
                        (true, _, "tc") => {
                            if out.ends_with('\n') {
                                out.pop();
                            }
                            out.push('\t');
                        }
                        (true, _, "tr") => {
                            if out.ends_with('\t') {
                                out.pop();
                            }
                            out.push('\n');
                        }
                        (_, true, "num") => out.push_str(")/"),
                        (_, true, "den" | "sup" | "sub") => out.push(')'),
                        _ => (),
                    }
                }
                if word && local == "body" {
                    body = false;
                }
                if skipped == Some(depth) {
                    skipped = None;
                }
                capture = false;
                depth = depth.checked_sub(1).ok_or(INVALID)?;
            }
            Event::Text(t) if capture => {
                visible_text |= !t.trim().is_empty();
                append(out, &t.xml10_content())?;
            }
            Event::CData(t) if capture => {
                visible_text |= !t.trim().is_empty();
                append(out, &t.xml10_content())?;
            }
            Event::GeneralRef(entity) => {
                if let Some(c) = entity.resolve_char_ref().map_err(|_| INVALID)? {
                    if capture {
                        visible_text |= !c.is_whitespace();
                        out.push(c);
                    }
                } else {
                    let value = resolve_predefined_entity(&entity).ok_or(INVALID)?;
                    if capture {
                        visible_text = true;
                        out.push_str(value);
                    }
                }
            }
            Event::Text(t) if depth == 0 && !t.trim().is_empty() => return Err(INVALID),
            Event::DocType(_) | Event::PI(_) => return Err(UNSAFE),
            Event::Eof => break,
            _ => (),
        }
        if out.len() > MAX_EXTRACTED_TEXT {
            return Err(TEXT_LIMIT);
        }
    }
    if depth != 0 || !root || (!found && matches!(path, DOCUMENT | TYPES | RELS)) {
        return Err(INVALID);
    }
    if path == DOCUMENT && extract {
        if !visible_text {
            return Err("未提取到 Word 正文，纯图片文档需要 OCR。");
        }
        out.truncate(out.trim_end_matches('\n').len());
    }
    Ok(())
}

fn append(out: &mut String, text: &str) -> ResultOf<()> {
    if out.len() + text.len() > MAX_EXTRACTED_TEXT {
        return Err(TEXT_LIMIT);
    }
    out.push_str(text);
    Ok(())
}

pub fn read_docx(data: &str, extract: bool) -> Result<String, String> {
    const TOO_BIG: &str = "DOCX 不能超过 100 MiB。";
    if data.len() > MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
        return Err(TOO_BIG.into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| INVALID)?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(TOO_BIG.into());
    }
    package(&bytes, extract).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../../../tests/compare/fixtures/04.docx");

    #[test]
    fn missing_misnamed_and_unsafe_package_members_are_not_documents() {
        for replacement in [
            "word/Document.xml",
            "Word/document.xml",
            "word/vbaProject.x",
            "../x/document.xml",
        ] {
            let mut zip = SAMPLE.to_vec();
            assert_eq!(replacement.len(), DOCUMENT.len());
            for i in 0..=zip.len() - DOCUMENT.len() {
                if &zip[i..i + DOCUMENT.len()] == DOCUMENT.as_bytes() {
                    zip[i..i + DOCUMENT.len()].copy_from_slice(replacement.as_bytes());
                }
            }
            assert!(
                read_docx(&STANDARD.encode(zip), false).is_err(),
                "{replacement}"
            );
        }
        for invalid in [
            &SAMPLE[..SAMPLE.len() - 22],
            b"PK\x03\x04",
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        ] {
            assert!(read_docx(&STANDARD.encode(invalid), false).is_err());
        }
        let mut encrypted = SAMPLE.to_vec();
        encrypted[6] |= 1;
        let offset = encrypted
            .windows(4)
            .position(|s| s == b"PK\x01\x02")
            .unwrap();
        encrypted[offset + 8] |= 1;
        assert!(read_docx(&STANDARD.encode(encrypted), false).is_err());
    }

    #[test]
    fn word_text_respects_namespaces_breaks_revisions_entities_and_formula_terms() {
        let xml = format!(
            r#"<a:document xmlns:a="{WORD_STRICT}" xmlns:b="{MATH_STRICT}"><a:body>
            <a:p><a:r><a:t xml:space="preserve"> 甲&amp;&#x4e59;</a:t><a:tab/><a:t>丙</a:t><a:br/>
            <a:instrText>隐藏字段</a:instrText></a:r><a:del><a:r><a:t>旧稿</a:t></a:r></a:del>
            <b:oMath><b:f><b:num><b:r><b:t>1</b:t></b:r></b:num><b:den><b:r><b:t>2</b:t></b:r></b:den></b:f></b:oMath>
            </a:p></a:body></a:document>"#
        );
        let mut text = String::new();
        parse(DOCUMENT, xml.as_bytes(), true, &mut text).unwrap();
        assert_eq!(text, " 甲&乙\t丙\n(1)/(2)");
    }

    #[test]
    fn blank_bodies_can_be_stored_but_unsafe_xml_and_excess_output_cannot_be_sent() {
        let xml = format!(r#"<w:document xmlns:w="{WORD}"><w:body><w:p/></w:body></w:document>"#);
        let check =
            |xml: &str, extract| parse(DOCUMENT, xml.as_bytes(), extract, &mut String::new());
        check(&xml, false).unwrap();
        assert!(check(&xml, true).unwrap_err().contains("OCR"));
        assert!(check(&xml.replace(WORD, "urn:other"), false).is_err());
        assert!(check(&xml.replace("</w:document>", ""), false).is_err());
        assert!(check(&xml.replace("<w:p/>", "<w:altChunk/>"), false).is_err());
        assert!(check(&format!("<!DOCTYPE doc>{xml}"), false).is_err());
        let mut text = String::new();
        let oversized = xml.replace(
            "<w:p/>",
            &format!(
                "<w:p><w:r><w:t>{}</w:t></w:r></w:p>",
                "x".repeat(MAX_EXTRACTED_TEXT + 1)
            ),
        );
        assert_eq!(
            parse(DOCUMENT, oversized.as_bytes(), true, &mut text),
            Err(TEXT_LIMIT)
        );
        assert!(text.is_empty());
    }

    #[test]
    fn only_inert_web_hyperlinks_are_allowed_as_external_relationships() {
        let check = |kind: &str, target: &str| {
            let xml = format!(
                r#"<Relationships xmlns="{REL_NS}"><Relationship Id="x" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" TargetMode="External" Target="{target}"/></Relationships>"#
            );
            parse(
                "word/_rels/document.xml.rels",
                xml.as_bytes(),
                true,
                &mut String::new(),
            )
        };
        assert!(check("hyperlink", "https://example.invalid/").is_ok());
        assert!(check("hyperlink", "file:///unused").is_err());
        assert!(check("image", "https://example.invalid/remote.png").is_err());
    }

    #[test]
    fn docx_original_is_kept_while_the_model_gets_paragraphs_tables_and_math() {
        let data = STANDARD.encode(SAMPLE);
        assert_eq!(read_docx(&data, false).unwrap(), "");
        assert_eq!(
            read_docx(&data, true).unwrap(),
            "方格覆盖\n排列数\t120\n5!=120"
        );
    }
}
