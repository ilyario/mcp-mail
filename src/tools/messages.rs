use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::config::models::Account;
use crate::config::{uses_gmail, AccountsConfig};
use crate::email::compose::{self, DraftPatch, DraftSource, Outgoing, OutgoingAttachment};
use crate::email::imap_client::{self, FlagChange, ImapClient, MessageFilter};
use crate::email::message_text::{self, references_header};
use crate::email::mime_attachments;
use crate::email::smtp_client::SmtpClient;
use crate::email::unsubscribe::{self, UnsubscribePlan};
use crate::tools::params::{
    folder_of, param_bool, param_bool_opt, param_string, param_strings, param_u64_opt, require_uid,
    require_uids, uid_set,
};
use crate::tools::Tool;

pub struct MessagesTool {
    config: Arc<AccountsConfig>,
}

impl MessagesTool {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        Self { config }
    }

    fn account<'a>(&'a self, params: &Value) -> Result<(&'a str, &'a Account)> {
        let key = params
            .get("account")
            .and_then(|value| value.as_str())
            .or_else(|| params.get("account_email").and_then(|value| value.as_str()))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("Missing 'account' parameter"))?;
        self.config.find_entry(key)
    }
}

#[async_trait]
impl Tool for MessagesTool {
    fn name(&self) -> &str {
        "messages"
    }

    fn description(&self) -> &str {
        "Lists, reads, flags, moves, deletes, replies to, forwards, and unsubscribes from mail, saves drafts, or sends a message."
    }

    async fn call(&self, params: Value) -> Result<Value> {
        let action = params
            .get("action")
            .and_then(|value| value.as_str())
            .unwrap_or("list");
        let (account_id, account) = self.account(&params)?;
        let account_id = account_id.to_string();
        let account = account.clone();
        match action {
            "send" => send_message(&account_id, &account, &params).await,
            "draft" => save_draft(&account_id, &account, &params).await,
            "update_draft" => update_draft(&account_id, &account, &params).await,
            "send_draft" => send_draft(&account_id, &account, &params).await,
            "list" => list_messages(&account_id, &account, &params).await,
            "get" => get_message(&account_id, &account, &params).await,
            "raw" => raw_message(&account_id, &account, &params).await,
            "thread" => thread_message(&account_id, &account, &params).await,
            "mark" => mark_message(&account_id, &account, &params).await,
            "move" => move_message(&account_id, &account, &params).await,
            "copy" => copy_message(&account_id, &account, &params).await,
            "delete" => delete_message(&account_id, &account, &params).await,
            "archive" => archive_message(&account_id, &account, &params).await,
            "spam" => spam_message(&account_id, &account, &params).await,
            "reply" => reply_message(&account_id, &account, &params).await,
            "forward" => forward_message(&account_id, &account, &params).await,
            "unsubscribe" => unsubscribe_message(&account_id, &account, &params).await,
            other => Err(anyhow!("Unsupported messages action: {other}")),
        }
    }

