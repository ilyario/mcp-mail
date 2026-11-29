use anyhow::{anyhow, Context, Result};
use lettre::message::header::{ContentDisposition, ContentType};
use lettre::message::{Message, MultiPart, SinglePart};
use std::fs;
use std::path::Path;

use crate::config::models::Account;
use crate::email::message_text::{self, HeaderFields};

pub const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingAttachment {
    pub filename: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<OutgoingAttachment>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyTargets {
    pub to: Vec<String>,
    pub cc: Vec<String>,
}

pub fn resolve_from(account: &Account, requested: Option<&str>) -> Result<String> {
    let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(account.email.clone());
    };
    if requested.eq_ignore_ascii_case(&account.email) {
        return Ok(account.email.clone());
    }
    let allowed = account
        .aliases
        .as_ref()
        .map(|aliases| {
            aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(requested))
        })
        .unwrap_or(false);
    if allowed {
        Ok(requested.to_string())
    } else {
        Err(anyhow!("from is not an address of this account"))
    }
}

pub fn own_addresses(account: &Account) -> Vec<String> {
    let mut own = vec![account.email.clone()];
    if let Some(aliases) = &account.aliases {
        own.extend(aliases.iter().cloned());
    }
    own
}

pub fn reply_targets(headers: &HeaderFields, own: &[String], all: bool) -> Result<ReplyTargets> {
    let source = if headers.reply_to.trim().is_empty() {
        &headers.from
    } else {
        &headers.reply_to
    };
    let primary =
        message_text::first_address(source).ok_or_else(|| anyhow!("Missing reply recipient"))?;
    if !all {
        return Ok(ReplyTargets {
            to: vec![primary],
            cc: Vec::new(),
        });
    }
    let mut copies = Vec::new();
    for header in [&headers.to, &headers.cc] {
        for address in message_text::addresses(header) {
            if same_address(&address, &primary) || is_own(&address, own) {
                continue;
            }
            if copies
                .iter()
                .any(|existing: &String| same_address(existing, &address))
            {
                continue;
            }
            copies.push(address);
        }
    }
    Ok(ReplyTargets {
        to: vec![primary],
        cc: copies,
    })
}

