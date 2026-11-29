use anyhow::{anyhow, Context, Result};
use base64::alphabet::STANDARD as STANDARD_ALPHABET;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::Engine as _;

/// Почтовый base64 часто заканчивается ненулевыми незначащими битами.
/// Строгий декодер mailparse такое письмо отвергает, клиенты его принимают.
const MAIL_BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD_ALPHABET,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);
use mailparse::DispositionType;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedAttachment {
    pub filename: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAttachment {
    pub path: String,
    pub filename: String,
    pub size: u64,
    pub uid: u32,
}

impl SavedAttachment {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "filename": self.filename,
            "size": self.size,
            "uid": self.uid,
        })
    }
}

pub fn saved_attachments_json(saved: &[SavedAttachment]) -> Value {
    json!({
        "attachments": saved.iter().map(SavedAttachment::to_json).collect::<Vec<_>>()
    })
}

/// Вложение — часть с `Content-Disposition: attachment`, а также PDF или
/// изображение с именем файла, даже если disposition не `attachment`.
/// Текстовое тело письма не считается вложением.
pub fn extract_attachments(raw: &[u8]) -> Result<Vec<ExtractedAttachment>> {
    let parsed = mailparse::parse_mail(raw).context("Failed to parse message")?;
    let mut attachments = Vec::new();
    for part in parsed.parts() {
        if !part.subparts.is_empty() {
            continue;
        }
        let filename = part_filename(part);
        let content_type = part.ctype.mimetype.clone();
        let disposition = part.get_content_disposition().disposition;
        let is_attachment = disposition == DispositionType::Attachment;
        let is_named_media = filename.is_some() && is_pdf_or_image(&content_type);
        if !is_attachment && !is_named_media {
            continue;
        }
        let bytes = decode_part_body(part).context("Failed to decode attachment body")?;
        attachments.push(ExtractedAttachment {
            filename: filename.unwrap_or_else(|| default_filename(&content_type)),
            content_type,
            bytes,
        });
    }
    Ok(attachments)
}

pub fn save_message_attachments(
    raw: &[u8],
    save_dir: &Path,
    uid: u32,
    only_filename: Option<&str>,
) -> Result<Value> {
    let extracted = extract_attachments(raw)?;
    let selected = select_attachments(extracted, only_filename)?;
    let saved = save_extracted(save_dir, uid, &selected)?;
    Ok(saved_attachments_json(&saved))
}

pub fn save_named_bytes(
    save_dir: &Path,
    uid: u32,
    filename: &str,
    bytes: &[u8],
) -> Result<SavedAttachment> {
    let extracted = vec![ExtractedAttachment {
        filename: filename.to_string(),
        content_type: "application/octet-stream".to_string(),
        bytes: bytes.to_vec(),
    }];
    let mut saved = save_extracted(save_dir, uid, &extracted)?;
    saved
        .pop()
        .ok_or_else(|| anyhow!("Failed to save attachment"))
}

fn select_attachments(
    extracted: Vec<ExtractedAttachment>,
    only_filename: Option<&str>,
) -> Result<Vec<ExtractedAttachment>> {
    let Some(wanted) = only_filename
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(extracted);
    };
    let selected: Vec<_> = extracted
        .into_iter()
        .filter(|part| filename_matches(&part.filename, wanted))
        .collect();
    if selected.is_empty() {
        return Err(anyhow!("Attachment not found"));
    }
    Ok(selected)
}

fn filename_matches(actual: &str, wanted: &str) -> bool {
    actual == wanted || sanitize_filename(actual) == sanitize_filename(wanted)
}

fn save_extracted(
    save_dir: &Path,
    uid: u32,
    parts: &[ExtractedAttachment],
) -> Result<Vec<SavedAttachment>> {
    fs::create_dir_all(save_dir)
        .with_context(|| format!("Failed to create save_dir {}", save_dir.display()))?;
    if !save_dir.is_dir() {
        return Err(anyhow!("save_dir is not a directory"));
    }
    let root = save_dir
        .canonicalize()
        .context("Failed to resolve save_dir")?;

    let mut saved = Vec::new();
    for part in parts {
        let safe_name = sanitize_filename(&part.filename);
        let path = allocate_path(&root, uid, &safe_name)?;
        fs::write(&path, &part.bytes)
            .with_context(|| format!("Failed to write {}", path.display()))?;
        let written = path
            .canonicalize()
            .context("Failed to resolve saved file")?;
        if !written.starts_with(&root) {
            let _ = fs::remove_file(&written);
            return Err(anyhow!("Refusing to write outside save_dir"));
        }
        saved.push(SavedAttachment {
            path: written.display().to_string(),
            filename: safe_name,
            size: part.bytes.len() as u64,
            uid,
        });
    }
    Ok(saved)
}