    fn input_schema(&self) -> Value {
        let mut properties = json!({});
        let fields = [
            json!({"action": {"type": "string", "enum": ["list", "get", "raw", "thread", "send", "draft", "update_draft", "send_draft", "reply", "forward", "mark", "move", "copy", "delete", "archive", "spam", "unsubscribe"], "default": "list"}}),
            json!({"account": {"type": "string", "description": "Account id or email address."}}),
            json!({"folder": {"type": "string", "default": "INBOX", "description": "Mailbox name, for example INBOX or Sent. * searches every incoming folder. Unread mail is unseen: true, not a folder named UNSEEN."}}),
            json!({"to_folder": {"type": "string"}}),
            json!({"uid": {"type": "integer"}}),
            json!({"uids": {"type": "array", "items": {"type": "integer"}, "description": "Several UIDs for mark, move, delete, archive, and spam."}}),
            json!({"to": {"description": "Recipients for send, reply, and forward. A string or an array. Also IMAP TO when listing."}}),
            json!({"cc": {"description": "Cc recipients, or IMAP CC when listing."}}),
            json!({"bcc": {"description": "Bcc recipients. A string or an array."}}),
            json!({"from": {"type": "string", "description": "Sender for a new message, or IMAP FROM when listing. A sender must be the account address or an alias."}}),
            json!({"subject": {"type": "string"}}),
            json!({"body": {"type": "string", "description": "Plain-text body, or IMAP BODY when listing."}}),
            json!({"html": {"type": "string"}}),
            json!({"attachments": {"type": "array", "items": {"type": "string"}, "description": "Local file paths to attach."}}),
            json!({"save_sent": {"type": "boolean", "description": "Append a copy to Sent. Defaults to true except for Gmail."}}),
            json!({"reply_all": {"type": "boolean", "default": false}}),
            json!({"quote": {"type": "boolean", "description": "Quote the original message in a reply.", "default": false}}),
            json!({"flag": {"type": "string", "enum": ["seen", "unseen", "flagged", "unflagged", "answered", "unanswered"]}}),
            json!({"keyword": {"type": "string", "description": "IMAP keyword to add, for example $Work."}}),
            json!({"keyword_remove": {"type": "string"}}),
            json!({"labels_add": {"type": "array", "items": {"type": "string"}, "description": "Gmail labels to add."}}),
            json!({"labels_remove": {"type": "array", "items": {"type": "string"}}}),
            json!({"permanent": {"type": "boolean", "default": false}}),
            json!({"text": {"type": "string", "description": "IMAP TEXT search."}}),
            json!({"since": {"type": "string"}}),
            json!({"before": {"type": "string"}}),
            json!({"unseen": {"type": "boolean", "default": false, "description": "When listing, only messages without \\Seen."}}),
            json!({"flagged": {"type": "boolean", "default": false, "description": "When listing, only \\Flagged messages."}}),
            json!({"answered": {"type": "boolean", "default": false, "description": "When listing, only \\Answered messages."}}),
            json!({"larger": {"type": "integer"}}),
            json!({"smaller": {"type": "integer"}}),
            json!({"gmail_raw": {"type": "string", "description": "Gmail X-GM-RAW query."}}),
            json!({"limit": {"type": "integer", "default": 20}}),
            json!({"offset": {"type": "integer", "default": 0}}),
            json!({"save_dir": {"type": "string", "description": "Directory for raw .eml output."}}),
        ];
        for field in fields {
            properties
                .as_object_mut()
                .expect("schema")
                .extend(field.as_object().expect("field").clone());
        }
        json!({
            "type": "object",
            "properties": properties,
            "required": ["account"]
        })
    }
}

async fn list_messages(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let limit = param_u64_opt(params, "limit")?.unwrap_or(20) as usize;
    let offset = param_u64_opt(params, "offset")?.unwrap_or(0) as usize;
    let filter = search_filter(params, limit, offset)?;
    let across_folders = filter.folder == "*";
    let page = ImapClient::open(account_id, account.clone())
        .await?
        .list_messages(filter)
        .await?;
    let mut result = json!({ "messages": page.messages, "total": page.total });
    if across_folders {
        result["folders"] = json!(page.folders);
        result["errors"] = json!(page.errors);
    }
    Ok(result)
}

fn search_filter(params: &Value, limit: usize, offset: usize) -> Result<MessageFilter> {
    let action = params.get("action").and_then(|value| value.as_str());
    let searching = action.is_none() || action == Some("list");
    let unseen_param = param_bool_opt(params, "unseen")?;
    let flagged_param = param_bool_opt(params, "flagged")?;
    let answered_param = param_bool_opt(params, "answered")?;
    let mut unseen = unseen_param.unwrap_or(false);
    let mut flagged = flagged_param.unwrap_or(false);
    let mut answered = answered_param.unwrap_or(false);
    let mut folder = folder_of(params);
    if searching {
        apply_search_key_folder(
            &mut folder,
            &mut unseen,
            &mut flagged,
            &mut answered,
            unseen_param,
            flagged_param,
            answered_param,
        );
    }
    Ok(MessageFilter {
        folder,
        from: if searching {
            param_string(params, "from")
        } else {
            None
        },
        to: if searching {
            param_string(params, "to")
        } else {
            None
        },
        cc: if searching {
            param_string(params, "cc")
        } else {
            None
        },
        subject: if searching {
            param_string(params, "subject")
        } else {
            None
        },
        body: if searching {
            param_string(params, "body")
        } else {
            None
        },
        text: param_string(params, "text"),
        since: param_string(params, "since"),
        before: param_string(params, "before"),
        unseen,
        flagged,
        answered,
        larger: param_u64_opt(params, "larger")?,
        smaller: param_u64_opt(params, "smaller")?,
        gmail_raw: param_string(params, "gmail_raw"),
        limit,
        offset,
    })
}

