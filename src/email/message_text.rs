use anyhow::{Context, Result};
use mailparse::MailHeader;
use serde_json::{json, Value};

/// Тело в ответе инструмента обрезается, чтобы не забивать контекст.
pub const BODY_LIMIT: usize = 48 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderFields {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub reply_to: String,
    pub subject: String,
    pub date: String,
    pub message_id: String,
    pub in_reply_to: String,
    pub references: String,
    pub list_unsubscribe: String,
    pub list_unsubscribe_post: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub headers: HeaderFields,
    pub body: String,
    pub truncated: bool,
}

impl MessageView {
    pub fn to_json(&self, uid: u32, seen: bool, flagged: bool, answered: bool) -> Value {
        json!({
            "uid": uid,
            "from": self.headers.from,
            "to": self.headers.to,
            "cc": self.headers.cc,
            "reply_to": self.headers.reply_to,
            "subject": self.headers.subject,
            "date": self.headers.date,
            "message_id": self.headers.message_id,
            "seen": seen,
            "flagged": flagged,
            "answered": answered,
            "body": self.body,
            "truncated": self.truncated,
            "list_unsubscribe": crate::email::unsubscribe::unsubscribe_urls(&self.headers.list_unsubscribe),
        })
    }
}

pub fn parse_message_view(raw: &[u8]) -> Result<MessageView> {
    let parsed = mailparse::parse_mail(raw).context("Failed to parse message")?;
    let headers = fields_from_headers(&parsed.headers);
    let (body, truncated) = truncate_body(message_body(&parsed));
    Ok(MessageView {
        headers,
        body,
        truncated,
    })
}

pub fn fields_from_header_bytes(bytes: &[u8]) -> Result<HeaderFields> {
    let (headers, _) = mailparse::parse_headers(bytes).context("Failed to parse headers")?;
    Ok(fields_from_headers(&headers))
}