fn allocate_path(root: &Path, uid: u32, safe_name: &str) -> Result<PathBuf> {
    let mut suffix = 0u32;
    loop {
        let file_name = if suffix == 0 {
            format!("{uid}_{safe_name}")
        } else {
            format!("{uid}_{safe_name}_{suffix}")
        };
        if file_name.contains('/') || file_name.contains('\\') || file_name.contains("..") {
            return Err(anyhow!("Refusing to write outside save_dir"));
        }
        let path = root.join(&file_name);
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("Refusing to write outside save_dir"))?
            .canonicalize()
            .context("Failed to resolve save_dir")?;
        if parent != root {
            return Err(anyhow!("Refusing to write outside save_dir"));
        }
        if !path.exists() {
            return Ok(path);
        }
        suffix += 1;
        if suffix > 10_000 {
            return Err(anyhow!("Too many files with the same name"));
        }
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let normalized = name.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or(name);
    let mut cleaned = String::new();
    for ch in base.chars() {
        if ch == '/' || ch == '\\' || ch == '\0' || ch.is_control() {
            continue;
        }
        cleaned.push(ch);
    }
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "attachment".to_string()
    } else {
        trimmed.to_string()
    }
}

fn part_filename(part: &mailparse::ParsedMail<'_>) -> Option<String> {
    let disposition = part.get_content_disposition();
    if let Some(name) = disposition
        .params
        .get("filename")
        .filter(|name| !name.is_empty())
    {
        return Some(name.clone());
    }
    part.ctype
        .params
        .get("name")
        .filter(|name| !name.is_empty())
        .cloned()
}

fn is_pdf_or_image(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    mime == "application/pdf" || mime.starts_with("image/")
}

fn default_filename(mime: &str) -> String {
    if mime.eq_ignore_ascii_case("application/pdf") {
        "attachment.pdf".to_string()
    } else if mime.to_ascii_lowercase().starts_with("image/") {
        "attachment.img".to_string()
    } else {
        "attachment".to_string()
    }
}

fn decode_part_body(part: &mailparse::ParsedMail<'_>) -> Result<Vec<u8>> {
    match part.get_body_encoded() {
        mailparse::body::Body::Base64(body) => decode_mail_base64(body.get_raw()),
        mailparse::body::Body::QuotedPrintable(body) => {
            body.get_decoded().context("quoted-printable decode failed")
        }
        mailparse::body::Body::SevenBit(body) | mailparse::body::Body::EightBit(body) => {
            Ok(body.get_raw().to_vec())
        }
        mailparse::body::Body::Binary(body) => Ok(body.get_raw().to_vec()),
    }
}

fn decode_mail_base64(raw: &[u8]) -> Result<Vec<u8>> {
    let cleaned: Vec<u8> = raw
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    MAIL_BASE64.decode(&cleaned).context("base64 decode failed")
}