/// `UNSEEN`, `FLAGGED`, and `ANSWERED` are IMAP search keys. On list they select
/// that flag in `INBOX` instead of a mailbox. An explicit boolean is kept.
fn apply_search_key_folder(
    folder: &mut String,
    unseen: &mut bool,
    flagged: &mut bool,
    answered: &mut bool,
    unseen_param: Option<bool>,
    flagged_param: Option<bool>,
    answered_param: Option<bool>,
) {
    match folder.to_ascii_uppercase().as_str() {
        "UNSEEN" => {
            *folder = "INBOX".to_string();
            if unseen_param.is_none() {
                *unseen = true;
            }
        }
        "FLAGGED" => {
            *folder = "INBOX".to_string();
            if flagged_param.is_none() {
                *flagged = true;
            }
        }
        "ANSWERED" => {
            *folder = "INBOX".to_string();
            if answered_param.is_none() {
                *answered = true;
            }
        }
        _ => {}
    }
}

async fn get_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let fetched = ImapClient::open(account_id, account.clone())
        .await?
        .get_message(&folder_of(params), uid)
        .await?;
    Ok(fetched
        .view
        .to_json(fetched.uid, fetched.seen, fetched.flagged, fetched.answered))
}

async fn raw_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let raw = ImapClient::open(account_id, account.clone())
        .await?
        .raw_message(&folder_of(params), uid)
        .await?;
    let headers = message_text::header_pairs(&raw)?;
    let mut result = json!({
        "uid": uid,
        "headers": headers.iter().map(|(name, value)| json!({"name": name, "value": value})).collect::<Vec<_>>(),
    });
    if let Some(save_dir) = param_string(params, "save_dir") {
        let saved = mime_attachments::save_named_bytes(
            std::path::Path::new(&save_dir),
            uid,
            &format!("{uid}.eml"),
            &raw,
        )?;
        result["path"] = json!(saved.path);
        result["size"] = json!(saved.size);
    }
    Ok(result)
}

async fn thread_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    ImapClient::open(account_id, account.clone())
        .await?
        .thread(&folder_of(params), uid)
        .await
}

async fn mark_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    let folder = folder_of(params);
    let client = ImapClient::open(account_id, account.clone()).await?;
    let mut result = json!({ "uids": uids, "folder": folder });
    if let Some(flag) = param_string(params, "flag") {
        let change = imap_client::parse_flag_change(&flag)?;
        result = client.set_flags(&folder, &uids, change).await?;
    }
    if let Some(keyword) = param_string(params, "keyword") {
        result = client
            .set_flags(
                &folder,
                &uids,
                FlagChange::Keyword {
                    name: keyword,
                    add: true,
                },
            )
            .await?;
    }
    if let Some(keyword) = param_string(params, "keyword_remove") {
        result = client
            .set_flags(
                &folder,
                &uids,
                FlagChange::Keyword {
                    name: keyword,
                    add: false,
                },
            )
            .await?;
    }
    let add = param_strings(params, "labels_add")?;
    let remove = param_strings(params, "labels_remove")?;
    if !add.is_empty() || !remove.is_empty() {
        result = client.gmail_labels(&folder, &uids, &add, &remove).await?;
    }
    if result.get("flag").is_none() && result.get("labels_add").is_none() {
        return Err(anyhow!("Missing 'flag' parameter"));
    }
    Ok(result)
}

async fn copy_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    let to_folder = param_string(params, "to_folder")
        .ok_or_else(|| anyhow!("Missing 'to_folder' parameter"))?;
    ImapClient::open(account_id, account.clone())
        .await?
        .copy_messages(&folder_of(params), &uids, &to_folder)
        .await
}

async fn move_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    let to_folder = param_string(params, "to_folder")
        .ok_or_else(|| anyhow!("Missing 'to_folder' parameter"))?;
    ImapClient::open(account_id, account.clone())
        .await?
        .move_messages(&folder_of(params), &uids, &to_folder)
        .await
}