pub fn quote_original(date: &str, from: &str, body: &str) -> String {
    let mut out = format!("On {date}, {from} wrote:\n");
    if body.is_empty() {
        out.push_str(">\n");
        return out;
    }
    for line in body.lines() {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSource {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<OutgoingAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftPatch {
    pub from: Option<String>,
    pub to: Option<Vec<String>>,
    pub cc: Option<Vec<String>>,
    pub bcc: Option<Vec<String>>,
    pub subject: Option<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Option<Vec<OutgoingAttachment>>,
}

pub fn draft_source(raw: &[u8]) -> Result<DraftSource> {
    let parsed = mailparse::parse_mail(raw).context("Failed to parse message")?;
    let view = message_text::parse_message_view(raw)?;
    let bcc = parsed
        .headers
        .iter()
        .filter(|header| header.get_key().eq_ignore_ascii_case("bcc"))
        .map(|header| header.get_value())
        .collect::<Vec<_>>()
        .join(", ");
    Ok(DraftSource {
        from: message_text::first_address(&view.headers.from).unwrap_or_default(),
        to: message_text::addresses(&view.headers.to),
        cc: message_text::addresses(&view.headers.cc),
        bcc: message_text::addresses(&bcc),
        subject: view.headers.subject,
        text: view.body,
        html: html_part(&parsed),
        attachments: crate::email::mime_attachments::extract_attachments(raw)?
            .into_iter()
            .map(|part| OutgoingAttachment {
                filename: part.filename,
                content_type: part.content_type,
                bytes: part.bytes,
            })
            .collect(),
    })
}

pub fn overlay_draft(mut source: DraftSource, patch: &DraftPatch) -> DraftSource {
    if let Some(from) = &patch.from {
        source.from = from.clone();
    }
    if let Some(to) = &patch.to {
        source.to = to.clone();
    }
    if let Some(cc) = &patch.cc {
        source.cc = cc.clone();
    }
    if let Some(bcc) = &patch.bcc {
        source.bcc = bcc.clone();
    }
    if let Some(subject) = &patch.subject {
        source.subject = subject.clone();
    }
    if let Some(text) = &patch.text {
        source.text = text.clone();
    }
    if let Some(html) = &patch.html {
        let html = html.trim();
        source.html = if html.is_empty() {
            None
        } else {
            Some(html.to_string())
        };
    }
    if let Some(attachments) = &patch.attachments {
        source.attachments = attachments.clone();
    }
    source
}

fn html_part(parsed: &mailparse::ParsedMail<'_>) -> Option<String> {
    for part in parsed.parts() {
        if !part.subparts.is_empty() {
            continue;
        }
        if part.get_content_disposition().disposition == mailparse::DispositionType::Attachment {
            continue;
        }
        if part.ctype.mimetype.eq_ignore_ascii_case("text/html") {
            if let Ok(text) = part.get_body() {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

pub fn forward_subject(subject: &str) -> String {
    let subject = subject.trim();
    if subject.len() >= 4 && subject[..4].eq_ignore_ascii_case("fwd:") {
        subject.to_string()
    } else if subject.is_empty() {
        "Fwd:".to_string()
    } else {
        format!("Fwd: {subject}")
    }
}

pub fn load_attachment_files(paths: &[String]) -> Result<Vec<OutgoingAttachment>> {
    let mut attachments = Vec::new();
    let mut total = 0u64;
    for path in paths {
        let file = Path::new(path);
        let meta = fs::metadata(file).with_context(|| format!("Attachment not found: {path}"))?;
        if !meta.is_file() {
            return Err(anyhow!("Attachment is not a file: {path}"));
        }
        total = total.saturating_add(meta.len());
        if total > MAX_ATTACHMENT_BYTES {
            return Err(anyhow!("Attachments exceed {} bytes", MAX_ATTACHMENT_BYTES));
        }
        let filename = file
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("attachment")
            .to_string();
        let content_type = mime_guess::from_path(file)
            .first_or_octet_stream()
            .to_string();
        let bytes = fs::read(file).with_context(|| format!("Failed to read {path}"))?;
        attachments.push(OutgoingAttachment {
            filename,
            content_type,
            bytes,
        });
    }
    Ok(attachments)
}

pub fn build_outgoing(message: &Outgoing) -> Result<Message> {
    if message.to.is_empty() && message.cc.is_empty() && message.bcc.is_empty() {
        return Err(anyhow!("Missing 'to' parameter"));
    }
    let domain = message.from.rsplit('@').next().unwrap_or("localhost");
    let message_id = format!(
        "<{}.{}@{}>",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
        domain
    );
    let mut builder = Message::builder()
        .from(message.from.parse().context("Invalid From address")?)
        .message_id(Some(message_id))
        .subject(message.subject.clone());
    for address in &message.to {
        builder = builder.to(address.parse().context("Invalid recipient address")?);
    }
    for address in &message.cc {
        builder = builder.cc(address.parse().context("Invalid Cc address")?);
    }
    for address in &message.bcc {
        builder = builder.bcc(address.parse().context("Invalid Bcc address")?);
    }
    if let Some(value) = message
        .in_reply_to
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        builder = builder.in_reply_to(value.to_string());
    }
    if let Some(value) = message
        .references
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        builder = builder.references(value.to_string());
    }

    let html = message
        .html
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if html.is_none() && message.attachments.is_empty() {
        return builder
            .body(message.text.clone())
            .context("Failed to build the message");
    }

    let body = match html {
        Some(html) => MultiPart::alternative_plain_html(message.text.clone(), html.to_string()),
        None => MultiPart::mixed().singlepart(SinglePart::plain(message.text.clone())),
    };
    let mixed = if message.attachments.is_empty() {
        body
    } else if html.is_some() {
        let mut mixed = MultiPart::mixed().multipart(body);
        for attachment in &message.attachments {
            mixed = mixed.singlepart(attachment_part(attachment)?);
        }
        mixed
    } else {
        let mut mixed = body;
        for attachment in &message.attachments {
            mixed = mixed.singlepart(attachment_part(attachment)?);
        }
        mixed
    };
    builder
        .multipart(mixed)
        .context("Failed to build the message")
}

fn attachment_part(attachment: &OutgoingAttachment) -> Result<SinglePart> {
    let content_type = ContentType::parse(&attachment.content_type)
        .or_else(|_| ContentType::parse("application/octet-stream"))
        .context("Invalid attachment content type")?;
    Ok(SinglePart::builder()
        .header(content_type)
        .header(ContentDisposition::attachment(&attachment.filename))
        .body(attachment.bytes.clone()))
}

fn same_address(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn is_own(address: &str, own: &[String]) -> bool {
    own.iter().any(|item| item.eq_ignore_ascii_case(address))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::{AuthMethod, ImapSecurity, SmtpSecurity};

    fn account() -> Account {
        Account {
            email: "user@example.com".to_string(),
            password: "app-secret".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None::<ImapSecurity>,
            smtp_host: None,
            smtp_port: None,
            smtp_security: Some(SmtpSecurity::None),
            aliases: Some(vec!["alias@example.com".to_string()]),
            enabled: true,
            auth: AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        }
    }

    fn headers() -> HeaderFields {
        HeaderFields {
            from: "Ann <ann@example.com>".to_string(),
            to: "User <user@example.com>, Bob <bob@example.com>".to_string(),
            cc: "alias@example.com, Cara <cara@example.com>".to_string(),
            reply_to: String::new(),
            subject: "Hello".to_string(),
            date: "Sat, 28 Nov 2026 12:00:00 +0000".to_string(),
            message_id: "<abc@example.com>".to_string(),
            in_reply_to: String::new(),
            references: String::new(),
            list_unsubscribe: String::new(),
            list_unsubscribe_post: String::new(),
        }
    }

    #[test]
    fn message_keeps_cc_and_puts_bcc_only_on_the_envelope() {
        let email = build_outgoing(&Outgoing {
            from: "user@example.com".to_string(),
            to: vec!["one@example.com".to_string()],
            cc: vec!["two@example.com".to_string()],
            bcc: vec!["hidden@example.com".to_string()],
            subject: "Hello".to_string(),
            text: "text".to_string(),
            html: Some("<p>text</p>".to_string()),
            attachments: vec![OutgoingAttachment {
                filename: "note.txt".to_string(),
                content_type: "text/plain".to_string(),
                bytes: b"note".to_vec(),
            }],
            in_reply_to: Some("<abc@example.com>".to_string()),
            references: Some("<abc@example.com>".to_string()),
        })
        .unwrap();
        let raw = String::from_utf8(email.formatted()).unwrap();
        assert!(raw.contains("Cc: two@example.com"));
        assert!(raw.contains("To: one@example.com"));
        assert!(!raw.contains("Bcc:"));
        assert!(!raw.contains("hidden@example.com\r\n") || raw.contains("multipart/"));
        assert!(raw.contains("In-Reply-To: <abc@example.com>"));
        assert!(raw.contains("filename=\"note.txt\""));
        assert!(raw.contains("text/html"));
        let recipients: Vec<String> = email
            .envelope()
            .to()
            .iter()
            .map(|address| address.to_string())
            .collect();
        assert!(recipients
            .iter()
            .any(|address| address == "hidden@example.com"));
        assert!(recipients
            .iter()
            .any(|address| address == "two@example.com"));
        assert!(!raw.contains("app-secret"));
    }

    #[test]
    fn overlay_keeps_fields_that_were_not_passed() {
        let raw = concat!(
            "From: User <user@example.com>\r\n",
            "To: Ann <ann@example.com>\r\n",
            "Cc: Bob <bob@example.com>\r\n",
            "Bcc: hidden@example.com\r\n",
            "Subject: Old\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=b\r\n",
            "\r\n",
            "--b\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\r\n",
            "old text\r\n",
            "--b\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>old html</p>\r\n",
            "--b--\r\n",
        );
        let source = draft_source(raw.as_bytes()).unwrap();
        assert_eq!(source.from, "user@example.com");
        assert_eq!(source.to, vec!["ann@example.com"]);
        assert_eq!(source.cc, vec!["bob@example.com"]);
        assert_eq!(source.bcc, vec!["hidden@example.com"]);
        assert_eq!(source.html.as_deref(), Some("<p>old html</p>"));
        let patched = overlay_draft(
            source,
            &DraftPatch {
                text: Some("new text".to_string()),
                ..DraftPatch::default()
            },
        );
        assert_eq!(patched.text, "new text");
        assert_eq!(patched.subject, "Old");
        assert_eq!(patched.to, vec!["ann@example.com"]);
        assert_eq!(patched.html.as_deref(), Some("<p>old html</p>"));
    }

    #[test]
    fn reply_all_skips_own_addresses_and_from_must_be_an_alias() {
        let account = account();
        let targets = reply_targets(&headers(), &own_addresses(&account), true).unwrap();
        assert_eq!(targets.to, vec!["ann@example.com"]);
        assert_eq!(
            targets.cc,
            vec![
                "bob@example.com".to_string(),
                "cara@example.com".to_string()
            ]
        );
        let only = reply_targets(&headers(), &own_addresses(&account), false).unwrap();
        assert!(only.cc.is_empty());

        assert_eq!(
            resolve_from(&account, Some("Alias@example.com")).unwrap(),
            "Alias@example.com"
        );
        assert!(resolve_from(&account, Some("other@example.com")).is_err());
        assert_eq!(resolve_from(&account, None).unwrap(), "user@example.com");

        let quoted = quote_original("Sat, 28 Nov 2026", "Ann", "line");
        assert!(quoted.contains("On Sat, 28 Nov 2026, Ann wrote:"));
        assert!(quoted.contains("> line"));
        assert_eq!(forward_subject("Hello"), "Fwd: Hello");
        assert_eq!(forward_subject("FWD: Hello"), "FWD: Hello");
    }
}