#[allow(dead_code)]
pub fn encode_base64(bytes: &[u8]) -> String {
    MAIL_BASE64.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PDF_BYTES: &[u8] = b"%PDF-1.4\nanalysis-payload-xyz\n%%EOF";
    const PNG_BYTES: &[u8] = b"\x89PNG\r\nscan-payload-xyz";
    const BODY: &str = "This is the letter body and must not be saved.";

    fn temp_save_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mcp-mail-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_message() -> Vec<u8> {
        let pdf_b64 = encode_base64(PDF_BYTES);
        let png_b64 = encode_base64(PNG_BYTES);
        format!(
            "From: lab@example.com\n\
             Subject: results\n\
             MIME-Version: 1.0\n\
             Content-Type: multipart/mixed; boundary=\"BOUND\"\n\
             \n\
             --BOUND\n\
             Content-Type: text/plain; charset=utf-8; name=\"notes.txt\"\n\
             Content-Disposition: inline; filename=\"notes.txt\"\n\
             \n\
             {BODY}\n\
             --BOUND\n\
             Content-Type: application/pdf; name=\"result.pdf\"\n\
             Content-Disposition: attachment; filename=\"result.pdf\"\n\
             Content-Transfer-Encoding: base64\n\
             \n\
             {pdf_b64}\n\
             --BOUND\n\
             Content-Type: image/png; name=\"scan.png\"\n\
             Content-Transfer-Encoding: base64\n\
             \n\
             {png_b64}\n\
             --BOUND--\n"
        )
        .into_bytes()
    }

    #[test]
    fn base64_with_nonzero_trailing_bits_is_saved() {
        let message = b"From: lab@example.com\n\
             Subject: results\n\
             MIME-Version: 1.0\n\
             Content-Type: application/pdf; name=\"result.pdf\"\n\
             Content-Disposition: attachment; filename=\"result.pdf\"\n\
             Content-Transfer-Encoding: base64\n\
             \n\
             iYV=\n";
        let parsed = mailparse::parse_mail(message).unwrap();
        let part = parsed.parts().next().unwrap();
        assert!(part.get_body_raw().is_err());

        let extracted = extract_attachments(message).unwrap();
        assert_eq!(extracted.len(), 1);
        assert_eq!(extracted[0].bytes, vec![0x89, 0x85]);
        assert_eq!(extracted[0].filename, "result.pdf");
    }

    #[test]
    fn pdf_attachment_is_saved_byte_for_byte_and_json_has_no_file_contents() {
        let dir = temp_save_dir("pdf");
        let response =
            save_message_attachments(&sample_message(), &dir, 42, Some("result.pdf")).unwrap();
        let text = serde_json::to_string(&response).unwrap();
        let saved = &response["attachments"][0];
        assert!(saved.get("path").and_then(|v| v.as_str()).is_some());
        assert_eq!(saved["size"], PDF_BYTES.len() as u64);
        assert_eq!(saved["uid"], 42);
        assert!(saved.get("bytes").is_none());
        assert!(saved.get("content").is_none());
        assert!(saved.get("data").is_none());
        assert!(!text.contains("analysis-payload-xyz"));
        assert!(!text.contains(&encode_base64(PDF_BYTES)));
        assert!(!text.contains(BODY));

        let path = PathBuf::from(saved["path"].as_str().unwrap());
        assert_eq!(fs::read(&path).unwrap(), PDF_BYTES);
        let root = dir.canonicalize().unwrap();
        assert!(path.canonicalize().unwrap().starts_with(&root));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filename_downloads_one_file_of_several() {
        let dir = temp_save_dir("one");
        let response =
            save_message_attachments(&sample_message(), &dir, 9, Some("scan.png")).unwrap();
        let items = response["attachments"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["filename"], "scan.png");
        assert_eq!(items[0]["size"], PNG_BYTES.len() as u64);
        let files: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), 1);
        let path = PathBuf::from(items[0]["path"].as_str().unwrap());
        assert_eq!(fs::read(path).unwrap(), PNG_BYTES);
        let all = save_message_attachments(&sample_message(), &dir, 10, None).unwrap();
        let all_items = all["attachments"].as_array().unwrap();
        assert_eq!(all_items.len(), 2);
        assert!(all_items.iter().all(|item| item["filename"] != "notes.txt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_traversal_in_filename_stays_inside_save_dir() {
        let dir = temp_save_dir("traversal");
        let saved = save_named_bytes(&dir, 7, "../../outside.pdf", PDF_BYTES).unwrap();
        let root = dir.canonicalize().unwrap();
        let written = PathBuf::from(&saved.path).canonicalize().unwrap();
        assert!(written.starts_with(&root));
        assert_eq!(written.parent().unwrap(), root);
        assert!(!saved.filename.contains(".."));
        assert!(!saved.path.contains(".."));
        assert_eq!(fs::read(&written).unwrap(), PDF_BYTES);
        assert!(!root.parent().unwrap().join("outside.pdf").exists());
        assert!(!root.parent().unwrap().join("7_outside.pdf").exists());

        let response = saved_attachments_json(&[saved]);
        let text = serde_json::to_string(&response).unwrap();
        assert!(text.contains("\"path\""));
        assert!(text.contains("\"size\""));
        assert!(!text.contains("analysis-payload-xyz"));
        assert!(!text.contains(".."));
        let _ = fs::remove_dir_all(&dir);
    }
}