async fn delete_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    ImapClient::open(account_id, account.clone())
        .await?
        .delete_messages(&folder_of(params), &uids, param_bool(params, "permanent")?)
        .await
}

async fn archive_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    ImapClient::open(account_id, account.clone())
        .await?
        .archive(&folder_of(params), &uids)
        .await
}

async fn spam_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uids = uid_set(&require_uids(params)?)?;
    ImapClient::open(account_id, account.clone())
        .await?
        .spam(&folder_of(params), &uids)
        .await
}

async fn reply_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let folder = folder_of(params);
    let body = params
        .get("body")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow!("Missing 'body' parameter"))?;
    let client = ImapClient::open(account_id, account.clone()).await?;
    let fetched = client.get_message(&folder, uid).await?;
    let targets = compose::reply_targets(
        &fetched.view.headers,
        &compose::own_addresses(account),
        param_bool(params, "reply_all")?,
    )?;
    let to = {
        let override_to = param_strings(params, "to")?;
        if override_to.is_empty() {
            targets.to
        } else {
            override_to
        }
    };
    let cc = if param_strings(params, "cc")?.is_empty() && param_bool(params, "reply_all")? {
        targets.cc
    } else {
        param_strings(params, "cc")?
    };
    let subject = param_string(params, "subject")
        .unwrap_or_else(|| message_text::reply_subject(&fetched.view.headers.subject));
    let message_id = message_text::normalize_message_id(&fetched.view.headers.message_id);
    if message_id.is_empty() {
        return Err(anyhow!("Message has no Message-ID"));
    }
    let references = references_header(&fetched.view.headers.references, &message_id);
    let mut text = body.to_string();
    if param_bool(params, "quote")? {
        text.push_str("\n\n");
        text.push_str(&compose::quote_original(
            &fetched.view.headers.date,
            &fetched.view.headers.from,
            &fetched.view.body,
        ));
    }
    let files = compose::load_attachment_files(&param_strings(params, "attachments")?)?;
    let outgoing = outgoing_from(account, params, to, cc, subject, text, &files)?;
    let mut outgoing = outgoing;
    outgoing.in_reply_to = Some(message_id.clone());
    outgoing.references = Some(references);
    let built = compose::build_outgoing(&outgoing)?;
    let bytes = built.formatted();
    SmtpClient::open(account_id, account.clone())
        .await?
        .send_message(built)
        .await?;
    let saved = save_sent_copy(account_id, account, params, &bytes).await?;
    let answered = client
        .set_flags(&folder, &uid.to_string(), FlagChange::Answered)
        .await
        .is_ok();
    Ok(json!({
        "sent": true,
        "to": outgoing.to,
        "cc": outgoing.cc,
        "subject": outgoing.subject,
        "in_reply_to": message_id,
        "answered": answered,
        "saved_sent": saved.0,
        "folder": saved.1,
    }))
}

async fn forward_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let folder = folder_of(params);
    let client = ImapClient::open(account_id, account.clone()).await?;
    let fetched = client.get_message(&folder, uid).await?;
    let raw = client.raw_message(&folder, uid).await?;
    let extracted = mime_attachments::extract_attachments(&raw)?;
    let mut attachments = extracted
        .into_iter()
        .map(|part| OutgoingAttachment {
            filename: part.filename,
            content_type: part.content_type,
            bytes: part.bytes,
        })
        .collect::<Vec<_>>();
    let extra = compose::load_attachment_files(&param_strings(params, "attachments")?)?;
    let total = attachments
        .iter()
        .map(|part| part.bytes.len() as u64)
        .sum::<u64>()
        + extra
            .iter()
            .map(|part| part.bytes.len() as u64)
            .sum::<u64>();
    if total > compose::MAX_ATTACHMENT_BYTES {
        return Err(anyhow!(
            "Attachments exceed {} bytes",
            compose::MAX_ATTACHMENT_BYTES
        ));
    }
    attachments.extend(extra);
    let note = params
        .get("body")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let text = format!(
        "{note}\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
        fetched.view.headers.from,
        fetched.view.headers.date,
        fetched.view.headers.subject,
        fetched.view.headers.to,
        fetched.view.body
    );
    let subject = param_string(params, "subject")
        .unwrap_or_else(|| compose::forward_subject(&fetched.view.headers.subject));
    let to = param_strings(params, "to")?;
    let outgoing = outgoing_from(
        account,
        params,
        to,
        param_strings(params, "cc")?,
        subject,
        text,
        &attachments,
    )?;
    let built = compose::build_outgoing(&outgoing)?;
    let bytes = built.formatted();
    SmtpClient::open(account_id, account.clone())
        .await?
        .send_message(built)
        .await?;
    let saved = save_sent_copy(account_id, account, params, &bytes).await?;
    let _ = client
        .set_flags(&folder, &uid.to_string(), FlagChange::Answered)
        .await;
    Ok(json!({
        "sent": true,
        "to": outgoing.to,
        "cc": outgoing.cc,
        "subject": outgoing.subject,
        "saved_sent": saved.0,
        "folder": saved.1,
    }))
}