fn fields_from_headers(headers: &[MailHeader<'_>]) -> HeaderFields {
    HeaderFields {
        from: joined_header(headers, "from"),
        to: joined_header(headers, "to"),
        cc: joined_header(headers, "cc"),
        reply_to: joined_header(headers, "reply-to"),
        subject: joined_header(headers, "subject"),
        date: joined_header(headers, "date"),
        message_id: joined_header(headers, "message-id"),
        in_reply_to: joined_header(headers, "in-reply-to"),
        references: joined_header(headers, "references"),
        list_unsubscribe: joined_header(headers, "list-unsubscribe"),
        list_unsubscribe_post: joined_header(headers, "list-unsubscribe-post"),
    }
}

pub fn header_pairs(raw: &[u8]) -> Result<Vec<(String, String)>> {
    let (headers, _) = mailparse::parse_headers(raw).context("Failed to parse headers")?;
    Ok(headers
        .iter()
        .map(|header| (header.get_key(), header.get_value()))
        .collect())
}

fn joined_header(headers: &[MailHeader<'_>], name: &str) -> String {
    headers
        .iter()
        .filter(|header| header.get_key().eq_ignore_ascii_case(name))
        .map(|header| header.get_value())
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// text/plain, если он есть. Иначе текст из text/html без тегов.
fn message_body(parsed: &mailparse::ParsedMail<'_>) -> String {
    let mut plain = None;
    let mut html = None;
    for part in parsed.parts() {
        if !part.subparts.is_empty() || is_attachment(part) {
            continue;
        }
        let mime = part.ctype.mimetype.to_ascii_lowercase();
        if mime == "text/plain" && plain.is_none() {
            if let Ok(text) = part.get_body() {
                plain = Some(text);
            }
        } else if mime == "text/html" && html.is_none() {
            if let Ok(text) = part.get_body() {
                html = Some(text);
            }
        }
    }
    if let Some(text) = plain {
        return text;
    }
    html.map(|text| html_to_text(&text)).unwrap_or_default()
}

fn is_attachment(part: &mailparse::ParsedMail<'_>) -> bool {
    part.get_content_disposition().disposition == mailparse::DispositionType::Attachment
}

pub fn html_to_text(html: &str) -> String {
    let chars: Vec<char> = html.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '<' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < chars.len() && chars[end] != '>' {
            end += 1;
        }
        let tag: String = chars[start..end].iter().collect();
        let name = tag
            .trim()
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        ) {
            out.push('\n');
        }
        index = if end < chars.len() { end + 1 } else { end };
    }
    decode_entities(&out)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_entities(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        if let Some(ch) = named_entity(entity).or_else(|| numeric_entity(entity)) {
            out.push(ch);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn named_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => None,
    }
}

fn numeric_entity(entity: &str) -> Option<char> {
    let hex = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"));
    let code = if let Some(hex) = hex {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        let digits = entity.strip_prefix('#')?;
        digits.parse().ok()?
    };
    char::from_u32(code)
}

pub const SNIPPET_CHARS: usize = 200;

/// Короткий текст для списка писем: теги сняты, пробелы схлопнуты, не длиннее 200 символов.
pub fn snippet_text(raw: &str) -> String {
    let text = html_to_text(raw);
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(SNIPPET_CHARS).collect()
}

pub fn snippet_from_bytes(bytes: &[u8]) -> String {
    snippet_text(&String::from_utf8_lossy(bytes))
}

pub fn truncate_body(text: String) -> (String, bool) {
    if text.len() <= BODY_LIMIT {
        return (text, false);
    }
    let mut end = BODY_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

pub fn addresses(header: &str) -> Vec<String> {
    split_address_list(header)
        .into_iter()
        .filter_map(|part| first_address(&part))
        .collect()
}

fn split_address_list(header: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut angle = 0i32;
    for ch in header.chars() {
        match ch {
            '"' => quoted = !quoted,
            '<' if !quoted => angle += 1,
            '>' if !quoted && angle > 0 => angle -= 1,
            ',' if !quoted && angle == 0 => {
                let part = current.trim().to_string();
                if !part.is_empty() {
                    parts.push(part);
                }
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    let part = current.trim().to_string();
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

pub fn message_ids(header: &str) -> Vec<String> {
    header
        .split_whitespace()
        .map(normalize_message_id)
        .filter(|value| !value.is_empty() && value != "<>")
        .collect()
}

pub fn first_address(header: &str) -> Option<String> {
    let header = header.trim();
    if header.is_empty() {
        return None;
    }
    if let Some(start) = header.find('<') {
        if let Some(end) = header[start + 1..].find('>') {
            let address = header[start + 1..start + 1 + end].trim();
            if address.contains('@') && !address.chars().any(|ch| ch == '\n' || ch == '\r') {
                return Some(address.to_string());
            }
        }
    }
    let token = header.split([',', ';']).next()?.trim();
    if token.contains('@') && !token.chars().any(|ch| ch.is_whitespace()) {
        Some(token.to_string())
    } else {
        None
    }
}

pub fn reply_subject(subject: &str) -> String {
    let subject = subject.trim();
    if subject.len() >= 3 && subject[..3].eq_ignore_ascii_case("re:") {
        subject.to_string()
    } else if subject.is_empty() {
        "Re:".to_string()
    } else {
        format!("Re: {subject}")
    }
}

pub fn normalize_message_id(value: &str) -> String {
    let value = value.split_whitespace().next().unwrap_or("").trim();
    if value.is_empty() {
        return String::new();
    }
    if value.starts_with('<') && value.ends_with('>') && value.len() > 2 {
        value.to_string()
    } else {
        format!("<{value}>")
    }
}

pub fn references_header(existing: &str, message_id: &str) -> String {
    let message_id = normalize_message_id(message_id);
    let existing = existing.split_whitespace().collect::<Vec<_>>().join(" ");
    if message_id.is_empty() {
        return existing;
    }
    if existing.is_empty() {
        message_id
    } else if existing.split_whitespace().any(|item| item == message_id) {
        existing
    } else {
        format!("{existing} {message_id}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_part_wins_over_html_and_unsubscribe_urls_are_kept() {
        let raw = concat!(
            "From: Lab <lab@example.com>\n",
            "To: user@example.com\n",
            "Reply-To: Reply <reply@example.com>\n",
            "Subject: Results\n",
            "Date: Sat, 28 Nov 2026 12:00:00 +0000\n",
            "Message-ID: <abc@example.com>\n",
            "List-Unsubscribe: <mailto:bye@example.com>, <https://example.com/unsub>\n",
            "MIME-Version: 1.0\n",
            "Content-Type: multipart/alternative; boundary=b\n",
            "\n",
            "--b\n",
            "Content-Type: text/plain; charset=utf-8\n",
            "\n",
            "Plain body\n",
            "--b\n",
            "Content-Type: text/html; charset=utf-8\n",
            "\n",
            "<p>HTML body</p>\n",
            "--b--\n",
        );
        let view = parse_message_view(raw.as_bytes()).unwrap();
        assert_eq!(view.body, "Plain body\n");
        assert_eq!(
            snippet_text("<p>Hello&nbsp;<b>world</b></p>"),
            "Hello world"
        );
        assert_eq!(snippet_text("   "), "");
        let long = "ё".repeat(250);
        assert_eq!(snippet_text(&long).chars().count(), SNIPPET_CHARS);
        assert!(!view.truncated);
        assert_eq!(view.headers.from, "Lab <lab@example.com>");
        assert_eq!(view.headers.reply_to, "Reply <reply@example.com>");
        assert_eq!(view.headers.message_id, "<abc@example.com>");
        assert_eq!(
            first_address(&view.headers.reply_to).as_deref(),
            Some("reply@example.com")
        );
        let json = view.to_json(7, false, true, false);
        assert_eq!(json["uid"], 7);
        assert_eq!(json["seen"], false);
        assert_eq!(json["flagged"], true);
        assert_eq!(
            json["list_unsubscribe"],
            serde_json::json!(["mailto:bye@example.com", "https://example.com/unsub"])
        );
    }

    #[test]
    fn html_only_body_drops_tags_and_decodes_entities() {
        let raw = concat!(
            "From: news@example.com\n",
            "Subject: Digest\n",
            "Content-Type: text/html; charset=utf-8\n",
            "\n",
            "<p>Hello <b>there</b></p><div>A &amp; B&nbsp;C</div>\n",
        );
        let view = parse_message_view(raw.as_bytes()).unwrap();
        assert_eq!(view.body, "Hello there\nA & B C");
        assert_eq!(reply_subject(&view.headers.subject), "Re: Digest");
        assert_eq!(reply_subject("RE: Digest"), "RE: Digest");
        assert_eq!(
            first_address("news@example.com").as_deref(),
            Some("news@example.com")
        );
    }

    #[test]
    fn long_body_is_truncated_on_a_char_boundary() {
        let payload = "ё".repeat(BODY_LIMIT);
        let (text, truncated) = truncate_body(payload);
        assert!(truncated);
        assert!(text.len() <= BODY_LIMIT);
        assert!(text.is_char_boundary(text.len()));
        assert_eq!(normalize_message_id("abc@example.com"), "<abc@example.com>");
        assert_eq!(
            references_header("<old@example.com>", "<abc@example.com>"),
            "<old@example.com> <abc@example.com>"
        );
        assert_eq!(
            references_header("<abc@example.com>", "abc@example.com"),
            "<abc@example.com>"
        );
    }
}