async fn unsubscribe_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let fetched = ImapClient::open(account_id, account.clone())
        .await?
        .get_message(&folder_of(params), uid)
        .await?;
    let plan = unsubscribe::plan_unsubscribe(
        &fetched.view.headers.list_unsubscribe,
        &fetched.view.headers.list_unsubscribe_post,
    );
    match plan {
        UnsubscribePlan::OneClick { url } => {
            unsubscribe::post_one_click(&url).await?;
            Ok(json!({
                "uid": uid,
                "unsubscribed": true,
                "method": "one-click",
                "url": url,
            }))
        }
        UnsubscribePlan::Mailto(target) => {
            SmtpClient::open(account_id, account.clone())
                .await?
                .send_email(&target.to, &target.subject, &target.body)
                .await?;
            Ok(json!({
                "uid": uid,
                "unsubscribed": true,
                "method": "mailto",
                "to": target.to,
            }))
        }
        UnsubscribePlan::Manual { urls } => Ok(json!({
            "uid": uid,
            "unsubscribed": false,
            "method": "manual",
            "urls": urls,
        })),
        UnsubscribePlan::Missing => Err(anyhow!("Message has no List-Unsubscribe header")),
    }
}

async fn send_message(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let outgoing = outgoing_from(
        account,
        params,
        param_strings(params, "to")?,
        param_strings(params, "cc")?,
        param_string(params, "subject").ok_or_else(|| anyhow!("Missing 'subject' parameter"))?,
        params
            .get("body")
            .and_then(|value| value.as_str())
            .ok_or_else(|| anyhow!("Missing 'body' parameter"))?
            .to_string(),
        &[],
    )?;
    let files = compose::load_attachment_files(&param_strings(params, "attachments")?)?;
    let mut outgoing = outgoing;
    outgoing.attachments = files;
    let built = compose::build_outgoing(&outgoing)?;
    let bytes = built.formatted();
    SmtpClient::open(account_id, account.clone())
        .await?
        .send_message(built)
        .await?;
    let saved = save_sent_copy(account_id, account, params, &bytes).await?;
    Ok(json!({
        "sent": true,
        "to": outgoing.to,
        "cc": outgoing.cc,
        "bcc": outgoing.bcc,
        "subject": outgoing.subject,
        "saved_sent": saved.0,
        "folder": saved.1,
    }))
}

async fn save_draft(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let outgoing = outgoing_from(
        account,
        params,
        param_strings(params, "to")?,
        param_strings(params, "cc")?,
        param_string(params, "subject").unwrap_or_default(),
        params
            .get("body")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string(),
        &[],
    )?;
    let mut outgoing = outgoing;
    outgoing.attachments = compose::load_attachment_files(&param_strings(params, "attachments")?)?;
    if outgoing.to.is_empty() && outgoing.cc.is_empty() && outgoing.bcc.is_empty() {
        outgoing.to.push(account.email.clone());
    }
    let bytes = compose::build_outgoing(&outgoing)?.formatted();
    let client = ImapClient::open(account_id, account.clone()).await?;
    let folders = client.list_folders().await?;
    let folder = imap_client::choose_special_folder(imap_client::MailboxRole::Drafts, &folders)
        .ok_or_else(|| anyhow!("Drafts folder not found"))?;
    let uid = client.append_message(&folder, bytes, false, true).await?;
    Ok(json!({ "draft": true, "folder": folder, "uid": uid }))
}

async fn update_draft(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let client = ImapClient::open(account_id, account.clone()).await?;
    let folder = draft_folder(&client, params).await?;
    let raw = client.raw_message(&folder, uid).await?;
    let patch = draft_patch(params)?;
    let source = compose::overlay_draft(compose::draft_source(&raw)?, &patch);
    let outgoing = outgoing_from_draft(account, source, patch.from.as_deref())?;
    let bytes = compose::build_outgoing(&outgoing)?.formatted();
    let new_uid = client.append_message(&folder, bytes, false, true).await?;
    client
        .delete_messages(&folder, &uid.to_string(), true)
        .await?;
    Ok(json!({ "draft": true, "folder": folder, "uid": new_uid }))
}

async fn send_draft(account_id: &str, account: &Account, params: &Value) -> Result<Value> {
    let uid = require_uid(params)?;
    let client = ImapClient::open(account_id, account.clone()).await?;
    let folder = draft_folder(&client, params).await?;
    let raw = client.raw_message(&folder, uid).await?;
    let source = compose::draft_source(&raw)?;
    let outgoing = outgoing_from_draft(account, source, None)?;
    let built = compose::build_outgoing(&outgoing)?;
    let bytes = built.formatted();
    SmtpClient::open(account_id, account.clone())
        .await?
        .send_message(built)
        .await?;
    let saved = save_sent_copy(account_id, account, params, &bytes).await?;
    client
        .delete_messages(&folder, &uid.to_string(), true)
        .await?;
    Ok(json!({
        "sent": true,
        "to": outgoing.to,
        "cc": outgoing.cc,
        "bcc": outgoing.bcc,
        "subject": outgoing.subject,
        "saved_sent": saved.0,
        "folder": saved.1,
    }))
}

async fn draft_folder(client: &ImapClient, params: &Value) -> Result<String> {
    if params.get("folder").is_some() {
        return Ok(folder_of(params));
    }
    let folders = client.list_folders().await?;
    imap_client::choose_special_folder(imap_client::MailboxRole::Drafts, &folders)
        .ok_or_else(|| anyhow!("Drafts folder not found"))
}

fn draft_patch(params: &Value) -> Result<DraftPatch> {
    Ok(DraftPatch {
        from: present_string(params, "from"),
        to: present_list(params, "to")?,
        cc: present_list(params, "cc")?,
        bcc: present_list(params, "bcc")?,
        subject: present_string(params, "subject"),
        text: present_string(params, "body"),
        html: present_string(params, "html"),
        attachments: if params.get("attachments").is_some() {
            Some(compose::load_attachment_files(&param_strings(
                params,
                "attachments",
            )?)?)
        } else {
            None
        },
    })
}

fn present_string(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|value| value.as_str())
        .map(|value| value.trim().to_string())
}

fn present_list(params: &Value, key: &str) -> Result<Option<Vec<String>>> {
    if params.get(key).is_none() {
        return Ok(None);
    }
    Ok(Some(param_strings(params, key)?))
}

fn outgoing_from_draft(
    account: &Account,
    source: DraftSource,
    from_override: Option<&str>,
) -> Result<Outgoing> {
    let from = match from_override {
        Some(from) if !from.trim().is_empty() => compose::resolve_from(account, Some(from))?,
        _ if source.from.is_empty() => compose::resolve_from(account, None)?,
        _ => compose::resolve_from(account, Some(&source.from))?,
    };
    Ok(Outgoing {
        from,
        to: source.to,
        cc: source.cc,
        bcc: source.bcc,
        subject: source.subject,
        text: source.text,
        html: source.html,
        attachments: source.attachments,
        in_reply_to: None,
        references: None,
    })
}

fn outgoing_from(
    account: &Account,
    params: &Value,
    to: Vec<String>,
    cc: Vec<String>,
    subject: String,
    text: String,
    attachments: &[OutgoingAttachment],
) -> Result<Outgoing> {
    Ok(Outgoing {
        from: compose::resolve_from(account, param_string(params, "from").as_deref())?,
        to,
        cc,
        bcc: param_strings(params, "bcc")?,
        subject,
        text,
        html: param_string(params, "html"),
        attachments: attachments.to_vec(),
        in_reply_to: None,
        references: None,
    })
}

async fn save_sent_copy(
    account_id: &str,
    account: &Account,
    params: &Value,
    bytes: &[u8],
) -> Result<(bool, Option<String>)> {
    let save = param_bool_opt(params, "save_sent")?.unwrap_or(!uses_gmail(account));
    if !save {
        return Ok((false, None));
    }
    let client = ImapClient::open(account_id, account.clone()).await?;
    let folders = client.list_folders().await?;
    let Some(folder) = imap_client::choose_special_folder(imap_client::MailboxRole::Sent, &folders)
    else {
        return Ok((false, None));
    };
    client
        .append_message(&folder, bytes.to_vec(), true, false)
        .await?;
    Ok((true, Some(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::{AuthMethod, ImapSecurity, SmtpSecurity};
    use std::collections::HashMap;

    fn tool_with(account: Account) -> MessagesTool {
        let mut accounts = HashMap::new();
        accounts.insert("box".to_string(), account);
        MessagesTool::new(Arc::new(AccountsConfig { accounts }))
    }

    fn account() -> Account {
        Account {
            email: "user@example.com".to_string(),
            password: "super-secret".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None::<ImapSecurity>,
            smtp_host: None,
            smtp_port: None,
            smtp_security: Some(SmtpSecurity::None),
            aliases: None,
            enabled: true,
            auth: AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        }
    }

    #[tokio::test]
    async fn send_requires_recipient_and_does_not_echo_the_password() {
        let tool = tool_with(account());
        let missing_to = tool
            .call(json!({
                "action": "send",
                "account": "box",
                "subject": "Hello",
                "body": "text"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(missing_to.contains("to"));
        assert!(!missing_to.contains("super-secret"));

        let missing_host = tool
            .call(json!({
                "action": "send",
                "account": "box",
                "to": "other@example.com",
                "subject": "Hello",
                "body": "text"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(missing_host.contains("SMTP host"));
        assert!(!missing_host.contains("super-secret"));
    }

    #[tokio::test]
    async fn get_and_delete_require_uid_without_echoing_the_password() {
        let tool = tool_with(account());
        for action in [
            "get",
            "delete",
            "mark",
            "move",
            "reply",
            "unsubscribe",
            "forward",
            "raw",
            "thread",
            "copy",
            "update_draft",
            "send_draft",
        ] {
            let err = tool
                .call(json!({
                    "action": action,
                    "account": "box"
                }))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("uid"), "{action}: {err}");
            assert!(!err.contains("super-secret"), "{action}: {err}");
        }
    }

    #[test]
    fn list_treats_search_keys_in_folder_as_inbox_filters() {
        let unseen = search_filter(&json!({"action": "list", "folder": "UNSEEN"}), 10, 0).unwrap();
        assert_eq!(unseen.folder, "INBOX");
        assert!(unseen.unseen);
        assert!(!unseen.flagged);
        assert!(!unseen.answered);
        assert_eq!(unseen.limit, 10);

        let explicit = search_filter(&json!({"folder": "unseen", "unseen": false}), 20, 0).unwrap();
        assert_eq!(explicit.folder, "INBOX");
        assert!(!explicit.unseen);

        let sent = search_filter(&json!({"action": "list", "folder": "Sent"}), 20, 0).unwrap();
        assert_eq!(sent.folder, "Sent");
        assert!(!sent.unseen);

        let flagged = search_filter(&json!({"folder": "FLAGGED"}), 20, 0).unwrap();
        assert_eq!(flagged.folder, "INBOX");
        assert!(flagged.flagged);
        assert!(!flagged.unseen);

        let answered =
            search_filter(&json!({"folder": "Answered", "answered": false}), 20, 0).unwrap();
        assert_eq!(answered.folder, "INBOX");
        assert!(!answered.answered);

        let other = search_filter(&json!({"action": "get", "folder": "UNSEEN"}), 20, 0).unwrap();
        assert_eq!(other.folder, "UNSEEN");
        assert!(!other.unseen);

        let all = search_filter(
            &json!({"action": "list", "folder": "*", "unseen": true}),
            20,
            0,
        )
        .unwrap();
        assert_eq!(all.folder, "*");
        assert!(all.unseen);
    }
}
